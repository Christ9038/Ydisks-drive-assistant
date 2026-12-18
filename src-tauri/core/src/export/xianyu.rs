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

/// 一个商品最多几张图片（闲鱼助手每行最多 9 张）。
pub const MAX_PRODUCT_IMAGES: usize = 9;

/// 图片列里的路径：`<行号>/<序号>.<扩展名>`，如 `2/0.jpg`。行号是商品在所在 CSV 里的行号（表头是第 1 行，
/// 第一个商品是第 2 行），每个 CSV 各自从 2 开始；序号从 0 起。打包图片时按同样的路径放进 ZIP。
pub fn image_path(row_in_file: usize, index: usize, extension: &str) -> String {
    format!("{}/{index}.{extension}", row_in_file + 2)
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
    /// 邮费模式，默认 `none`（无需邮寄）。
    #[serde(default)]
    pub postage_mode: Option<String>,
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

/// 一个资源付款后发给买家的内容：按文案（留空用默认文案）填入标题、链接和提取码。
pub fn delivery_content(template: Option<&str>, title: &str, link: &ExportLink) -> String {
    let template = template.filter(|text| !text.trim().is_empty()).unwrap_or(DEFAULT_CONTENT_TEMPLATE);
    render_content(template, title.trim(), link.share_url.trim(), &extract_code(link), provider_label(link.provider))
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

/// 商品的标题与介绍是用户要原样发布的文字。以公式字符开头时加的是空格而不是 `'`：
/// 闲鱼助手读单元格时会去掉首尾空格，发布内容不会多出字符。表格软件一般也当作文本，
/// 但开启了“修剪空格”的导入方式不受这层保护（已接受：此表是给闲鱼助手导入用的）。
fn published_text(value: String) -> String {
    if value.starts_with(['=', '+', '-', '@']) {
        format!(" {value}")
    } else {
        value
    }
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

/// 生成卡密组批量创建文件（每个资源一个文本型卡密组），超过行数上限时拆成多个。
///
/// 商品类目标（资源库模板、批量铺货）需要逐个编辑标题、价格、图片，走 [`build_product_csv`]。
/// 返回 `Err` 仅当选项本身无效；单条资源的问题记入 `skipped`。
pub fn build_xianyu_export(
    links: &[ExportLink],
    options: &XianyuExportOptions,
) -> Result<XianyuExportResult, String> {
    match options.target {
        None => return Err("请选择导出目标".to_string()),
        Some(XianyuTarget::CardBatch) => {}
        Some(_) => return Err("商品需要在商品编辑器里填写价格和图片后导出".to_string()),
    }
    let stem = safe_stem(options.file_stem.as_deref());
    let template = options
        .content_template
        .as_deref()
        .filter(|text| !text.trim().is_empty())
        .unwrap_or(DEFAULT_CONTENT_TEMPLATE);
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
        let content = render_content(template, title, &url, &code, provider_label(link.provider));
        rows.push(vec![
            truncate_chars(title, TEMPLATE_NAME_MAX_CHARS),
            "text".to_string(),
            content,
            String::new(),
            "是".to_string(),
            "0".to_string(),
        ]);
    }
    if without_code > 0 && template.contains("{code}") {
        warnings.push(format!("{without_code} 条没有提取码：文案里含提取码的那一行已去掉。"));
    }

    let header = ["名称", "类型", "内容", "描述", "启用", "延迟秒"];
    let exported = rows.len();
    let chunks: Vec<&[Vec<String>]> = rows.chunks(CARD_BATCH_MAX_ROWS).collect();
    let multiple = chunks.len() > 1;
    let files = chunks
        .iter()
        .enumerate()
        .map(|(number, chunk)| {
            let base = if multiple { format!("{stem}-卡密组-{}", number + 1) } else { format!("{stem}-卡密组") };
            ExportFile { file_name: format!("{base}.csv"), content: csv_text(&header, chunk), rows: chunk.len() }
        })
        .collect();

    Ok(XianyuExportResult { files, exported, skipped, warnings })
}

/// 用户在商品编辑器里填好的一个商品。
#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct EditedProduct {
    /// 对应的网盘资源（链接与提取码随商品写进表格）。
    pub link: ExportLink,
    /// 商品标题。
    pub title: String,
    /// 商品介绍。
    #[serde(default)]
    pub description: String,
    /// 价格（元），最多两位小数。
    pub price: String,
    /// 库存，默认 99。
    #[serde(default)]
    pub stock: Option<u32>,
}

/// 价格：正数，最多两位小数（闲鱼助手按分存储）。
fn valid_price(text: &str) -> bool {
    let (whole, cents) = text.split_once('.').unwrap_or((text, "0"));
    let digits = |part: &str| !part.is_empty() && part.bytes().all(|b| b.is_ascii_digit());
    digits(whole) && whole.len() <= 9 && digits(cents) && cents.len() <= 2 && text.bytes().any(|b| matches!(b, b'1'..=b'9'))
}

/// 检查一个商品能不能导出；`position` 是它在本次导出里的序号（从 1 起），写进错误提示。
pub fn check_product(position: usize, product: &EditedProduct, images: usize) -> Result<(), String> {
    let title = product.title.trim();
    let fail = |reason: &str| Err(format!("第 {position} 个商品“{title}”{reason}"));
    if title.is_empty() {
        return fail("标题为空");
    }
    if product.link.share_url.trim().is_empty() {
        return fail("没有可用的链接");
    }
    if !valid_price(product.price.trim()) {
        return fail("价格要填大于 0 的数字，最多两位小数");
    }
    if product.stock == Some(0) {
        return fail("库存要大于 0");
    }
    if images == 0 {
        return fail("还没有添加图片");
    }
    if images > MAX_PRODUCT_IMAGES {
        return fail("最多 9 张图片");
    }
    Ok(())
}

/// 商品导出要提醒用户的事，按整批商品统计（分成多个表格时也只说一次）。
pub fn product_warnings<'a>(products: impl Iterator<Item = &'a EditedProduct>, options: &XianyuExportOptions) -> Vec<String> {
    if normalize_template_id(trimmed(&options.delivery_template_id)).is_empty() {
        return vec!["未填写发货模板 ID：已关闭「付款发货」，导入后需在对方系统里设置发货。".to_string()];
    }
    match products.filter(|product| extract_code(&product.link).is_empty()).count() {
        0 => Vec::new(),
        count => vec![format!("{count} 条没有提取码：若发货模板引用了 {{{{custom.code}}}}，这些行导入时会提示缺少变量。")],
    }
}

/// 一个商品类 CSV 最多几行；卡密组没有商品表，返回错误。
pub fn product_row_limit(options: &XianyuExportOptions) -> Result<usize, String> {
    match options.target {
        Some(XianyuTarget::ProductTemplate) => Ok(PRODUCT_TEMPLATE_MAX_ROWS),
        Some(XianyuTarget::Listing) => Ok(LISTING_MAX_ROWS),
        Some(XianyuTarget::CardBatch) => Err("卡密组没有商品表".to_string()),
        None => Err("请选择导出目标".to_string()),
    }
}

/// 把编辑好的商品写成一个 CSV。`products` 是（商品, 各张图片的扩展名），图片列按 [`image_path`] 填写。
/// 行数超过目标上限时报错：分包由调用方按图片大小一起决定。文件名固定为 `<前缀>-<目标>.csv`。
pub fn build_product_csv(
    products: &[(EditedProduct, Vec<String>)],
    options: &XianyuExportOptions,
) -> Result<XianyuExportResult, String> {
    let limit = product_row_limit(options)?;
    if products.is_empty() {
        return Err("没有要导出的商品".to_string());
    }
    if products.len() > limit {
        return Err(format!("一个表格最多 {limit} 个商品"));
    }
    let listing = options.target == Some(XianyuTarget::Listing);
    let postage = Some(trimmed(&options.postage_mode)).filter(|mode| !mode.is_empty()).unwrap_or("none");
    let template_id = normalize_template_id(trimmed(&options.delivery_template_id));
    let account_id = trimmed(&options.account_id);
    let enabled = if template_id.is_empty() { "否" } else { "是" };
    let mut rows = Vec::with_capacity(products.len());
    for (row, (product, extensions)) in products.iter().enumerate() {
        check_product(row + 1, product, extensions.len())?;
        let title = product.title.trim();
        let code = extract_code(&product.link);
        let images = extensions.iter().enumerate().map(|(i, ext)| image_path(row, i, ext)).collect::<Vec<_>>().join(";");
        let first = if listing { account_id.to_string() } else { published_text(truncate_chars(title, TEMPLATE_NAME_MAX_CHARS)) };
        rows.push(vec![
            first,
            published_text(truncate_chars(title, TITLE_MAX_CHARS)),
            published_text(product.description.replace("\r\n", "\n").trim().to_string()),
            product.price.trim().to_string(),
            product.stock.unwrap_or(99).to_string(),
            postage.to_string(),
            images,
            enabled.to_string(),
            template_id.clone(),
            product.link.share_url.trim().to_string(),
            code,
        ]);
    }
    let warnings = product_warnings(products.iter().map(|(product, _)| product), options);
    let (first, label) = if listing { ("账号ID", "批量铺货") } else { ("模板名称", "商品模板") };
    let header = [first, "标题", "描述", "价格", "库存", "邮费模式", "图片", "付款发货启用", "付款发货内容", "变量.link", "变量.code"];
    let file = ExportFile {
        file_name: format!("{}-{label}.csv", safe_stem(options.file_stem.as_deref())),
        content: csv_text(&header, &rows),
        rows: rows.len(),
    };
    Ok(XianyuExportResult { exported: rows.len(), files: vec![file], skipped: Vec::new(), warnings })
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
        XianyuExportOptions { target: Some(target), ..Default::default() }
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

    fn product(title: &str, url: &str) -> (EditedProduct, Vec<String>) {
        let edited = EditedProduct {
            link: link(title, Provider::Quark, url),
            title: title.to_string(),
            description: String::new(),
            price: "9.90".to_string(),
            stock: None,
        };
        (edited, vec!["jpg".to_string(), "png".to_string()])
    }

    #[test]
    fn product_template_columns_and_warnings() {
        let mut options = opts(XianyuTarget::ProductTemplate);
        options.delivery_template_id = Some(" 7 ".to_string());
        options.postage_mode = Some("free".to_string());
        let mut first = product("夸克\"精选\"", "https://pan.quark.cn/s/q1");
        first.0.link.passcode = Some(" ab12 ".to_string());
        first.0.description = "第一行\r\n第二行\n".to_string();
        first.0.stock = Some(5);
        let mut second = product("=SUM(1)", "https://pan.quark.cn/s/q2");
        second.0.description = "- 自动发货".to_string();
        let products = vec![first, second];
        let result = build_product_csv(&products, &options).unwrap();
        let expected = "\u{feff}模板名称,标题,描述,价格,库存,邮费模式,图片,付款发货启用,付款发货内容,变量.link,变量.code\r\n\
            \"夸克\"\"精选\"\"\",\"夸克\"\"精选\"\"\",\"第一行\n第二行\",\"9.90\",\"5\",\"free\",\"2/0.jpg;2/1.png\",\"是\",\"T7\",\"https://pan.quark.cn/s/q1\",\"ab12\"\r\n\
            \" =SUM(1)\",\" =SUM(1)\",\" - 自动发货\",\"9.90\",\"99\",\"free\",\"3/0.jpg;3/1.png\",\"是\",\"T7\",\"https://pan.quark.cn/s/q2\",\"\"\r\n";
        assert_eq!(result.files[0].content, expected);
        assert_eq!(result.files[0].file_name, "Ydisks-虚拟商品-商品模板.csv");
        assert_eq!((result.exported, result.files[0].rows), (2, 2));
        assert_eq!(
            result.warnings,
            vec!["1 条没有提取码：若发货模板引用了 {{custom.code}}，这些行导入时会提示缺少变量。".to_string()]
        );
    }

    #[test]
    fn listing_uses_the_account_column_and_warns_without_a_delivery_template() {
        let mut options = opts(XianyuTarget::Listing);
        options.account_id = Some("acc-1".to_string());
        let result = build_product_csv(&[product("资源", "https://pan.xunlei.com/s/x")], &options).unwrap();
        assert_eq!(result.files[0].file_name, "Ydisks-虚拟商品-批量铺货.csv");
        assert!(result.files[0].content.contains(
            "\"acc-1\",\"资源\",\"\",\"9.90\",\"99\",\"none\",\"2/0.jpg;2/1.png\",\"否\",\"\",\"https://pan.xunlei.com/s/x\",\"\""
        ));
        assert!(result.warnings.len() == 1 && result.warnings[0].contains("发货模板"));
    }

    #[test]
    fn incomplete_products_are_rejected_with_their_position() {
        let options = opts(XianyuTarget::ProductTemplate);
        let good = product("好", "https://x/1");
        type Change = fn(&mut (EditedProduct, Vec<String>));
        let cases: [(Change, &str); 9] = [
            (|p| p.0.title = " ".into(), "标题为空"),
            (|p| p.0.link.share_url = " ".into(), "没有可用的链接"),
            (|p| p.0.price = String::new(), "价格"),
            (|p| p.0.price = "0.00".into(), "价格"),
            (|p| p.0.price = "1.234".into(), "价格"),
            (|p| p.0.price = "¥1".into(), "价格"),
            (|p| p.0.price = "1234567890".into(), "价格"),
            (|p| p.1.clear(), "还没有添加图片"),
            (|p| p.1 = vec!["jpg".into(); 10], "最多 9 张"),
        ];
        for (change, expected) in cases {
            let mut bad = good.clone();
            change(&mut bad);
            let error = build_product_csv(&[good.clone(), bad], &options).unwrap_err();
            assert!(error.contains("第 2 个商品") && error.contains(expected), "{error}");
        }
        let link = product("甲", "https://pan.quark.cn/s/q1?pwd=ab12").0.link;
        assert_eq!(delivery_content(None, " 甲 ", &link), "甲\n链接：https://pan.quark.cn/s/q1?pwd=ab12\n提取码：ab12");
        assert_eq!(delivery_content(Some("{provider} {url}"), "甲", &link), format!("夸克网盘 {}", link.share_url));
        // 标题、介绍以外的单元格仍用 `'` 防公式
        let mut none_left = product("甲", "https://pan.quark.cn/s/q1").0;
        none_left.stock = Some(0);
        assert!(check_product(3, &none_left, 1).unwrap_err().contains("库存"));
        assert_eq!(csv_cell("=1+1"), "\"'=1+1\"");
        assert!(valid_price("1") && valid_price("0.01") && !valid_price("1.") && !valid_price(".5"));
    }

    #[test]
    fn product_tables_respect_the_target_row_limit() {
        let many: Vec<_> = (0..51).map(|n| product(&format!("m{n}"), "https://a")).collect();
        let listing = opts(XianyuTarget::Listing);
        assert!(build_product_csv(&many, &listing).unwrap_err().contains("最多 50"));
        assert!(build_product_csv(&many[..50], &listing).unwrap().files[0].content.contains("\"51/0.jpg;51/1.png\""));
        assert!(build_product_csv(&many, &opts(XianyuTarget::ProductTemplate)).is_ok());
        assert_eq!(build_product_csv(&[], &listing).unwrap_err(), "没有要导出的商品");
        assert_eq!(build_product_csv(&many, &opts(XianyuTarget::CardBatch)).unwrap_err(), "卡密组没有商品表");
        assert_eq!(build_product_csv(&many, &XianyuExportOptions::default()).unwrap_err(), "请选择导出目标");
    }

    #[test]
    fn card_batches_split_and_skip_unusable_entries() {
        let links: Vec<ExportLink> = (0..201).map(|n| link(&format!("资源{n}"), Provider::Quark, "https://a")).collect();
        let mut options = opts(XianyuTarget::CardBatch);
        options.file_stem = Some("a/b:c".to_string());
        let result = build_xianyu_export(&links, &options).unwrap();
        let names: Vec<_> = result.files.iter().map(|file| file.file_name.as_str()).collect();
        assert_eq!(names, ["a-b-c-卡密组-1.csv", "a-b-c-卡密组-2.csv"]);
        let links = vec![
            link("A", Provider::Quark, "https://orig/a"),
            link("B", Provider::Quark, " "),
            link("  ", Provider::Quark, "https://orig/c"),
        ];
        let result = build_xianyu_export(&links, &opts(XianyuTarget::CardBatch)).unwrap();
        assert_eq!(result.exported, 1);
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
        for target in [XianyuTarget::ProductTemplate, XianyuTarget::Listing] {
            assert!(build_xianyu_export(&[], &opts(target)).unwrap_err().contains("商品编辑器"));
        }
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
        let result = build_product_csv(&[product(&title, "https://a")], &opts(XianyuTarget::ProductTemplate)).unwrap();
        let line = result.files[0].content.lines().nth(1).unwrap().to_string();
        let first = format!("\"{}\"", "长".repeat(100));
        let second = format!("\"{}\"", "长".repeat(255));
        assert!(line.starts_with(&format!("{first},{second},")));
        assert_eq!(safe_stem(Some("  ")), "Ydisks-虚拟商品");
        assert_eq!(safe_stem(None), "Ydisks-虚拟商品");
    }
}
