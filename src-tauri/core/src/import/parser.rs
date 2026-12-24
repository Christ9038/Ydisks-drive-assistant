//! 导入解析实现。

use std::collections::HashSet;
use std::ops::Range;

use crate::types::{ImportParseResult, ParsedImportResource, Provider, QuotaPlan};

/// 检测链接所属网盘平台。
pub fn detect_provider(url: &str) -> Provider {
    let normalized = url.trim().to_ascii_lowercase();
    if normalized.contains("pan.quark.cn") {
        return Provider::Quark;
    }
    if normalized.contains("pan.baidu.com") {
        return Provider::Baidu;
    }
    if normalized.contains("pan.xunlei.com") || normalized.contains("cloud.xunlei.com") {
        return Provider::Xunlei;
    }
    Provider::Unknown
}

/// 规整分享链接：去首尾空白，并去掉尾部的全角/半角标点（逗号、句号、分号等）。
pub fn normalize_share_url(url: &str) -> String {
    url.trim()
        .trim_end_matches(|ch: char| ch.is_whitespace() || matches!(ch, ',' | '，' | '。' | ';'))
        .to_string()
}

/// 从文本中按标签（提取码/访问码/密码/pwd/code）提取 4 位提取码，找不到返回 `None`。
fn extract_labeled_access_code(text: &str) -> Option<String> {
    let normalized = text.replace('：', ":");
    let lower = normalized.to_ascii_lowercase();
    for label in ["提取码", "访问码", "密码", "pwd", "code"] {
        let Some(index) = lower.find(label) else {
            continue;
        };
        let tail = &normalized[index + label.len()..];
        let code = tail
            .chars()
            .skip_while(|ch| ch.is_whitespace() || matches!(ch, ':' | '=' | '-' | '：'))
            .take_while(|ch| ch.is_ascii_alphanumeric())
            .take(4)
            .collect::<String>();
        if code.len() == 4 {
            return Some(code);
        }
    }
    None
}

/// 宽松提取：文字开头恰好是 4 位字母数字、后面不再连着文字时当作提取码。
/// 「9x8y（永久）」算，「1080P全集」「2024年」不算。
fn extract_loose_access_code(text: &str) -> Option<String> {
    let text = text
        .trim()
        .trim_matches(|ch: char| matches!(ch, ',' | '，' | ';' | '；'));
    let code: String = text.chars().take_while(char::is_ascii_alphanumeric).collect();
    let glued = text[code.len()..].starts_with(char::is_alphanumeric);
    (code.len() == 4 && !glued).then_some(code)
}

/// 从标题文本中剔除提取码标签及其内联取码（如"提取码:9x8y"），保留剩余词并以空格连接。
fn remove_labeled_access_code(text: &str) -> String {
    let mut words = text.split_whitespace().peekable();
    let mut kept = Vec::new();
    while let Some(word) = words.next() {
        let normalized = word.trim_matches(|ch: char| matches!(ch, ',' | '，' | ':' | '：'));
        let lower = normalized.to_ascii_lowercase();
        let is_label = matches!(normalized, "提取码" | "访问码" | "密码")
            || matches!(lower.as_str(), "pwd" | "code");
        let inline_code = ["提取码", "访问码", "密码", "pwd", "code"]
            .iter()
            .any(|label| {
                let label_lower = label.to_ascii_lowercase();
                lower.starts_with(&label_lower)
                    && normalized[label.len()..]
                        .chars()
                        .next()
                        .is_some_and(|ch| matches!(ch, ':' | '：' | '=' | '-'))
            });
        if is_label {
            let _ = words.next();
            continue;
        }
        if inline_code {
            continue;
        }
        kept.push(word);
    }
    kept.join(" ")
}

/// 为百度链接补 `pwd=` 参数：仅对百度且尚无 `pwd=` 的链接生效，从文本中提取码后拼到查询串。
fn append_baidu_pwd_from_text(url: &str, text: &str) -> String {
    if detect_provider(url) != Provider::Baidu || url.contains("pwd=") {
        return url.to_string();
    }
    let Some(code) = extract_labeled_access_code(text).or_else(|| {
        text.split(|ch: char| matches!(ch, ',' | '，' | '\t'))
            .skip(2)
            .find_map(extract_loose_access_code)
    }) else {
        return url.to_string();
    };
    let (base, fragment) = url.split_once('#').unwrap_or((url, ""));
    let separator = if base.contains('?') { '&' } else { '?' };
    let next = format!("{base}{separator}pwd={code}");
    if fragment.is_empty() {
        next
    } else {
        format!("{next}#{fragment}")
    }
}

/// 找出文字里全部 `http(s)://` 链接的字节范围，前面紧挨着中文（如「链接：https://…」）也能识别。
/// 链接到空白、逗号、引号、括号、竖线、非 ASCII 字符或下一个链接为止。
fn find_urls(text: &str) -> Vec<Range<usize>> {
    let mut found = Vec::new();
    let mut from = 0;
    while let Some(at) = text[from..].find("http").map(|at| at + from) {
        let rest = &text[at..];
        if !rest.starts_with("http://") && !rest.starts_with("https://") {
            from = at + "http".len();
            continue;
        }
        let end = rest
            .find(|ch: char| {
                !ch.is_ascii()
                    || ch.is_whitespace()
                    || matches!(ch, ',' | '"' | '<' | '>' | '|' | '[' | ']' | '(' | ')' | '{' | '}')
            })
            .unwrap_or(rest.len());
        let scheme = "http".len();
        let end = ["http://", "https://"]
            .iter()
            .filter_map(|next| rest[scheme..end].find(next))
            .min()
            .map_or(end, |next| next + scheme);
        let url = rest[..end].trim_end_matches([';', '\'']);
        found.push(at..at + url.len());
        from = at + end;
    }
    found
}

/// 同 [`find_urls`]，只留认得出平台的网盘链接；同一个地址写了两遍（如 Markdown 链接）只算一个。
fn find_share_urls(text: &str) -> Vec<Range<usize>> {
    let mut seen = HashSet::new();
    find_urls(text)
        .into_iter()
        .filter(|range| {
            let url = &text[range.clone()];
            detect_provider(url) != Provider::Unknown && seen.insert(url)
        })
        .collect()
}

/// 把文字里的链接换成空格。
fn strip_urls(text: &str) -> String {
    let mut out = text.to_string();
    for range in find_urls(text).into_iter().rev() {
        out.replace_range(range, " ");
    }
    out
}

/// 从一行文本中取出首个链接（优先网盘链接）并规整，找不到返回 `None`。
fn extract_url(line: &str) -> Option<String> {
    find_share_urls(line)
        .into_iter()
        .chain(find_urls(line))
        .next()
        .map(|range| normalize_share_url(&line[range]))
}

/// 去掉标题里残留的「链接：」「夸克网盘：」这类说明；不带冒号的词当作标题内容保留。
fn remove_link_labels(text: &str) -> String {
    text.split_whitespace()
        .filter_map(|word| {
            let Some(label) = word.strip_suffix(['：', ':']) else {
                return Some(word);
            };
            if PLATFORM_WORDS.contains(&label) {
                return None;
            }
            let rest = ["分享链接", "网盘链接", "链接"]
                .iter()
                .find_map(|suffix| label.strip_suffix(suffix));
            match rest {
                Some(rest) => Some(rest).filter(|rest| !rest.is_empty() && !PLATFORM_WORDS.contains(rest)),
                None => Some(word),
            }
        })
        .collect::<Vec<_>>()
        .join(" ")
}

/// 平台名称，出现在链接旁边时只是说明，不是标题。
const PLATFORM_WORDS: [&str; 9] = [
    "夸克", "夸克网盘", "百度", "百度网盘", "百度云", "迅雷", "迅雷网盘", "迅雷云盘", "网盘",
];

/// 把 Markdown 链接「[标题](地址)」改写成「标题 地址」；标题自己的括号不动。
fn unwrap_markdown_links(text: &str) -> String {
    let mut plain = text.to_string();
    for range in find_urls(text).into_iter().rev() {
        if !(plain[..range.start].ends_with("](") && plain[range.end..].starts_with(')')) {
            continue;
        }
        plain.replace_range(range.end..range.end + 1, " ");
        let close = range.start - 2;
        plain.replace_range(close..range.start, " ");
        // 往前找与它配对的「[」。
        let mut depth = 1;
        let open = plain[..close].char_indices().rev().find_map(|(at, ch)| {
            match ch {
                ']' => depth += 1,
                '[' => depth -= 1,
                _ => {}
            }
            (depth == 0).then_some(at)
        });
        if let Some(open) = open {
            plain.replace_range(open..open + 1, " ");
        }
    }
    plain
}

/// 整理出标题：去掉链接、分隔符、提取码和链接说明。
fn clean_title(text: &str) -> String {
    let text = strip_urls(&unwrap_markdown_links(text));
    let words = text
        .replace([',', '，', '|'], " ")
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ");
    let title = remove_link_labels(&remove_labeled_access_code(&words));
    // 只剩括号、分号之类的标点时不算标题。
    if title.chars().any(char::is_alphanumeric) {
        title
    } else {
        String::new()
    }
}

/// 组装一条资源，标题为空时用「未命名资源」。
fn resource(title: String, source_url: String) -> ParsedImportResource {
    ParsedImportResource {
        title: if title.is_empty() {
            "未命名资源".to_string()
        } else {
            title
        },
        provider: detect_provider(&source_url),
        source_url,
    }
}

/// 有提取码时补到百度链接上。
fn with_access_code(url: String, code: Option<String>) -> String {
    match code {
        Some(code) => append_baidu_pwd_from_text(&url, &format!("提取码 {code}")),
        None => url,
    }
}

/// 解析单行粘贴文本。只有一个链接时，整行其余文字就是标题；有多个网盘链接时每个链接各成一条。
fn parse_resource_line(line: &str) -> Vec<ParsedImportResource> {
    let line = unwrap_markdown_links(line);
    let line = line.as_str();
    let links = find_share_urls(line);
    if links.len() > 1 {
        return parse_pasted_table_row(line).unwrap_or_else(|| parse_multi_link_line(line, &links));
    }
    let Some(raw_source_url) = extract_url(line) else {
        return Vec::new();
    };
    let source_url = append_baidu_pwd_from_text(&raw_source_url, line);
    vec![resource(clean_title(line), source_url)]
}

/// 从表格里复制的一行（制表符或逗号分隔，链接单独成格且挨在一起）按列解析；不是这种格式时返回 `None`。
fn parse_pasted_table_row(line: &str) -> Option<Vec<ParsedImportResource>> {
    let separator = if line.contains('\t') { '\t' } else { ',' };
    let cells: Vec<String> = line.split(separator).map(|cell| cell.trim().to_string()).collect();
    let is_link = |cell: &String| !cell_links(cell).is_empty();
    let alone = cells
        .iter()
        .filter(|cell| is_link(cell))
        .all(|cell| cell_links(cell) == [0..cell.len()]);
    let first = cells.iter().position(is_link)?;
    let last = cells.iter().rposition(is_link)?;
    let adjacent = cells[first..=last]
        .iter()
        .all(|cell| is_link(cell) || cell.is_empty() || extract_loose_access_code(cell).is_some());
    (first < last && alone && adjacent).then(|| parse_csv_line(&cells, &Columns::default()))
}

/// 一行里有多个网盘链接。标题和提取码可能都写在链接前面，也可能都写在后面：
/// 行首有标题时按「标题在前」，行尾多出来的文字当作备注；某个链接旁边没有标题时用行首的。
fn parse_multi_link_line(line: &str, links: &[Range<usize>]) -> Vec<ParsedImportResource> {
    let title_of = |text: &str| {
        // 末尾的平台名是对后面那个链接的说明。
        let title = clean_title(text);
        let mut words: Vec<&str> = title.split(' ').collect();
        while words.last().is_some_and(|word| PLATFORM_WORDS.contains(word)) {
            words.pop();
        }
        words.join(" ")
    };
    let after = |index: usize| {
        let end = links.get(index + 1).map_or(line.len(), |next| next.start);
        &line[links[index].end..end]
    };
    let leading = title_of(&line[..links[0].start]);
    let before = |index: usize| match index {
        0 => &line[..links[0].start],
        _ => after(index - 1),
    };
    let code_of = |text: &str| extract_labeled_access_code(&strip_urls(text));
    let last = links.len() - 1;
    let is_baidu = |index: usize| detect_provider(&line[links[index].clone()]) == Provider::Baidu;
    let only_baidu = (0..links.len()).filter(|index| is_baidu(*index)).count() == 1;
    let foreign_at = |text: &str| ["夸克", "迅雷"].iter().filter_map(|word| text.find(word)).min();
    // 行首、行尾的提取码：没写明是夸克或迅雷的，才可能是百度的。
    let shared_code = |text: &str| code_of(text).filter(|_| foreign_at(text).is_none());
    let codes_before = code_of(before(0)).is_some() && code_of(after(last)).is_none();
    // 只有百度链接要补提取码。
    let access_code = |index: usize| {
        if codes_before {
            return code_of(before(index)).or_else(|| only_baidu.then(|| shared_code(before(0))).flatten());
        }
        // 链接后面的归它，但「夸克 提取码：…」是在说后面那个夸克链接。
        let behind = after(index);
        let own = match foreign_at(behind) {
            Some(at) if index < last => &behind[..at],
            _ => behind,
        };
        code_of(own)
            .or_else(|| match index {
                0 => shared_code(before(0)),
                // 两个链接之间的提取码归前一个，除非写在「百度」后面。
                _ => before(index).rfind("百度").and_then(|at| code_of(&before(index)[at..])),
            })
            .or_else(|| only_baidu.then(|| shared_code(after(last))).flatten())
    };
    links
        .iter()
        .enumerate()
        .map(|(index, range)| {
            let own = if leading.is_empty() {
                title_of(after(index))
            } else {
                title_of(before(index))
            };
            let url = normalize_share_url(&line[range.clone()]);
            let source_url = with_access_code(url, access_code(index));
            resource(if own.is_empty() { leading.clone() } else { own }, source_url)
        })
        .collect()
}

/// 从引号后开始读一个带引号的单元格：`""` 表示一个引号。只有闭合引号后面紧跟分隔符、换行或结尾才算数，
/// 否则返回 `None`，按普通文字处理（避免一个落单的引号吞掉后面的行）。返回内容和消费掉的字节数。
fn read_quoted_cell(rest: &str) -> Option<(String, usize)> {
    let mut cell = String::new();
    let mut chars = rest.char_indices().peekable();
    while let Some((at, ch)) = chars.next() {
        if ch != '"' {
            cell.push(ch);
        } else if chars.next_if(|(_, next)| *next == '"').is_some() {
            cell.push('"');
        } else {
            let after = rest[at + 1..].trim_start_matches([' ', '\t']);
            let closed = after.is_empty() || after.starts_with([',', '\r', '\n']);
            return closed.then_some((cell, at + 1));
        }
    }
    None
}

/// 把 CSV 文本切成记录和单元格，支持引号内的逗号、换行和转义引号；空行忽略。
fn split_csv(text: &str) -> Vec<Vec<String>> {
    let mut records = Vec::new();
    let mut record: Vec<String> = Vec::new();
    let mut cell = String::new();
    let mut rest = text.trim_start_matches('\u{feff}');
    loop {
        let mut chars = rest.chars();
        let next = chars.next();
        match next {
            Some('"') if cell.trim().is_empty() => match read_quoted_cell(chars.as_str()) {
                Some((value, used)) => {
                    cell = value;
                    rest = &chars.as_str()[used..];
                    continue;
                }
                None => cell.push('"'),
            },
            Some(',') => record.push(std::mem::take(&mut cell).trim().to_string()),
            Some('\n') | None => {
                record.push(std::mem::take(&mut cell).trim().to_string());
                if record.len() > 1 || !record[0].is_empty() {
                    records.push(std::mem::take(&mut record));
                }
                record.clear();
                if next.is_none() {
                    return records;
                }
            }
            Some(ch) => cell.push(ch),
        }
        rest = chars.as_str();
    }
}

/// 一格里的网盘链接；整格只写了域名开头的地址（没有 `https://`）时也算。
fn cell_links(cell: &str) -> Vec<Range<usize>> {
    let links = find_share_urls(cell);
    let bare = ["pan.quark.cn/", "pan.baidu.com/", "pan.xunlei.com/", "cloud.xunlei.com/"]
        .iter()
        .any(|host| cell.starts_with(host));
    if links.is_empty() && bare && !cell.contains(char::is_whitespace) {
        return vec![0..cell.len()];
    }
    links
}

/// 表头里标题所在的列；首行有链接（没有表头）或表头没写标题时返回 `None`。
fn title_column(header: &[String]) -> Option<usize> {
    const NAMES: [&str; 10] = [
        "标题", "名称", "资源名称", "资源名", "文件名", "文件名称", "片名", "商品名称", "title", "name",
    ];
    if header.iter().any(|cell| !cell_links(cell).is_empty()) {
        return None;
    }
    // 「渠道名称」「网盘名称」不是标题，所以名称类只认完整写法。
    header
        .iter()
        .position(|cell| NAMES.contains(&cell.trim().to_ascii_lowercase().as_str()))
        .or_else(|| header.iter().position(|cell| cell.contains("标题")))
}

/// 从表头认出的列；没有表头时都为空。
#[derive(Default)]
struct Columns {
    title: Option<usize>,
    /// 提取码列，不含写明属于夸克、迅雷的。
    codes: Vec<usize>,
}

impl Columns {
    fn from_header(header: &[String]) -> Self {
        let has = |cell: &str, words: &[&str]| words.iter().any(|word| cell.contains(word));
        let codes = (0..header.len())
            .filter(|column| {
                let cell = &header[*column];
                cell_links(cell).is_empty()
                    && has(cell, &["提取码", "访问码", "密码"])
                    && !has(cell, &["夸克", "迅雷", "解压"])
            })
            .collect();
        let title = title_column(header);
        Self {
            // 没有表头时，首行标题里的「密码」不是列名。
            codes: if header.iter().any(|cell| !cell_links(cell).is_empty()) { Vec::new() } else { codes },
            title,
        }
    }
}

/// 表头写明属于其它平台的提取码列（如「夸克提取码」），不能补给百度链接。
fn foreign_code_columns(header: &[String]) -> Vec<usize> {
    let has = |cell: &str, words: &[&str]| words.iter().any(|word| cell.contains(word));
    (0..header.len())
        .filter(|column| {
            let cell = &header[*column];
            cell_links(cell).is_empty() && has(cell, &["夸克", "迅雷"]) && has(cell, &["提取码", "访问码", "密码"])
        })
        .collect()
}

/// 一行表格的标题：先看表头指定的列；没有时用首列。首列是空的或是链接，就取第一个不是链接、提取码的格子；
/// 首列是数字而且它和链接之间另有文字时，数字是序号。
fn row_title(cells: &[String], title_column: Option<usize>) -> String {
    let has_link = |cell: &String| !cell_links(cell).is_empty();
    let is_text = |cell: &&String| {
        !cell.is_empty()
            && find_urls(cell).is_empty()
            && !has_link(cell)
            && extract_loose_access_code(cell).is_none()
            && extract_labeled_access_code(cell).is_none()
    };
    let named = title_column
        .and_then(|column| cells.get(column))
        .filter(|cell| !cell.is_empty() && !has_link(cell));
    let first = cells
        .first()
        .filter(|cell| !cell.is_empty() && !has_link(cell) && find_urls(cell).is_empty());
    let from_first = first.map(|first| {
        let serial = first.chars().all(|ch| ch.is_ascii_digit());
        let before_link = cells.iter().skip(1).take_while(|cell| !has_link(cell)).find(is_text);
        before_link.filter(|_| serial).unwrap_or(first)
    });
    // 链接和标题写在同一格里。
    let beside_link = || {
        cells
            .iter()
            .filter(|cell| !find_share_urls(cell).is_empty())
            .map(|cell| clean_title(cell))
            .find(|title| !title.is_empty())
    };
    named
        .or(from_first)
        .or_else(|| cells.iter().find(is_text))
        .cloned()
        .or_else(beside_link)
        .unwrap_or_default()
}

/// 解析一行表格：每个网盘链接各成一条，共用标题（例如每个平台一列）。没有链接的行（包括表头）返回空。
fn parse_csv_line(cells: &[String], columns: &Columns) -> Vec<ParsedImportResource> {
    let links: Vec<(usize, Vec<Range<usize>>)> = cells
        .iter()
        .enumerate()
        .map(|(column, cell)| (column, cell_links(cell)))
        .collect();
    let title = row_title(cells, columns.title);
    let only_one = links.iter().map(|(_, ranges)| ranges.len()).sum::<usize>() == 1;
    let mut out = Vec::new();
    for (column, ranges) in links {
        let cell = &cells[column];
        for (at, range) in ranges.iter().enumerate() {
            let next = ranges.get(at + 1).map(|next| next.start);
            let code = extract_labeled_access_code(&strip_urls(&cell[range.end..next.unwrap_or(cell.len())]))
                .or_else(|| next.is_none().then(|| access_code_right_of(cells, column, columns)).flatten())
                // 只有一个链接时，写在哪里的提取码都是它的。
                .or_else(|| {
                    only_one
                        .then(|| cells.iter().find_map(|cell| standalone_access_code(&strip_urls(cell))))
                        .flatten()
                });
            let url = normalize_share_url(&cell[range.clone()]);
            out.push(resource(title.clone(), with_access_code(url, code)));
        }
    }
    out
}

/// 从某一列往右找提取码：跳过其它平台的链接列，遇到下一个百度链接为止。
/// 表头写明提取码列时，没有「提取码」字样的只认那一列；标题列始终不看。
/// 右边一格空着、后面又是别的链接时，是「链接,提取码,链接,提取码」的排法，说明这个链接没有提取码。
fn access_code_right_of(cells: &[String], column: usize, columns: &Columns) -> Option<String> {
    let right = &cells[column + 1..];
    let blank = right.first().is_some_and(|cell| cell.is_empty());
    if blank && right.iter().any(|cell| !cell_links(cell).is_empty()) {
        return None;
    }
    let may_be_bare = |at: usize| columns.codes.is_empty() || columns.codes.contains(&at);
    cells
        .iter()
        .enumerate()
        .skip(column + 1)
        .take_while(|(_, cell)| detect_provider(cell) != Provider::Baidu)
        .filter(|(at, cell)| columns.title != Some(*at) && find_urls(cell).is_empty())
        .find_map(|(at, cell)| {
            extract_labeled_access_code(cell)
                .or_else(|| may_be_bare(at).then(|| extract_loose_access_code(cell)).flatten())
        })
}

/// 单独一行的提取码。「达芬奇密码 2006」这样的标题不算：「密码」「pwd」「code」要写在行首并带冒号或等号。
fn standalone_access_code(line: &str) -> Option<String> {
    let lower = line.to_ascii_lowercase();
    let explicit = lower.contains("提取码") || lower.contains("访问码");
    let leading = ["密码", "pwd", "code"]
        .iter()
        .filter_map(|label| lower.strip_prefix(label))
        .any(|rest| rest.trim_start().starts_with([':', '：', '=']));
    let other = ["解压", "夸克", "迅雷"].iter().any(|word| line.contains(word));
    ((explicit || leading) && !other)
        .then(|| extract_labeled_access_code(line))
        .flatten()
}

/// 逐行解析粘贴文本。提取码单独写在链接下一行时，补给上一行里还没有提取码的百度链接。
fn parse_text_lines(text: &str) -> Vec<Vec<ParsedImportResource>> {
    let mut lines: Vec<Vec<ParsedImportResource>> = Vec::new();
    for line in text.lines().map(str::trim).filter(|line| !line.is_empty()) {
        let items = parse_resource_line(line);
        let code = items.is_empty().then(|| standalone_access_code(line)).flatten();
        let waiting = lines
            .iter_mut()
            .rev()
            .find(|items| !items.is_empty())
            .and_then(|items| {
                items
                    .iter_mut()
                    .rev()
                    .find(|item| item.provider == Provider::Baidu && !item.source_url.contains("pwd="))
            });
        if let (Some(code), Some(item)) = (code, waiting) {
            item.source_url = with_access_code(std::mem::take(&mut item.source_url), Some(code));
            continue;
        }
        lines.push(items);
    }
    lines
}

/// 把 CSV 切成行和列；用制表符分隔的行（从表格另存或复制来的）按制表符切。
fn split_table(text: &str) -> Vec<Vec<String>> {
    split_csv(text)
        .into_iter()
        .map(|cells| {
            let tabbed = cells.iter().any(|cell| cell.contains('\t') && !find_urls(cell).is_empty());
            if tabbed || (cells.len() == 1 && cells[0].contains('\t')) {
                cells.join(",").split('\t').map(|cell| cell.trim().to_string()).collect()
            } else {
                cells
            }
        })
        .collect()
}

/// 解析粘贴文本，并过滤平台不符、无法识别和重复链接。`provider` 为 `None` 时三个平台都收。
pub fn parse_import_text(
    provider: impl Into<Option<Provider>>,
    account_id: &str,
    text: &str,
    existing_urls: &[String],
    dedupe_enabled: bool,
) -> ImportParseResult {
    parse_import_items(
        provider.into(),
        account_id,
        parse_text_lines(text),
        existing_urls,
        dedupe_enabled,
    )
}

/// 解析 CSV，并过滤平台不符、无法识别和重复链接。`provider` 为 `None` 时三个平台都收。
pub fn parse_import_csv(
    provider: impl Into<Option<Provider>>,
    account_id: &str,
    text: &str,
    existing_urls: &[String],
    dedupe_enabled: bool,
) -> ImportParseResult {
    let mut rows = split_table(text);
    let columns = rows.first().map(|header| Columns::from_header(header)).unwrap_or_default();
    let foreign = rows.first().map(|header| foreign_code_columns(header)).unwrap_or_default();
    for cells in &mut rows {
        for column in &foreign {
            if let Some(cell) = cells.get_mut(*column) {
                cell.clear();
            }
        }
    }
    parse_import_items(
        provider.into(),
        account_id,
        rows.iter().map(|cells| parse_csv_line(cells, &columns)).collect(),
        existing_urls,
        dedupe_enabled,
    )
}

/// 汇总已解析条目：按平台过滤、去重（受 `dedupe_enabled` 控制），统计被过滤数量并返回 [`ImportParseResult`]。
fn parse_import_items(
    provider: Option<Provider>,
    _account_id: &str,
    parsed_lines: Vec<Vec<ParsedImportResource>>,
    existing_urls: &[String],
    dedupe_enabled: bool,
) -> ImportParseResult {
    let mut seen_urls = existing_urls
        .iter()
        .map(|url| normalize_share_url(url))
        .collect::<HashSet<_>>();
    let mut accepted = Vec::new();

    // 没有链接的行也算一条被过滤的。
    let mut filtered = parsed_lines.iter().filter(|items| items.is_empty()).count() as u32;
    for item in parsed_lines.into_iter().flatten() {
        let normalized_url = normalize_share_url(&item.source_url);
        let duplicated = dedupe_enabled && seen_urls.contains(&normalized_url);
        if item.provider == Provider::Unknown || provider.is_some_and(|only| only != item.provider) || duplicated {
            filtered += 1;
            continue;
        }

        seen_urls.insert(normalized_url);
        accepted.push(item);
    }

    ImportParseResult { accepted, filtered }
}

/// 根据有效输入数量、短链渠道数与短链余量生成执行计划。
pub fn calculate_quota_plan(
    valid_items: u32,
    selected_channels: u32,
    max_links: u32,
    used_links: u32,
) -> QuotaPlan {
    let remaining_links = max_links.saturating_sub(used_links);
    let required_links = valid_items.saturating_mul(selected_channels);
    let executable_items = if selected_channels == 0 {
        valid_items
    } else {
        valid_items.min(remaining_links / selected_channels)
    };
    QuotaPlan {
        valid_items,
        selected_channels,
        required_links,
        remaining_links,
        executable_items,
        waiting_quota_items: valid_items.saturating_sub(executable_items),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn detect_provider_should_match_supported_platforms() {
        assert_eq!(
            Provider::Quark,
            detect_provider("https://pan.quark.cn/s/abc")
        );
        assert_eq!(
            Provider::Baidu,
            detect_provider("https://pan.baidu.com/s/abc")
        );
        assert_eq!(
            Provider::Xunlei,
            detect_provider("https://pan.xunlei.com/s/abc")
        );
        assert_eq!(
            Provider::Xunlei,
            detect_provider("https://cloud.xunlei.com/s/abc")
        );
        assert_eq!(
            Provider::Unknown,
            detect_provider("https://example.com/s/abc")
        );
    }

    #[test]
    fn calculate_quota_plan_should_cut_to_remaining_links() {
        let plan = calculate_quota_plan(37, 1, 120, 92);
        assert_eq!(
            QuotaPlan {
                valid_items: 37,
                selected_channels: 1,
                required_links: 37,
                remaining_links: 28,
                executable_items: 28,
                waiting_quota_items: 9,
            },
            plan,
        );
    }

    #[test]
    fn calculate_quota_plan_should_handle_used_links_overflow() {
        let plan = calculate_quota_plan(8, 1, 5, 9);
        assert_eq!(0, plan.remaining_links);
        assert_eq!(0, plan.executable_items);
        assert_eq!(8, plan.waiting_quota_items);
    }

    #[test]
    fn calculate_quota_plan_should_count_selected_channels() {
        let plan = calculate_quota_plan(10, 2, 30, 6);
        assert_eq!(2, plan.selected_channels);
        assert_eq!(20, plan.required_links);
        assert_eq!(24, plan.remaining_links);
        assert_eq!(10, plan.executable_items);
        assert_eq!(0, plan.waiting_quota_items);
    }

    #[test]
    fn calculate_quota_plan_should_allow_no_shortlink_channels() {
        let plan = calculate_quota_plan(10, 0, 30, 30);
        assert_eq!(0, plan.selected_channels);
        assert_eq!(0, plan.required_links);
        assert_eq!(0, plan.remaining_links);
        assert_eq!(10, plan.executable_items);
        assert_eq!(0, plan.waiting_quota_items);
    }

    #[test]
    fn parse_import_text_should_filter_wrong_platform_and_duplicates() {
        let result = parse_import_text(
            Provider::Quark,
            "acc",
            "https://pan.quark.cn/s/aaa 标题A\nhttps://pan.baidu.com/s/bbb 标题B\nhttps://pan.quark.cn/s/aaa 标题A重复",
            &[],
            true,
        );
        assert_eq!(1, result.accepted.len());
        assert_eq!(2, result.filtered);
    }

    #[test]
    fn parse_import_text_should_append_baidu_pwd_from_labeled_code() {
        let result = parse_import_text(
            Provider::Baidu,
            "acc",
            "https://pan.baidu.com/s/1abcdEFG 提取码:9x8y",
            &[],
            true,
        );
        assert_eq!(1, result.accepted.len());
        assert_eq!(
            "https://pan.baidu.com/s/1abcdEFG?pwd=9x8y",
            result.accepted[0].source_url,
        );
    }

    #[test]
    fn parse_import_csv_should_append_baidu_pwd_from_third_column() {
        let csv = "标题,网盘链接,提取码\n标题A,https://pan.baidu.com/s/1abcdEFG,9x8y";
        let result = parse_import_csv(Provider::Baidu, "acc", csv, &[], true);
        assert_eq!(1, result.accepted.len());
        assert_eq!(
            "https://pan.baidu.com/s/1abcdEFG?pwd=9x8y",
            result.accepted[0].source_url,
        );
    }

    #[test]
    fn parse_import_csv_should_skip_header_and_keep_supported_rows() {
        let csv = "标题,网盘链接,提取码\n标题A,https://pan.quark.cn/s/aaa,\n标题B,https://pan.baidu.com/s/bbb,";
        let result = parse_import_csv(Provider::Quark, "acc", csv, &[], true);
        assert_eq!(1, result.accepted.len());
        assert_eq!("标题A", result.accepted[0].title);
    }

    #[test]
    fn extract_labeled_access_code_should_read_codes_after_known_labels() {
        assert_eq!(
            Some("abcd".to_string()),
            extract_labeled_access_code("提取码: abcd"),
        );
        assert_eq!(
            Some("1234".to_string()),
            extract_labeled_access_code("访问码：1234"),
            "fullwidth colon is normalized",
        );
        assert_eq!(
            Some("xyz9".to_string()),
            extract_labeled_access_code("pwd=xyz9"),
        );
        assert_eq!(
            Some("AB12".to_string()),
            extract_labeled_access_code("CODE:AB12"),
            "label match is case-insensitive, code keeps case",
        );
        assert_eq!(
            Some("abcd".to_string()),
            extract_labeled_access_code("提取码abcd"),
            "separator is optional",
        );
        assert_eq!(
            None,
            extract_labeled_access_code("code: abc"),
            "code shorter than 4 yields None",
        );
        assert_eq!(None, extract_labeled_access_code("无标签 1234"));
    }

    #[test]
    fn extract_loose_access_code_should_take_leading_four_alphanumerics() {
        assert_eq!(Some("abcd".to_string()), extract_loose_access_code("abcd"));
        assert_eq!(Some("ab12".to_string()), extract_loose_access_code("ab12"));
        assert_eq!(
            Some("abcd".to_string()),
            extract_loose_access_code("abcd,"),
            "trailing comma is trimmed",
        );
        assert_eq!(None, extract_loose_access_code("abc"), "too short");
        assert_eq!(
            Some("12ab".to_string()),
            extract_loose_access_code("12ab extra"),
            "stops at whitespace",
        );
    }

    #[test]
    fn remove_labeled_access_code_should_drop_label_and_inline_code() {
        assert_eq!(
            "标题",
            remove_labeled_access_code("标题 提取码 abcd"),
            "labeled code consumes the following word",
        );
        assert_eq!(
            "标题",
            remove_labeled_access_code("标题 提取码:abcd"),
            "inline 提取码:abcd is dropped",
        );
        assert_eq!("标题A", remove_labeled_access_code("标题A pwd xyz"));
        assert_eq!("标题", remove_labeled_access_code("标题 code-1234"));
        assert_eq!(
            "正常文本 无关词",
            remove_labeled_access_code("正常文本 无关词"),
            "non-label words are preserved",
        );
    }

    #[test]
    fn parse_resource_line_should_extract_url_title_and_provider() {
        assert_eq!(
            vec![ParsedImportResource {
                title: "标题A".to_string(),
                provider: Provider::Quark,
                source_url: "https://pan.quark.cn/s/aaa".to_string(),
            }],
            parse_resource_line("https://pan.quark.cn/s/aaa 标题A"),
        );
        assert!(parse_resource_line("这里没有链接").is_empty(), "no url -> 空");
    }

    #[test]
    fn parse_csv_line_should_skip_header_and_parse_data_rows() {
        assert_eq!(
            Vec::<ParsedImportResource>::new(),
            parse_csv_line(&split_csv("标题,网盘链接,提取码")[0], &Columns::default()),
            "header row at index 0 is skipped",
        );
        assert_eq!(
            vec![ParsedImportResource {
                title: "标题A".to_string(),
                provider: Provider::Quark,
                source_url: "https://pan.quark.cn/s/aaa".to_string(),
            }],
            parse_csv_line(&split_csv("标题A,https://pan.quark.cn/s/aaa,")[0], &Columns::default()),
            "data row with empty access code",
        );
    }

    #[test]
    fn split_csv_should_honour_quotes() {
        assert_eq!(
            split_csv("\u{feff}\"a,b\", \"say \"\"hi\"\"\" \r\n\r\n\"两\n行\",x\n"),
            [vec!["a,b", "say \"hi\""], vec!["两\n行", "x"]],
        );
        // 没闭合、或闭合后还有文字的引号按原样保留，不吞掉下一行。
        assert_eq!(
            split_csv("\"没闭合,u1\n\"精品\"合集,u2\n5\" 屏,u3"),
            [vec!["\"没闭合", "u1"], vec!["\"精品\"合集", "u2"], vec!["5\" 屏", "u3"]],
        );
        assert_eq!(split_csv("\"到结尾都没闭合,u4"), [vec!["\"到结尾都没闭合", "u4"]]);
    }

    #[test]
    fn parse_import_csv_should_accept_quoted_cells() {
        let csv = "标题,网盘链接,提取码\n\"资料,2024合集\",\"https://pan.baidu.com/s/1abc\",\n\"课程，全套\",https://pan.baidu.com/s/1def,\"k9x2\"";
        let result = parse_import_csv(Provider::Baidu, "acc", csv, &[], true);
        let got: Vec<_> = result.accepted.iter().map(|r| (r.title.as_str(), r.source_url.as_str())).collect();
        assert_eq!(
            got,
            [("资料,2024合集", "https://pan.baidu.com/s/1abc"), ("课程，全套", "https://pan.baidu.com/s/1def?pwd=k9x2")],
        );
    }

    #[test]
    fn append_baidu_pwd_from_text_should_append_code_only_for_baidu() {
        assert_eq!(
            "https://pan.baidu.com/s/1abcdEFG?pwd=9x8y",
            append_baidu_pwd_from_text("https://pan.baidu.com/s/1abcdEFG", "提取码:9x8y"),
        );
        assert_eq!(
            "https://pan.baidu.com/s/1abcdEFG?pwd=old",
            append_baidu_pwd_from_text("https://pan.baidu.com/s/1abcdEFG?pwd=old", "提取码:9x8y"),
            "existing pwd= is preserved",
        );
        assert_eq!(
            "https://pan.baidu.com/s/1abcdEFG?from=share&pwd=9x8y",
            append_baidu_pwd_from_text(
                "https://pan.baidu.com/s/1abcdEFG?from=share",
                "提取码:9x8y"
            ),
            "joins with & when query already present",
        );
        assert_eq!(
            "https://pan.baidu.com/s/1abcdEFG?pwd=9x8y#frag",
            append_baidu_pwd_from_text("https://pan.baidu.com/s/1abcdEFG#frag", "提取码:9x8y"),
            "fragment is preserved after pwd",
        );
        assert_eq!(
            "https://pan.quark.cn/s/aaa",
            append_baidu_pwd_from_text("https://pan.quark.cn/s/aaa", "提取码:9x8y"),
            "non-baidu urls are returned unchanged",
        );
    }

    fn pairs(result: &ImportParseResult) -> Vec<(Provider, &str, &str)> {
        result.accepted.iter().map(|r| (r.provider, r.title.as_str(), r.source_url.as_str())).collect()
    }

    #[test]
    fn no_provider_should_accept_all_platforms_from_messy_text() {
        let text = "资源A 链接：https://pan.quark.cn/s/aaa\n\
                    百度网盘：https://pan.baidu.com/s/1bbb提取码：9x8y\n\
                    迅雷资源分享链接: https://pan.xunlei.com/s/ccc; 备注：全集\n\
                    https://example.com/x 别的网站\n\
                    没有链接 httpfoo\n\
                    （https://pan.quark.cn/s/ddd）\n\
                    重复 https://pan.quark.cn/s/aaa";
        let result = parse_import_text(None, "", text, &[], true);
        assert_eq!(
            pairs(&result),
            [
                (Provider::Quark, "资源A", "https://pan.quark.cn/s/aaa"),
                (Provider::Baidu, "未命名资源", "https://pan.baidu.com/s/1bbb?pwd=9x8y"),
                (Provider::Xunlei, "迅雷资源 ; 备注：全集", "https://pan.xunlei.com/s/ccc"),
                (Provider::Quark, "未命名资源", "https://pan.quark.cn/s/ddd"),
            ],
        );
        assert_eq!(3, result.filtered);
    }

    #[test]
    fn one_line_with_several_links_should_yield_one_item_each() {
        // 行首标题共用，提取码只归前面那个链接。
        let shared = parse_import_text(None, "", "课程合集 夸克：https://pan.quark.cn/s/a 百度：https://pan.baidu.com/s/1b 提取码：9x8y 迅雷 https://pan.xunlei.com/s/c", &[], true);
        assert_eq!(
            pairs(&shared),
            [
                (Provider::Quark, "课程合集", "https://pan.quark.cn/s/a"),
                (Provider::Baidu, "课程合集", "https://pan.baidu.com/s/1b?pwd=9x8y"),
                (Provider::Xunlei, "课程合集", "https://pan.xunlei.com/s/c"),
            ],
        );
        // 标题都写在链接后面。
        let after = parse_import_text(None, "", "https://pan.quark.cn/s/a 标题A https://pan.baidu.com/s/1b 标题B", &[], true);
        assert_eq!(vec!["标题A", "标题B"], after.accepted.iter().map(|r| r.title.as_str()).collect::<Vec<_>>());
        // 标题都写在链接前面。
        let before = parse_import_text(None, "", "标题A https://pan.quark.cn/s/a 标题B https://pan.baidu.com/s/1b", &[], true);
        assert_eq!(vec!["标题A", "标题B"], before.accepted.iter().map(|r| r.title.as_str()).collect::<Vec<_>>());
        // 普通的冒号是标题的一部分，不当成链接说明去掉。
        let colon = parse_import_text(None, "", "第一季： https://pan.quark.cn/s/a", &[], true);
        assert_eq!("第一季：", colon.accepted[0].title);
        // 只要一个平台时，其它平台的链接照样过滤并计数。
        let only = parse_import_text(Provider::Baidu, "", "https://pan.quark.cn/s/a https://pan.baidu.com/s/1b", &[], true);
        assert_eq!((1, 1), (only.accepted.len(), only.filtered));
    }

    #[test]
    fn csv_should_split_mixed_platforms_and_platform_columns() {
        let csv = "标题,夸克链接,百度链接,提取码\n\
                   资源A,https://pan.quark.cn/s/a,链接：https://pan.baidu.com/s/1a,9x8y\n\
                   资源B,链接：https://pan.xunlei.com/s/b\n\
                   资源C,https://pan.baidu.com/s/1c 提取码：k9x2 https://pan.quark.cn/s/c\n\
                   资源D,pan.quark.cn/s/d\n\
                   只有一列";
        let result = parse_import_csv(None, "", csv, &[], true);
        assert_eq!(
            pairs(&result),
            [
                (Provider::Quark, "资源A", "https://pan.quark.cn/s/a"),
                (Provider::Baidu, "资源A", "https://pan.baidu.com/s/1a?pwd=9x8y"),
                (Provider::Xunlei, "资源B", "https://pan.xunlei.com/s/b"),
                (Provider::Baidu, "资源C", "https://pan.baidu.com/s/1c?pwd=k9x2"),
                (Provider::Quark, "资源C", "https://pan.quark.cn/s/c"),
                (Provider::Quark, "资源D", "pan.quark.cn/s/d"),
            ],
        );
        assert_eq!(2, result.filtered);
        // 没有表头时，标题里带「标题」「链接」的首行不会被当成表头丢掉。
        assert_eq!(1, parse_import_csv(None, "", "标题一,https://pan.quark.cn/s/a", &[], true).accepted.len());
    }

    #[test]
    fn csv_access_codes_and_blank_platform_columns() {
        let urls = |csv: &str| -> Vec<String> {
            parse_import_csv(None, "", csv, &[], true).accepted.into_iter().map(|r| r.source_url).collect()
        };
        // 夸克列为空或填了占位文字，百度链接照样识别，提取码取它右边的。
        assert_eq!(urls("标题,夸克,百度,提取码\nA,,https://pan.baidu.com/s/1a,9x8y"), ["https://pan.baidu.com/s/1a?pwd=9x8y"]);
        assert_eq!(urls("标题,夸克,百度\nA,无,https://pan.baidu.com/s/1a"), ["https://pan.baidu.com/s/1a"]);
        // 提取码列不挨着百度列。
        assert_eq!(
            urls("A,https://pan.baidu.com/s/1c,https://pan.xunlei.com/s/b,9x8y"),
            ["https://pan.baidu.com/s/1c?pwd=9x8y", "https://pan.xunlei.com/s/b"],
        );
        // 两个百度链接各用各的；备注开头的数字不是提取码。
        assert_eq!(
            urls("A,https://pan.baidu.com/s/1a,https://pan.baidu.com/s/1b,9x8y"),
            ["https://pan.baidu.com/s/1a", "https://pan.baidu.com/s/1b?pwd=9x8y"],
        );
        assert_eq!(
            urls("A,https://pan.baidu.com/s/1a,1080P全集,https://pan.quark.cn/s/b"),
            ["https://pan.baidu.com/s/1a", "https://pan.quark.cn/s/b"],
        );
        // 只有一个链接时，标题里写的提取码也算；没写 https:// 的也能补提取码。
        assert_eq!(urls("A 提取码：k9x2,https://pan.baidu.com/s/1a"), ["https://pan.baidu.com/s/1a?pwd=k9x2"]);
        assert_eq!(urls("A,pan.baidu.com/s/1a,9x8y"), ["pan.baidu.com/s/1a?pwd=9x8y"]);
        // 链接写在第一列。
        let first = parse_import_csv(None, "", "https://pan.quark.cn/s/a 标题A", &[], true);
        assert_eq!("标题A", first.accepted[0].title);
    }

    #[test]
    fn several_links_with_codes_or_titles_on_either_side() {
        let parse = |text: &str| -> Vec<(String, String)> {
            parse_import_text(None, "", text, &[], false).accepted.into_iter().map(|r| (r.title, r.source_url)).collect()
        };
        let urls = |text: &str| parse(text).into_iter().map(|r| r.1).collect::<Vec<_>>();
        assert_eq!(
            urls("百度 提取码：9x8y https://pan.baidu.com/s/1b 夸克 https://pan.quark.cn/s/a"),
            ["https://pan.baidu.com/s/1b?pwd=9x8y", "https://pan.quark.cn/s/a"],
        );
        assert_eq!(
            urls("https://pan.quark.cn/s/a 百度 提取码：9x8y https://pan.baidu.com/s/1b"),
            ["https://pan.quark.cn/s/a", "https://pan.baidu.com/s/1b?pwd=9x8y"],
        );
        assert_eq!(
            urls("提取码：aaaa https://pan.baidu.com/s/1a 提取码：bbbb https://pan.baidu.com/s/1b"),
            ["https://pan.baidu.com/s/1a?pwd=aaaa", "https://pan.baidu.com/s/1b?pwd=bbbb"],
        );
        assert_eq!(
            urls("https://pan.baidu.com/s/1a 提取码：aaaa https://pan.baidu.com/s/1b"),
            ["https://pan.baidu.com/s/1a?pwd=aaaa", "https://pan.baidu.com/s/1b"],
        );
        // 标题在后面、最后一个没有标题时不错位。
        let titles: Vec<_> = parse("https://pan.quark.cn/s/a 标题A https://pan.baidu.com/s/1b").into_iter().map(|r| r.0).collect();
        assert_eq!(titles, ["标题A", "未命名资源"]);
        // Markdown 链接和首尾相连的链接。
        let one = |title: &str, url: &str| vec![(title.to_string(), url.to_string())];
        assert_eq!(parse("[https://pan.quark.cn/s/a](https://pan.quark.cn/s/a)"), one("未命名资源", "https://pan.quark.cn/s/a"));
        assert_eq!(parse("[标题A](https://pan.quark.cn/s/a)"), one("标题A", "https://pan.quark.cn/s/a"));
        assert_eq!(urls("https://pan.quark.cn/s/ahttps://pan.xunlei.com/s/b"), ["https://pan.quark.cn/s/a", "https://pan.xunlei.com/s/b"]);
    }

    fn parsed(result: ImportParseResult) -> Vec<(String, String)> {
        result.accepted.into_iter().map(|r| (r.title, r.source_url)).collect()
    }

    fn expect(rows: &[(&str, &str)]) -> Vec<(String, String)> {
        rows.iter().map(|(title, url)| (title.to_string(), url.to_string())).collect()
    }

    #[test]
    fn pasted_table_rows_notes_and_codes_far_from_the_link() {
        let text = |text: &str| parsed(parse_import_text(None, "", text, &[], true));
        let both = expect(&[("标题A", "https://pan.quark.cn/s/a"), ("标题A", "https://pan.baidu.com/s/1a?pwd=9x8y")]);
        assert_eq!(text("标题A\thttps://pan.quark.cn/s/a\thttps://pan.baidu.com/s/1a\t9x8y"), both);
        assert_eq!(text("标题A,https://pan.quark.cn/s/a,,https://pan.baidu.com/s/1a,9x8y"), both);
        // 逗号隔开的「标题,链接,标题,链接」不是表格，标题各归各的。
        assert_eq!(
            text("标题A,https://pan.quark.cn/s/a,标题B,https://pan.baidu.com/s/1b"),
            expect(&[("标题A", "https://pan.quark.cn/s/a"), ("标题B", "https://pan.baidu.com/s/1b")]),
        );
        // 标题在前时，行尾的备注不会顶掉标题。
        assert_eq!(
            text("标题A https://pan.quark.cn/s/a 标题B https://pan.baidu.com/s/1b 提取码：9x8y 永久有效"),
            expect(&[("标题A", "https://pan.quark.cn/s/a"), ("标题B", "https://pan.baidu.com/s/1b?pwd=9x8y")]),
        );
        // 百度链接和提取码之间隔着别的平台。
        assert_eq!(
            text("百度 https://pan.baidu.com/s/1b 夸克 https://pan.quark.cn/s/a 提取码：9x8y"),
            expect(&[("未命名资源", "https://pan.baidu.com/s/1b?pwd=9x8y"), ("未命名资源", "https://pan.quark.cn/s/a")]),
        );
    }

    #[test]
    fn access_code_on_the_next_line_belongs_to_the_previous_baidu_link() {
        let result = parse_import_text(None, "", "链接：https://pan.baidu.com/s/1a\n\n提取码：9x8y\n提取码：zzzz", &[], true);
        // 第二个提取码没有链接可补，照常计入过滤。
        assert_eq!(1, result.filtered);
        assert_eq!(parsed(result), expect(&[("未命名资源", "https://pan.baidu.com/s/1a?pwd=9x8y")]));
        let other = parse_import_text(None, "", "https://pan.baidu.com/s/1a\n解压密码：1234\nhttps://pan.quark.cn/s/a\n提取码：9x8y", &[], true);
        assert_eq!(2, other.filtered);
        assert!(other.accepted.iter().all(|r| !r.source_url.contains("pwd=")));
    }

    #[test]
    fn csv_title_column_bare_hosts_and_noted_codes() {
        let csv = |csv: &str| parsed(parse_import_csv(None, "", csv, &[], true));
        assert_eq!(csv("链接,标题\nhttps://pan.quark.cn/s/a,标题A"), expect(&[("标题A", "https://pan.quark.cn/s/a")]));
        assert_eq!(
            csv("序号,标题,链接,提取码\n1,电影A,https://pan.baidu.com/s/1a,9x8y（永久）\n2,,https://pan.baidu.com/s/1b,k9x2 永久有效"),
            expect(&[("电影A", "https://pan.baidu.com/s/1a?pwd=9x8y"), ("2", "https://pan.baidu.com/s/1b?pwd=k9x2")]),
        );
        // 没有表头：跳过序号；首列恰好 4 个字母也是标题。
        assert_eq!(csv("7,电影B,https://pan.quark.cn/s/b"), expect(&[("电影B", "https://pan.quark.cn/s/b")]));
        assert_eq!(csv("Dify,https://pan.quark.cn/s/c"), expect(&[("Dify", "https://pan.quark.cn/s/c")]));
        // 同一行里没写 https:// 的链接也要识别。
        assert_eq!(
            csv("A,pan.quark.cn/s/a,https://pan.baidu.com/s/1a,9x8y"),
            expect(&[("A", "pan.quark.cn/s/a"), ("A", "https://pan.baidu.com/s/1a?pwd=9x8y")]),
        );
    }

    #[test]
    fn titles_are_not_mistaken_for_access_codes_or_markdown() {
        let text = |text: &str| parsed(parse_import_text(None, "", text, &[], true));
        for title in ["达芬奇密码 2006", "Source Code 2011", "夸克提取码：9x8y"] {
            assert_eq!(text(&format!("https://pan.baidu.com/s/1a\n{title}")), expect(&[("未命名资源", "https://pan.baidu.com/s/1a")]), "{title}");
        }
        for code in ["密码：9x8y", "pwd=9x8y", "百度提取码 9x8y"] {
            assert_eq!(text(&format!("https://pan.baidu.com/s/1a\n{code}")), expect(&[("未命名资源", "https://pan.baidu.com/s/1a?pwd=9x8y")]), "{code}");
        }
        // 百度链接不是上一行最后一个链接。
        assert_eq!(
            text("电影 https://pan.baidu.com/s/1b https://pan.quark.cn/s/a\n提取码：ab12"),
            expect(&[("电影", "https://pan.baidu.com/s/1b?pwd=ab12"), ("电影", "https://pan.quark.cn/s/a")]),
        );
        assert_eq!(text("电影[4K](全集) https://pan.quark.cn/s/a"), expect(&[("电影[4K](全集)", "https://pan.quark.cn/s/a")]));
        assert_eq!(text("合集](https://pan.quark.cn/s/a)"), expect(&[("合集", "https://pan.quark.cn/s/a")]));
    }

    #[test]
    fn csv_headers_serials_tabs_and_paired_codes() {
        let csv = |csv: &str| parsed(parse_import_csv(None, "", csv, &[], true));
        let quark = |title: &str| expect(&[(title, "https://pan.quark.cn/s/a")]);
        assert_eq!(csv("片名,链接,渠道名称\n电影A,https://pan.quark.cn/s/a,抖音"), quark("电影A"));
        assert_eq!(csv("资源,链接,渠道名称\n电影A,https://pan.quark.cn/s/a,抖音"), quark("电影A"));
        // 纯数字的片名不是序号。
        assert_eq!(csv("1917,https://pan.quark.cn/s/a,,战争片"), quark("1917"));
        assert_eq!(csv(",https://pan.quark.cn/s/a,,战争片"), quark("战争片"));
        // 制表符分隔的文件。
        assert_eq!(csv("标题\t链接\t提取码\n电影,全集\thttps://pan.baidu.com/s/1b\tab12"), expect(&[("电影,全集", "https://pan.baidu.com/s/1b?pwd=ab12")]));
        // 夸克的提取码不给百度。
        let both = expect(&[("电影", "https://pan.baidu.com/s/1b"), ("电影", "https://pan.quark.cn/s/a")]);
        assert_eq!(csv("标题,百度链接,夸克链接,夸克提取码\n电影,https://pan.baidu.com/s/1b,https://pan.quark.cn/s/a,qk12\n缺列"), both);
        assert_eq!(csv("电影,https://pan.baidu.com/s/1b,,https://pan.quark.cn/s/a,qk12"), both);
    }

    #[test]
    fn several_markdown_links_on_one_line_keep_their_titles() {
        let text = |text: &str| parsed(parse_import_text(None, "", text, &[], true));
        assert_eq!(
            text("[标题A](https://pan.quark.cn/s/a) [标题B](https://pan.baidu.com/s/1b) 提取码：9x8y"),
            expect(&[("标题A", "https://pan.quark.cn/s/a"), ("标题B", "https://pan.baidu.com/s/1b?pwd=9x8y")]),
        );
        assert_eq!(
            text("[电影[4K]](https://pan.quark.cn/s/a) | [剧集(全)](https://pan.xunlei.com/s/x)"),
            expect(&[("电影[4K]", "https://pan.quark.cn/s/a"), ("剧集(全)", "https://pan.xunlei.com/s/x")]),
        );
    }

    #[test]
    fn codes_and_platform_words_belong_to_the_link_they_describe() {
        let text = |text: &str| parsed(parse_import_text(None, "", text, &[], true));
        let (quark, baidu) = ("https://pan.quark.cn/s/a", "https://pan.baidu.com/s/1b");
        let coded = "https://pan.baidu.com/s/1b?pwd=ab12";
        let named = |title: &str, first: &str, second: &str| expect(&[(title, first), (title, second)]);
        let unnamed = |first: &str, second: &str| named("未命名资源", first, second);
        // 夸克链接后面的是夸克的；百度的写在下一行。
        assert_eq!(text(&format!("夸克 {quark} 提取码：qk12 百度 {baidu}")), unnamed(quark, baidu));
        assert_eq!(text(&format!("夸克 {quark} 提取码：qk12 百度 {baidu}\n提取码：ab12")), unnamed(quark, coded));
        assert_eq!(text(&format!("{baidu} 夸克 提取码：qk12 {quark}")), unnamed(baidu, quark));
        assert_eq!(text(&format!("夸克 提取码：qk12 {quark} 百度 {baidu}")), unnamed(quark, baidu));
        // 提取码写在行首，或都写在各自链接前面。
        assert_eq!(text(&format!("提取码：ab12 {quark} {baidu}")), unnamed(quark, coded));
        assert_eq!(text(&format!("提取码：qk12 {quark} 提取码：ab12 {baidu}")), unnamed(quark, coded));
        // 「夸克链接：」只是说明。
        assert_eq!(text(&format!("夸克链接：{quark}")), expect(&[("未命名资源", quark)]));
        assert_eq!(text(&format!("课程合集 夸克链接：{quark} 百度链接：{baidu}")), named("课程合集", quark, baidu));
        assert_eq!(text(&format!("课程合集 夸克 {quark} 百度网盘 {baidu}")), named("课程合集", quark, baidu));
    }

    #[test]
    fn csv_titles_are_never_taken_as_access_codes() {
        let csv = |csv: &str| parsed(parse_import_csv(None, "", csv, &[], true));
        for title in ["2012 世界末日", "1917", "达芬奇密码 2006"] {
            assert_eq!(
                csv(&format!("链接,标题,提取码\nhttps://pan.baidu.com/s/1a,{title},9x8y")),
                expect(&[(title, "https://pan.baidu.com/s/1a?pwd=9x8y")]),
            );
            assert_eq!(csv(&format!("{title},https://pan.baidu.com/s/1a")), expect(&[(title, "https://pan.baidu.com/s/1a")]));
        }
        // 表头写明了提取码列：那一列是空的，也不拿备注凑数。
        assert_eq!(csv("标题,链接,备注,提取码\nA,https://pan.baidu.com/s/1a,2024 新版,"), expect(&[("A", "https://pan.baidu.com/s/1a")]));
    }
}
