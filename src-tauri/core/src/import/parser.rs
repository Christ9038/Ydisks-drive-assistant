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

/// 宽松提取：直接取文本开头的 4 位字母数字作为提取码，不足 4 位返回 `None`。
fn extract_loose_access_code(text: &str) -> Option<String> {
    let code = text
        .trim()
        .trim_matches(|ch: char| matches!(ch, ',' | '，' | ';' | '；'))
        .chars()
        .take_while(|ch| ch.is_ascii_alphanumeric())
        .take(4)
        .collect::<String>();
    (code.len() == 4).then_some(code)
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
                Some(rest) => Some(rest).filter(|rest| !rest.is_empty()),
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

/// 整理出标题：去掉链接、分隔符、提取码和链接说明。
fn clean_title(text: &str) -> String {
    let mut text = strip_urls(text);
    // Markdown 链接「[标题](地址)」只留标题。
    if text.contains("](") {
        text = text.replace("](", " ").replace(['[', ')'], " ");
    }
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
    let links = find_share_urls(line);
    if links.len() > 1 {
        return parse_multi_link_line(line, &links);
    }
    let Some(raw_source_url) = extract_url(line) else {
        return Vec::new();
    };
    let source_url = append_baidu_pwd_from_text(&raw_source_url, line);
    vec![resource(clean_title(line), source_url)]
}

/// 一行里有多个网盘链接。标题和提取码可能都写在链接前面，也可能都写在后面，先按整行判断是哪种写法；
/// 某个链接旁边没有标题时，用行首的文字。
fn parse_multi_link_line(line: &str, links: &[Range<usize>]) -> Vec<ParsedImportResource> {
    let title_of = |text: &str| {
        let title = clean_title(text);
        let only_platform = PLATFORM_WORDS.contains(&title.as_str());
        if only_platform { String::new() } else { title }
    };
    let after = |index: usize| {
        let end = links.get(index + 1).map_or(line.len(), |next| next.start);
        &line[links[index].end..end]
    };
    let leading = title_of(&line[..links[0].start]);
    let titles_after = !title_of(after(links.len() - 1)).is_empty()
        || (leading.is_empty() && !title_of(after(0)).is_empty());
    let before = |index: usize| match index {
        0 => &line[..links[0].start],
        _ => after(index - 1),
    };
    let code_of = |text: &str| extract_labeled_access_code(&strip_urls(text));
    let codes_before = code_of(before(0)).is_some() && code_of(after(links.len() - 1)).is_none();
    let is_baidu = |index: usize| detect_provider(&line[links[index].clone()]) == Provider::Baidu;
    let access_code = |index: usize| {
        if codes_before {
            return code_of(before(index));
        }
        // 前一个链接也是百度时，中间的提取码归前一个。
        code_of(after(index)).or_else(|| {
            let free = index == 0 || !is_baidu(index - 1);
            free.then(|| code_of(before(index))).flatten()
        })
    };
    links
        .iter()
        .enumerate()
        .map(|(index, range)| {
            let own = if titles_after {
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

/// 解析单行 CSV 为资源：首列为标题，其余各列里的网盘链接各成一条，共用标题（例如每个平台一列）；
/// 首行没有链接又命中表头关键词时跳过。
fn parse_csv_line(cells: &[String], index: usize) -> Vec<ParsedImportResource> {
    let links: Vec<(usize, Vec<Range<usize>>)> = cells
        .iter()
        .enumerate()
        .map(|(column, cell)| (column, find_share_urls(cell)))
        .filter(|(_, ranges)| !ranges.is_empty())
        .collect();
    let first = cells.first().map(String::as_str).unwrap_or_default();
    if links.is_empty() {
        let line = cells.join(",");
        let header = index == 0 && (line.contains("标题") || line.contains("链接"));
        // 没写 https:// 的链接只认第二列；认不出平台的由调用方计入过滤。
        return cells
            .get(1)
            .map(|cell| normalize_share_url(cell))
            .filter(|url| !header && !url.is_empty())
            .map(|url| {
                let url = with_access_code(url, access_code_right_of(cells, 1));
                vec![resource(first.trim().to_string(), url)]
            })
            .unwrap_or_default();
    }
    let title = if find_urls(first).is_empty() {
        first.trim().to_string()
    } else {
        clean_title(first)
    };
    let only_one = links.iter().map(|(_, ranges)| ranges.len()).sum::<usize>() == 1;
    let mut out = Vec::new();
    for (column, ranges) in links {
        let cell = &cells[column];
        for (at, range) in ranges.iter().enumerate() {
            let next = ranges.get(at + 1).map(|next| next.start);
            let code = extract_labeled_access_code(&strip_urls(&cell[range.end..next.unwrap_or(cell.len())]))
                .or_else(|| next.is_none().then(|| access_code_right_of(cells, column)).flatten())
                // 只有一个链接时，写在哪里的提取码都是它的。
                .or_else(|| {
                    only_one
                        .then(|| extract_labeled_access_code(&strip_urls(&cells.join(" "))))
                        .flatten()
                });
            let url = normalize_share_url(&cell[range.clone()]);
            out.push(resource(title.clone(), with_access_code(url, code)));
        }
    }
    out
}

/// 从某一列往右找提取码：跳过其它平台的链接列，遇到下一个百度链接为止。
/// 没有「提取码」字样时，整格恰好 4 位字母数字才算，备注（如「1080P全集」）不算。
fn access_code_right_of(cells: &[String], column: usize) -> Option<String> {
    cells
        .iter()
        .skip(column + 1)
        .take_while(|cell| detect_provider(cell) != Provider::Baidu)
        .filter(|cell| find_urls(cell).is_empty())
        .find_map(|cell| {
            let bare = cell.trim().trim_matches([',', '，', ';', '；']);
            let exact = bare.len() == 4 && bare.chars().all(|ch| ch.is_ascii_alphanumeric());
            extract_labeled_access_code(cell).or_else(|| exact.then(|| bare.to_string()))
        })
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
        text.lines()
            .map(str::trim)
            .filter(|line| !line.is_empty())
            .map(parse_resource_line)
            .collect(),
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
    parse_import_items(
        provider.into(),
        account_id,
        split_csv(text)
            .iter()
            .enumerate()
            .map(|(index, cells)| parse_csv_line(cells, index))
            .collect(),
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
            parse_csv_line(&split_csv("标题,网盘链接,提取码")[0], 0),
            "header row at index 0 is skipped",
        );
        assert_eq!(
            vec![ParsedImportResource {
                title: "标题A".to_string(),
                provider: Provider::Quark,
                source_url: "https://pan.quark.cn/s/aaa".to_string(),
            }],
            parse_csv_line(&split_csv("标题A,https://pan.quark.cn/s/aaa,")[0], 1),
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
}
