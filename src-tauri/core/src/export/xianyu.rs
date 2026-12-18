//! 导出为虚拟商品管理系统（Ydisks 闲鱼助手）可直接导入的 CSV 文件。
//!
//! 全部是纯函数：不访问网络与数据库，Lite 与 Pro 的界面共用。格式依据闲鱼助手的三个导入入口：
//! 卡密组批量创建、资源库商品模板导入、批量铺货。写法与闲鱼助手自带的模板一致：
//! UTF-8 + BOM、数据单元格加双引号（表头不加）、`""` 转义、`\r\n` 换行。

use serde::{Deserialize, Serialize};
use url::Url;

use crate::types::Provider;

/// 卡密组批量创建每个文件最多的行数（闲鱼助手 `maxCardBatchRows`）。
pub const CARD_BATCH_MAX_ROWS: usize = 200;
/// 商品模板导入每个文件最多的行数（闲鱼助手 `MaxImportRows`）。
pub const PRODUCT_TEMPLATE_MAX_ROWS: usize = 300;
/// 批量铺货每个文件最多的行数（闲鱼助手 `maxPublishBatchRows`）。
pub const LISTING_MAX_ROWS: usize = 50;
/// 模板名称最长字数、商品标题最长字数（闲鱼助手 `library/templates.go`）。
const TEMPLATE_NAME_MAX_CHARS: usize = 100;
const TITLE_MAX_CHARS: usize = 255;

/// 默认的发货文案模板。
pub const DEFAULT_CONTENT_TEMPLATE: &str = "{title}\n链接：{url}\n提取码：{code}";

/// 导出目标，对应闲鱼助手的三个导入入口。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum XianyuTarget {
    /// 卡密 → 批量导入：每个资源一个文本型卡密组。
    CardBatch,
    /// 资源库 → 商品模板导入。
    ProductTemplate,
    /// 商品 → 批量铺货。
    Listing,
}

/// 待导出的一条资源。
#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ExportLink {
    /// 资源标题。
    pub title: String,
    /// 网盘平台。
    pub provider: Provider,
    /// 分享链接（可能自带 `?pwd=`）。
    pub share_url: String,
    /// 提取码；为空时从分享链接的查询参数里取。
    #[serde(default)]
    pub passcode: Option<String>,
}

/// 一个商品最多使用多少张图片（闲鱼助手每行最多 9 张）。
pub const MAX_PICKS: usize = 9;

/// 一个 CSV 最多引用多少张图片：闲鱼助手的图片 ZIP 最多 500 个文件，而 macOS 访达压缩带下载属性的图片时
/// 会为每个文件额外放一个 `__MACOSX/._*`，条目数接近翻倍，所以按一半再留余量。
pub const MAX_IMAGES_PER_FILE: usize = 240;

/// 图片列在带图片列的两种表里都是第 7 列（从 0 数是 6）。
const IMAGE_COLUMN: usize = 6;

/// 名字只由数字组成（`0`、`12`），返回数值。
fn number_of(name: &str) -> Option<u32> {
    (!name.is_empty() && name.len() <= 9 && name.bytes().all(|b| b.is_ascii_digit())).then(|| name.parse().ok()).flatten()
}

/// 解析“使用哪几张图”：`0`、`0,1,2`、`0-2`，分隔符可以是逗号、顿号、空格；留空表示用户还没设定，返回空列表（此时没有图片网址就不能导出）。
pub fn parse_numbers(spec: &str) -> Result<Vec<u32>, String> {
    let bad = || format!("图片编号“{}”写法不对，请写成 0 或 0,1,2 或 0-2", spec.trim());
    let mut numbers: Vec<u32> = Vec::new();
    let mut push = |n: u32| {
        if !numbers.contains(&n) {
            numbers.push(n);
        }
    };
    let mut any = false;
    for part in spec.split(|c: char| matches!(c, ',' | '，' | '、' | ';' | '；') || c.is_whitespace()).filter(|p| !p.is_empty()) {
        any = true;
        match part.split_once('-') {
            Some((from, to)) => {
                let (from, to) = (number_of(from).ok_or_else(bad)?, number_of(to).ok_or_else(bad)?);
                if from > to || (to - from) as usize >= MAX_PICKS {
                    return Err(bad());
                }
                (from..=to).for_each(&mut push);
            }
            None => push(number_of(part).ok_or_else(bad)?),
        }
    }
    if !any {
        return Ok(Vec::new());
    }
    if numbers.len() > MAX_PICKS {
        return Err(format!("一个商品最多使用 {MAX_PICKS} 张图片"));
    }
    Ok(numbers)
}

/// 图片列里预填的路径：`<行号>/<图片编号>.jpg`，如 `2/0.jpg`。行号是商品在所在 CSV 里的行号（表头是第 1 行，
/// 第一个商品是第 2 行），每个 CSV 各自从 2 开始：用户打开哪个文件，就对着哪个文件的行号准备图片。
/// 每个商品一个文件夹，看路径就知道属于哪一行；只由配置和行号决定。
fn planned_path(row_in_file: usize, number: u32) -> String {
    format!("{}/{number}.jpg", row_in_file + 2)
}

/// 图片网址必须带协议：否则闲鱼助手会把它当成 ZIP 里的路径，整批导入失败。
fn is_web_url(text: &str) -> bool {
    let lower = text.to_ascii_lowercase();
    lower.starts_with("http://") || lower.starts_with("https://")
}

/// 导出选项。
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct XianyuExportOptions {
    /// 导出目标。
    pub target: Option<XianyuTarget>,
    /// 发货文案模板（仅卡密组使用），变量 `{title}` `{url}` `{code}` `{provider}`。
    #[serde(default)]
    pub content_template: Option<String>,
    /// 商品价格（元）。
    #[serde(default)]
    pub price: Option<String>,
    /// 库存，默认 99。
    #[serde(default)]
    pub stock: Option<u32>,
    /// 邮费模式，默认 `none`（无需邮寄）。
    #[serde(default)]
    pub postage_mode: Option<String>,
    /// 所有商品共用的图片网址；填了就写进每行，不再预填路径。
    #[serde(default)]
    pub image_url: Option<String>,
    /// 没填图片网址时，每个商品几张图：`0`、`0,1,2`、`0-2`（编号从 0 起）；图片列据此预填 `行号/编号.jpg`。
    /// 两者都没填时导出会报错：图片列不能是空的。
    #[serde(default)]
    pub image_numbers: Option<String>,
    /// 闲鱼助手里的发货模板 ID，写成 `T<id>`。
    #[serde(default)]
    pub delivery_template_id: Option<String>,
    /// 闲鱼账号 ID（仅批量铺货使用，可留空由导入时选择）。
    #[serde(default)]
    pub account_id: Option<String>,
    /// 文件名前缀，默认 `Ydisks-虚拟商品`。
    #[serde(default)]
    pub file_stem: Option<String>,
}

/// 一个导出文件。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ExportFile {
    /// 建议的文件名。
    pub file_name: String,
    /// 文件内容（已含 BOM）。
    pub content: String,
    /// 本文件的数据行数。
    pub rows: usize,
}

/// 未导出的条目及原因。
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SkippedLink {
    /// 资源标题。
    pub title: String,
    /// 原因。
    pub reason: String,
}

/// 导出结果。
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct XianyuExportResult {
    /// 生成的文件，超过行数上限时拆成多个。
    pub files: Vec<ExportFile>,
    /// 成功导出的条数。
    pub exported: usize,
    /// 被跳过的条目。
    pub skipped: Vec<SkippedLink>,
    /// 需要用户留意的提示。
    pub warnings: Vec<String>,
}

fn provider_label(provider: Provider) -> &'static str {
    match provider {
        Provider::Quark => "夸克网盘",
        Provider::Baidu => "百度网盘",
        Provider::Xunlei => "迅雷网盘",
        Provider::Unknown => "网盘",
    }
}

/// 取提取码：优先用显式提取码，其次取分享链接查询参数 `pwd` / `password`。
pub fn extract_code(link: &ExportLink) -> String {
    if let Some(code) = link.passcode.as_deref().map(str::trim).filter(|code| !code.is_empty()) {
        return code.to_string();
    }
    Url::parse(link.share_url.trim())
        .ok()
        .and_then(|url| {
            url.query_pairs()
                .find(|(key, value)| matches!(key.as_ref(), "pwd" | "password") && !value.trim().is_empty())
                .map(|(_, value)| value.trim().to_string())
        })
        .unwrap_or_default()
}

/// 渲染发货文案：替换 `{title}` `{url}` `{code}` `{provider}`；没有提取码时去掉含 `{code}` 的整行。
/// 一次扫描完成替换，标题里恰好出现 `{url}` 之类的文字不会被二次替换。
pub fn render_content(template: &str, title: &str, url: &str, code: &str, provider: &str) -> String {
    let lines: Vec<String> = template
        .replace("\r\n", "\n")
        .split('\n')
        .filter(|line| !(code.is_empty() && line.contains("{code}")))
        .map(|line| {
            let mut out = String::new();
            let mut rest = line;
            while let Some(start) = rest.find('{') {
                out.push_str(&rest[..start]);
                let tail = &rest[start..];
                let replaced = [
                    ("{title}", title),
                    ("{url}", url),
                    ("{code}", code),
                    ("{provider}", provider),
                ]
                .into_iter()
                .find(|(name, _)| tail.starts_with(name));
                match replaced {
                    Some((name, value)) => {
                        out.push_str(value);
                        rest = &tail[name.len()..];
                    }
                    None => {
                        out.push('{');
                        rest = &tail[1..];
                    }
                }
            }
            out.push_str(rest);
            out
        })
        .collect();
    lines.join("\n").trim().to_string()
}

/// CSV 单元格：双引号包裹；以 `= + - @` 开头的内容前加 `'`，避免 Excel 当公式执行。
fn csv_cell(value: &str) -> String {
    let safe = if value.starts_with(['=', '+', '-', '@', '\t', '\r']) {
        format!("'{value}")
    } else {
        value.to_string()
    };
    format!("\"{}\"", safe.replace('"', "\"\""))
}

/// 表头不加引号：闲鱼助手用 Go 的 CSV 读取器，BOM 之后紧跟引号时，第一个表头会带着引号被读成「"名称"」而匹配不上
/// （闲鱼助手自己下载的卡密模板也有这个问题）。表头都是固定的纯文本，不需要引号；数据单元格仍全部加引号。
fn csv_text(header: &[&str], rows: &[Vec<String>]) -> String {
    let mut lines = Vec::with_capacity(rows.len() + 1);
    lines.push(header.join(","));
    for row in rows {
        lines.push(row.iter().map(|cell| csv_cell(cell)).collect::<Vec<_>>().join(","));
    }
    format!("\u{feff}{}\r\n", lines.join("\r\n"))
}

fn truncate_chars(text: &str, max: usize) -> String {
    text.chars().take(max).collect()
}

/// 发货模板 ID 规整为 `T<id>`：纯数字补 `T`，`t`/`T` 开头统一成大写 `T`。
fn normalize_template_id(raw: &str) -> String {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return String::new();
    }
    if trimmed.chars().all(|ch| ch.is_ascii_digit()) {
        return format!("T{trimmed}");
    }
    match trimmed.strip_prefix(['t', 'T']) {
        Some(rest) if !rest.is_empty() && rest.chars().all(|ch| ch.is_ascii_digit()) => format!("T{rest}"),
        _ => trimmed.to_string(),
    }
}

/// 文件名里不能出现的字符替换成 `-`。
fn safe_stem(raw: Option<&str>) -> String {
    let cleaned: String = raw
        .map(str::trim)
        .filter(|stem| !stem.is_empty())
        .unwrap_or("Ydisks-虚拟商品")
        .chars()
        .map(|ch| if matches!(ch, '/' | '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|') || ch.is_control() { '-' } else { ch })
        .collect();
    cleaned
}

fn trimmed(option: &Option<String>) -> &str {
    option.as_deref().map(str::trim).unwrap_or("")
}

/// 生成闲鱼助手可导入的文件。
///
/// 返回 `Err` 仅当选项本身无效（未选目标、图片编号写错）；单条资源的问题记入 `skipped`。
///
/// 图片列：填了商品图片网址，所有商品都用它；没填就按“图片编号”配置预填 `<行号>/<编号>.jpg`
/// （如 `2/0.jpg;2/1.jpg`）。导出时用户还没有图片、也没法预知商品的顺序，所以这里只写路径，不读也不打包任何图片，
/// 用户对着导出的表格准备。
pub fn build_xianyu_export(
    links: &[ExportLink],
    options: &XianyuExportOptions,
) -> Result<XianyuExportResult, String> {
    let target = options.target.ok_or_else(|| "请选择导出目标".to_string())?;
    let stem = safe_stem(options.file_stem.as_deref());
    let template = options
        .content_template
        .as_deref()
        .filter(|text| !text.trim().is_empty())
        .unwrap_or(DEFAULT_CONTENT_TEMPLATE);

    let price = trimmed(&options.price);
    let image = trimmed(&options.image_url);
    let postage = Some(trimmed(&options.postage_mode))
        .filter(|mode| !mode.is_empty())
        .unwrap_or("none");
    let stock = options.stock.unwrap_or(99).to_string();
    let template_id = normalize_template_id(trimmed(&options.delivery_template_id));
    let account_id = trimmed(&options.account_id);

    // 卡密组没有图片列：残留的图片编号写法不影响它。
    let numbers = if target == XianyuTarget::CardBatch { Vec::new() } else { parse_numbers(trimmed(&options.image_numbers))? };
    if target != XianyuTarget::CardBatch && image.is_empty() && numbers.is_empty() {
        return Err("请设置每个商品几张图（表格里会按行号预填图片路径），或填写所有商品共用的图片网址".to_string());
    }
    if target != XianyuTarget::CardBatch && !image.is_empty() && !is_web_url(image) {
        return Err("商品图片网址要以 http:// 或 https:// 开头".to_string());
    }
    let mut skipped = Vec::new();
    let mut warnings = Vec::new();
    let mut rows: Vec<Vec<String>> = Vec::new();
    let mut without_code = 0usize;

    for link in links {
        let url = link.share_url.trim().to_string();
        if url.is_empty() {
            skipped.push(SkippedLink { title: link.title.clone(), reason: "没有可用的链接".to_string() });
            continue;
        }
        let title = link.title.trim();
        if title.is_empty() {
            skipped.push(SkippedLink { title: String::new(), reason: "标题为空".to_string() });
            continue;
        }
        let code = extract_code(link);
        if code.is_empty() {
            without_code += 1;
        }
        let delivery_enabled = if template_id.is_empty() { "否" } else { "是" };
        let row = match target {
            XianyuTarget::CardBatch => {
                let content = render_content(template, title, &url, &code, provider_label(link.provider));
                vec![
                    truncate_chars(title, TEMPLATE_NAME_MAX_CHARS),
                    "text".to_string(),
                    content,
                    String::new(),
                    "是".to_string(),
                    "0".to_string(),
                ]
            }
            XianyuTarget::ProductTemplate => vec![
                truncate_chars(title, TEMPLATE_NAME_MAX_CHARS),
                truncate_chars(title, TITLE_MAX_CHARS),
                String::new(),
                price.to_string(),
                stock.clone(),
                postage.to_string(),
                image.to_string(),
                delivery_enabled.to_string(),
                template_id.clone(),
                url,
                code,
            ],
            XianyuTarget::Listing => vec![
                account_id.to_string(),
                truncate_chars(title, TITLE_MAX_CHARS),
                String::new(),
                price.to_string(),
                stock.clone(),
                postage.to_string(),
                image.to_string(),
                delivery_enabled.to_string(),
                template_id.clone(),
                url,
                code,
            ],
        };
        rows.push(row);
    }

    if target != XianyuTarget::CardBatch {
        if price.is_empty() {
            warnings.push("未填写价格：价格列为空，导入前请补上。".to_string());
        }
        if image.is_empty() {
            let example = numbers.iter().map(|&n| planned_path(0, n)).collect::<Vec<_>>().join(";");
            warnings.push(format!(
                "图片列已按每个商品 {} 张图预填路径（第 2 行是 {example}）：文件夹号就是商品在 CSV 里的行号（表头是第 1 行，第一个商品是第 2 行），每个 CSV 的行号都从 2 开始。请对着表格给每个商品建一个文件夹，图片文件名与表格里完全一致（包括扩展名，没有图片可参照时一律是 .jpg），选中这些编号文件夹一起压缩成 ZIP（不要压缩它们外面那一层），导入时与 CSV 一起上传。闲鱼助手要求 ZIP 不超过 200 MiB、单张图片不超过 10 MiB。",
                numbers.len()
            ));
        }
        if template_id.is_empty() {
            warnings.push("未填写发货模板 ID：已关闭「付款发货」，导入后需在对方系统里设置发货。".to_string());
        }
        if without_code > 0 && !template_id.is_empty() {
            warnings.push(format!(
                "{without_code} 条没有提取码：若发货模板引用了 {{{{custom.code}}}}，这些行导入时会提示缺少变量。"
            ));
        }
    } else if without_code > 0 && template.contains("{code}") {
        warnings.push(format!("{without_code} 条没有提取码：文案里含提取码的那一行已去掉。"));
    }

    let (header, limit, label): (&[&str], usize, &str) = match target {
        XianyuTarget::CardBatch => (&["名称", "类型", "内容", "描述", "启用", "延迟秒"], CARD_BATCH_MAX_ROWS, "卡密组"),
        XianyuTarget::ProductTemplate => (
            &[
                "模板名称", "标题", "描述", "价格", "库存", "邮费模式", "图片", "付款发货启用", "付款发货内容",
                "变量.link", "变量.code",
            ],
            PRODUCT_TEMPLATE_MAX_ROWS,
            "商品模板",
        ),
        XianyuTarget::Listing => (
            &[
                "账号ID", "标题", "描述", "价格", "库存", "邮费模式", "图片", "付款发货启用", "付款发货内容",
                "变量.link", "变量.code",
            ],
            LISTING_MAX_ROWS,
            "批量铺货",
        ),
    };

    let exported = rows.len();
    // 每个文件不超过行数上限；没填图片网址时，每个文件里的图片路径按该文件自己的行号预填。
    let prefill = target != XianyuTarget::CardBatch && image.is_empty();
    // 预填路径时再按图片数收紧每个文件的行数，保证照表打出的 ZIP 能整包导入。
    let limit = if prefill { limit.min(MAX_IMAGES_PER_FILE / numbers.len()) } else { limit };
    let chunks: Vec<&[Vec<String>]> = rows.chunks(limit).collect();
    let multiple = chunks.len() > 1;
    if prefill && multiple {
        warnings.push("分成了多个 CSV，它们的图片路径是重复的（都从 2/0.jpg 开始）：每个 CSV 要单独建一套文件夹、单独打一个 ZIP，不能混用，否则商品会配错图。".to_string());
    }
    let mut files = Vec::with_capacity(chunks.len());
    for (number, chunk) in chunks.iter().enumerate() {
        let base = if multiple { format!("{stem}-{label}-{}", number + 1) } else { format!("{stem}-{label}") };
        let mut chunk_rows = chunk.to_vec();
        if prefill {
            for (row_in_file, row) in chunk_rows.iter_mut().enumerate() {
                // 多张图片用英文分号隔开（导入时的写法）。
                row[IMAGE_COLUMN] = numbers.iter().map(|&n| planned_path(row_in_file, n)).collect::<Vec<_>>().join(";");
            }
        }
        files.push(ExportFile { file_name: format!("{base}.csv"), content: csv_text(header, &chunk_rows), rows: chunk.len() });
    }

    Ok(XianyuExportResult { files, exported, skipped, warnings })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn link(title: &str, provider: Provider, url: &str) -> ExportLink {
        ExportLink {
            title: title.to_string(),
            provider,
            share_url: url.to_string(),
            passcode: None,
        }
    }

    fn opts(target: XianyuTarget) -> XianyuExportOptions {
        XianyuExportOptions { target: Some(target), image_numbers: Some("0,1".into()), ..Default::default() }
    }

    #[test]
    fn card_batch_renders_text_cards_byte_for_byte() {
        let links = vec![
            link("资源A", Provider::Baidu, "https://pan.baidu.com/s/1abc?pwd=k9x2"),
            link("资源B", Provider::Quark, "https://pan.quark.cn/s/xyz"),
        ];
        let result = build_xianyu_export(&links, &opts(XianyuTarget::CardBatch)).unwrap();
        assert_eq!((result.exported, result.files.len(), result.skipped.len()), (2, 1, 0));
        let file = &result.files[0];
        assert_eq!((file.file_name.as_str(), file.rows), ("Ydisks-虚拟商品-卡密组.csv", 2));
        let expected = "\u{feff}名称,类型,内容,描述,启用,延迟秒\r\n\
            \"资源A\",\"text\",\"资源A\n链接：https://pan.baidu.com/s/1abc?pwd=k9x2\n提取码：k9x2\",\"\",\"是\",\"0\"\r\n\
            \"资源B\",\"text\",\"资源B\n链接：https://pan.quark.cn/s/xyz\",\"\",\"是\",\"0\"\r\n";
        assert_eq!(file.content, expected);
        // 资源B 没有提取码：含 {code} 的行被去掉，并给出提示
        assert_eq!(result.warnings, vec!["1 条没有提取码：文案里含提取码的那一行已去掉。".to_string()]);
    }

    #[test]
    fn card_batch_custom_template_and_provider_labels() {
        let mut options = opts(XianyuTarget::CardBatch);
        options.content_template = Some("{provider} {title} {url} {code} {x} {".to_string());
        let links = vec![
            link("甲", Provider::Quark, "https://a"),
            link("乙", Provider::Baidu, "https://b"),
            link("丙", Provider::Xunlei, "https://c"),
            link("丁", Provider::Unknown, "https://d"),
        ];
        let result = build_xianyu_export(&links, &options).unwrap();
        let content = &result.files[0].content;
        // 提取码为空：含 {code} 的整行被去掉，所以内容为空
        assert!(content.contains("\"甲\",\"text\",\"\""));
        options.content_template = Some("{provider}|{title}|{x}|{".to_string());
        let result = build_xianyu_export(&links, &options).unwrap();
        let content = &result.files[0].content;
        for expected in ["夸克网盘|甲|{x}|{", "百度网盘|乙|", "迅雷网盘|丙|", "网盘|丁|"] {
            assert!(content.contains(expected), "{expected}");
        }
        // 无提取码，模板不含 {code}：不提示
        assert!(result.warnings.is_empty());
    }

    #[test]
    fn render_content_does_not_resubstitute_and_handles_crlf() {
        let text = render_content("{title}\r\n{url}\r\n提取码{code}", "含{url}的标题", "https://u", "1234", "p");
        assert_eq!(text, "含{url}的标题\nhttps://u\n提取码1234");
        assert_eq!(render_content("  {title}  ", "t", "u", "", "p"), "t");
    }

    #[test]
    fn product_template_columns_and_warnings() {
        let mut options = opts(XianyuTarget::ProductTemplate);
        options.delivery_template_id = Some(" 7 ".to_string());
        options.price = Some("9.90".to_string());
        options.image_url = Some("https://img/1.jpg".to_string());
        options.stock = Some(5);
        options.postage_mode = Some("free".to_string());
        let mut with_code = link("夸克\"精选\"", Provider::Quark, "https://pan.quark.cn/s/q1");
        with_code.passcode = Some(" ab12 ".to_string());
        let links = vec![with_code, link("=SUM(1)", Provider::Quark, "https://pan.quark.cn/s/q2")];
        let result = build_xianyu_export(&links, &options).unwrap();
        let expected = "\u{feff}模板名称,标题,描述,价格,库存,邮费模式,图片,付款发货启用,付款发货内容,变量.link,变量.code\r\n\
            \"夸克\"\"精选\"\"\",\"夸克\"\"精选\"\"\",\"\",\"9.90\",\"5\",\"free\",\"https://img/1.jpg\",\"是\",\"T7\",\"https://pan.quark.cn/s/q1\",\"ab12\"\r\n\
            \"'=SUM(1)\",\"'=SUM(1)\",\"\",\"9.90\",\"5\",\"free\",\"https://img/1.jpg\",\"是\",\"T7\",\"https://pan.quark.cn/s/q2\",\"\"\r\n";
        assert_eq!(result.files[0].content, expected);
        assert_eq!(result.files[0].file_name, "Ydisks-虚拟商品-商品模板.csv");
        assert_eq!(
            result.warnings,
            vec!["1 条没有提取码：若发货模板引用了 {{custom.code}}，这些行导入时会提示缺少变量。".to_string()]
        );
    }

    #[test]
    fn listing_uses_defaults_and_warns_about_missing_fields() {
        let mut options = opts(XianyuTarget::Listing);
        options.account_id = Some("acc-1".to_string());
        let links = vec![link("资源", Provider::Xunlei, "https://pan.xunlei.com/s/x")];
        let result = build_xianyu_export(&links, &options).unwrap();
        assert_eq!(result.files[0].file_name, "Ydisks-虚拟商品-批量铺货.csv");
        assert!(result.files[0].content.contains(
            "\"acc-1\",\"资源\",\"\",\"\",\"99\",\"none\",\"2/0.jpg;2/1.jpg\",\"否\",\"\",\"https://pan.xunlei.com/s/x\",\"\""
        ));
        assert_eq!(result.warnings.len(), 3);
        assert!(result.warnings[0].contains("价格") && result.warnings[1].contains("图片") && result.warnings[2].contains("发货模板"));
    }

    #[test]
    fn files_are_split_by_target_limit() {
        let links: Vec<ExportLink> = (0..120)
            .map(|index| link(&format!("资源{index}"), Provider::Quark, &format!("https://pan.quark.cn/s/{index}")))
            .collect();
        let mut options = opts(XianyuTarget::Listing);
        options.file_stem = Some("a/b:c".to_string());
        let result = build_xianyu_export(&links, &options).unwrap();
        let names: Vec<_> = result.files.iter().map(|file| file.file_name.as_str()).collect();
        assert_eq!(names, ["a-b-c-批量铺货-1.csv", "a-b-c-批量铺货-2.csv", "a-b-c-批量铺货-3.csv"]);
        assert_eq!(result.files.iter().map(|file| file.rows).collect::<Vec<_>>(), [50, 50, 20]);
        assert_eq!(result.exported, 120);
        let templates = build_xianyu_export(&links, &opts(XianyuTarget::ProductTemplate)).unwrap();
        assert_eq!(templates.files.len(), 1);
        let many: Vec<ExportLink> = links.iter().cycle().take(201).cloned().collect();
        assert_eq!(build_xianyu_export(&many, &opts(XianyuTarget::CardBatch)).unwrap().files.len(), 2);
    }

    #[test]
    fn untitled_and_linkless_entries_are_skipped() {
        let links = vec![
            link("A", Provider::Quark, "https://orig/a"),
            link("B", Provider::Quark, " "),
            link("  ", Provider::Quark, "https://orig/c"),
        ];
        let result = build_xianyu_export(&links, &opts(XianyuTarget::ProductTemplate)).unwrap();
        assert!(result.files[0].content.contains("\"https://orig/a\""));
        assert_eq!(
            result.skipped,
            vec![
                SkippedLink { title: "B".into(), reason: "没有可用的链接".into() },
                SkippedLink { title: String::new(), reason: "标题为空".into() },
            ]
        );
    }

    #[test]
    fn missing_target_is_an_error_and_empty_input_yields_no_files() {
        let error = build_xianyu_export(&[], &XianyuExportOptions::default()).unwrap_err();
        assert_eq!(error, "请选择导出目标");
        let result = build_xianyu_export(&[], &opts(XianyuTarget::CardBatch)).unwrap();
        assert_eq!((result.files.len(), result.exported), (0, 0));
    }

    #[test]
    fn extract_code_prefers_passcode_then_query() {
        let mut entry = link("t", Provider::Baidu, "https://pan.baidu.com/s/1?pwd=abcd");
        assert_eq!(extract_code(&entry), "abcd");
        entry.share_url = "https://x/s/1?password=zz99".to_string();
        assert_eq!(extract_code(&entry), "zz99");
        entry.share_url = "https://x/s/1?pwd=".to_string();
        assert_eq!(extract_code(&entry), "");
        entry.share_url = "不是链接".to_string();
        assert_eq!(extract_code(&entry), "");
        entry.passcode = Some("  ".to_string());
        assert_eq!(extract_code(&entry), "");
        entry.passcode = Some("q1w2".to_string());
        assert_eq!(extract_code(&entry), "q1w2");
    }

    #[test]
    fn template_id_normalisation() {
        assert_eq!(normalize_template_id("12"), "T12");
        assert_eq!(normalize_template_id("t12"), "T12");
        assert_eq!(normalize_template_id("T12"), "T12");
        assert_eq!(normalize_template_id("Tabc"), "Tabc");
        assert_eq!(normalize_template_id("T"), "T");
        assert_eq!(normalize_template_id("x1"), "x1");
        assert_eq!(normalize_template_id("  "), "");
    }

    #[test]
    fn long_titles_are_truncated_by_characters() {
        let title = "长".repeat(300);
        let links = vec![link(&title, Provider::Quark, "https://a")];
        let result = build_xianyu_export(&links, &opts(XianyuTarget::ProductTemplate)).unwrap();
        let line = result.files[0].content.lines().nth(1).unwrap().to_string();
        let first = format!("\"{}\"", "长".repeat(100));
        let second = format!("\"{}\"", "长".repeat(255));
        assert!(line.starts_with(&format!("{first},{second},")));
        assert_eq!(safe_stem(Some("  ")), "Ydisks-虚拟商品");
        assert_eq!(safe_stem(None), "Ydisks-虚拟商品");
    }

    #[test]
    fn image_numbers_parse_lists_and_ranges_and_blank_means_unchosen() {
        // 张数由用户自己选，留空不替用户决定
        assert_eq!(parse_numbers("").unwrap(), Vec::<u32>::new());
        assert_eq!(parse_numbers("  ").unwrap(), Vec::<u32>::new());
        assert_eq!(parse_numbers("0").unwrap(), vec![0]);
        assert_eq!(parse_numbers("0,2、1，2 3").unwrap(), vec![0, 2, 1, 3]);
        assert_eq!(parse_numbers("0-2;5").unwrap(), vec![0, 1, 2, 5]);
        for bad in ["a", "1-", "-1", "3-1", "1-2-3", "0-99", "x-2", "1234567890"] {
            assert!(parse_numbers(bad).unwrap_err().contains("写法不对"), "{bad}");
        }
        let many = (0..=MAX_PICKS).map(|n| n.to_string()).collect::<Vec<_>>().join(",");
        assert!(parse_numbers(&many).unwrap_err().contains("最多"));
        assert_eq!((number_of(""), number_of("007"), number_of("1a")), (None, Some(7), None));
    }

    #[test]
    fn image_column_is_prefilled_per_row_and_the_public_url_wins() {
        let links: Vec<ExportLink> = (0..3).map(|n| link(&format!("t{n}"), Provider::Quark, "https://a")).collect();
        let mut options = opts(XianyuTarget::ProductTemplate);
        options.price = Some("1".into());
        // 张数和图片网址都没填：不替用户决定，直接提示
        options.image_numbers = None;
        assert!(build_xianyu_export(&links, &options).unwrap_err().contains("请设置每个商品几张图"));
        options.image_numbers = Some("0,1".into());
        let result = build_xianyu_export(&links, &options).unwrap();
        let rows: Vec<&str> = result.files[0].content.lines().skip(1).collect();
        // 文件夹号 = 商品在 CSV 里的行号（表头是第 1 行）：一眼看出哪个文件夹属于哪个商品
        assert!(rows[0].contains("\"2/0.jpg;2/1.jpg\"") && rows[1].contains("\"3/0.jpg;3/1.jpg\"") && rows[2].contains("\"4/0.jpg;4/1.jpg\""));
        assert!(result.warnings.iter().any(|w| w.starts_with("图片列已按每个商品 2 张图预填路径")), "{:?}", result.warnings);
        options.image_numbers = Some("0-2".into());
        let three = build_xianyu_export(&links, &options).unwrap();
        assert!(three.files[0].content.contains("\"2/0.jpg;2/1.jpg;2/2.jpg\"") && three.warnings.iter().any(|w| w.contains("每个商品 3 张图") && w.contains("2/0.jpg;2/1.jpg;2/2.jpg")));
        // 填了公共图片网址：都用它，不再预填，也不提示
        options.image_url = Some("https://img/1.jpg".into());
        let shared = build_xianyu_export(&links, &options).unwrap();
        assert_eq!(shared.files[0].content.matches("\"https://img/1.jpg\"").count(), 3);
        assert!(!shared.files[0].content.contains("/0.jpg") && shared.warnings.iter().all(|w| !w.contains("预填")));
        // 每个文件各自从第 2 行开始
        let many: Vec<ExportLink> = (0..301).map(|n| link(&format!("m{n}"), Provider::Quark, "https://a")).collect();
        let mut with_numbers = opts(XianyuTarget::ProductTemplate);
        with_numbers.image_numbers = Some("0,1".into());
        let split = build_xianyu_export(&many, &with_numbers).unwrap();
        assert_eq!(split.files.iter().map(|f| f.rows).collect::<Vec<_>>(), vec![120, 120, 61]);
        assert!(split.warnings.iter().any(|w| w.contains("不能混用")));
        assert!(split.files[1].content.contains("\"2/0.jpg;2/1.jpg\""));
        // 网址漏了 http://：直接提示，而不是导出一份导入时才失败的表
        let mut bad_url = opts(XianyuTarget::ProductTemplate);
        bad_url.image_url = Some("www.example.com/a.jpg".into());
        assert!(build_xianyu_export(&links, &bad_url).unwrap_err().contains("http"));
        bad_url.image_url = Some("HTTP://img/1.jpg".into());
        assert!(build_xianyu_export(&links, &bad_url).is_ok());
        // 编号写错：整个导出失败；卡密组没有图片列，不受影响
        options.image_numbers = Some("甲".into());
        assert!(build_xianyu_export(&links, &options).unwrap_err().contains("写法不对"));
        let mut card = opts(XianyuTarget::CardBatch);
        card.image_numbers = Some("甲".into());
        assert!(build_xianyu_export(&links, &card).is_ok());
    }
}
