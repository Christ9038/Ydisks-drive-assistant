//! 导出为「Ydisks 闲鱼助手」可直接导入的 CSV 文件。
//!
//! 全部是纯函数：不访问网络与数据库，Lite 与 Pro 的界面共用。格式依据闲鱼助手的三个导入入口：
//! 卡密组批量创建、资源库商品模板导入、批量铺货。写法与闲鱼助手自带的模板一致：
//! UTF-8 + BOM、数据单元格加双引号（表头不加）、`""` 转义、`\r\n` 换行。

use serde::{Deserialize, Serialize};
use url::Url;

use crate::types::Provider;

use super::images::{
    find_image, summary, ArchiveEntry, ArchivePlan, ImageFile, MAX_ARCHIVE_BYTES, MAX_ARCHIVE_ENTRIES,
};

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

/// 渠道短链。
#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ExportShortLink {
    /// 渠道名称。
    pub channel_name: String,
    /// 短链地址。
    pub short_url: String,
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
    /// 各渠道短链。
    #[serde(default)]
    pub short_links: Vec<ExportShortLink>,
}

/// 导出选项。
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct XianyuExportOptions {
    /// 导出目标。
    pub target: Option<XianyuTarget>,
    /// 链接来源：`original`、`prefer_short`（默认）、`short:<渠道名>`。
    #[serde(default)]
    pub link_source: Option<String>,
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
    /// 商品图片地址；闲鱼助手要求必填。
    #[serde(default)]
    pub image_url: Option<String>,
    /// 闲鱼助手里的发货模板 ID，写成 `T<id>`。
    #[serde(default)]
    pub delivery_template_id: Option<String>,
    /// 闲鱼账号 ID（仅批量铺货使用，可留空由导入时选择）。
    #[serde(default)]
    pub account_id: Option<String>,
    /// 文件名前缀，默认 `Ydisks-闲鱼助手`。
    #[serde(default)]
    pub file_stem: Option<String>,
}

/// 一个导出文件。
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ExportFile {
    /// 建议的文件名。
    pub file_name: String,
    /// 文件内容（已含 BOM）。
    pub content: String,
    /// 本文件的数据行数。
    pub rows: usize,
    /// 配套的图片压缩包（只有按文件名匹配了图片时才有）；内容在保存时才读取。
    pub archive: Option<ArchivePlan>,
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

/// 链接来源。
enum LinkSource {
    Original,
    PreferShort,
    Channel(String),
}

fn parse_link_source(raw: Option<&str>) -> Result<LinkSource, String> {
    match raw.map(str::trim).filter(|value| !value.is_empty()) {
        None | Some("prefer_short") => Ok(LinkSource::PreferShort),
        Some("original") => Ok(LinkSource::Original),
        Some(other) => match other.strip_prefix("short:") {
            Some(name) if !name.trim().is_empty() => Ok(LinkSource::Channel(name.trim().to_string())),
            _ => Err(format!("链接来源无效：{other}")),
        },
    }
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

/// 按链接来源选出要交付给买家的地址；选不出时返回原因。
fn pick_url(link: &ExportLink, source: &LinkSource) -> Result<String, String> {
    let original = link.share_url.trim();
    let first_short = || {
        link.short_links
            .iter()
            .map(|short| short.short_url.trim())
            .find(|url| !url.is_empty())
    };
    let picked = match source {
        LinkSource::Original => (!original.is_empty()).then_some(original),
        LinkSource::PreferShort => first_short().or((!original.is_empty()).then_some(original)),
        LinkSource::Channel(name) => {
            let found = link
                .short_links
                .iter()
                .find(|short| short.channel_name.trim() == name && !short.short_url.trim().is_empty());
            match found {
                Some(short) => Some(short.short_url.trim()),
                None => return Err(format!("没有渠道「{name}」的短链")),
            }
        }
    };
    picked.map(str::to_string).ok_or_else(|| "没有可用的链接".to_string())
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
        .unwrap_or("Ydisks-闲鱼助手")
        .chars()
        .map(|ch| if matches!(ch, '/' | '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|') || ch.is_control() { '-' } else { ch })
        .collect();
    cleaned
}

fn trimmed(option: &Option<String>) -> &str {
    option.as_deref().map(str::trim).unwrap_or("")
}

/// 生成闲鱼助手可导入的文件（图片只能填一个公共地址）。
///
/// 返回 `Err` 仅当选项本身无效（未选目标、链接来源写错）；单条资源的问题记入 `skipped`。
pub fn build_xianyu_export(
    links: &[ExportLink],
    options: &XianyuExportOptions,
) -> Result<XianyuExportResult, String> {
    build_xianyu_export_with_images(links, options, None)
}

/// 同 [`build_xianyu_export`]；`images` 为本机图片文件夹里的图片时，按标题找同名图片，每个 CSV 配一个图片 ZIP，
/// 找不到同名图片的行回落到公共图片地址。
pub fn build_xianyu_export_with_images(
    links: &[ExportLink],
    options: &XianyuExportOptions,
    images: Option<&[ImageFile]>,
) -> Result<XianyuExportResult, String> {
    let target = options.target.ok_or_else(|| "请选择导出目标".to_string())?;
    let source = parse_link_source(options.link_source.as_deref())?;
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

    let mut skipped = Vec::new();
    let mut warnings = Vec::new();
    let mut rows: Vec<Vec<String>> = Vec::new();
    // 与 rows 一一对应：该行匹配到的图片（在 `images` 里的下标）。
    let mut row_images: Vec<Option<usize>> = Vec::new();
    let mut unmatched: Vec<String> = Vec::new();
    let mut without_code = 0usize;

    for link in links {
        let url = match pick_url(link, &source) {
            Ok(url) => url,
            Err(reason) => {
                skipped.push(SkippedLink { title: link.title.clone(), reason });
                continue;
            }
        };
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
        let matched = match (target, images) {
            (XianyuTarget::CardBatch, _) | (_, None) => None,
            (_, Some(list)) => {
                let found = find_image(list, title).and_then(|hit| list.iter().position(|item| item.file_name == hit.file_name));
                if found.is_none() && image.is_empty() {
                    unmatched.push(title.to_string());
                }
                found
            }
        };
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
        row_images.push(matched);
    }

    if target != XianyuTarget::CardBatch {
        if price.is_empty() {
            warnings.push("未填写价格：价格列为空，导入前请补上。".to_string());
        }
        match images {
            None if image.is_empty() => {
                warnings.push("未填写商品图片：闲鱼助手要求每行至少一张图片，导入前请补上。".to_string());
            }
            Some(_) if !unmatched.is_empty() => {
                warnings.push(format!(
                    "{} 条没有找到与标题同名的图片，且未填写公共图片地址，图片列为空：{}",
                    unmatched.len(),
                    summary(&unmatched)
                ));
            }
            _ => {}
        }
        if template_id.is_empty() {
            warnings.push("未填写发货模板 ID：已关闭「付款发货」，导入后需在闲鱼助手里设置发货。".to_string());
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
    let image_column = 6;
    let list = images.unwrap_or(&[]);
    // 分片：每片不超过行数上限；带图片时还不超过 ZIP 的张数与大小上限（同一张图片只放一次）。
    let mut chunks: Vec<Vec<usize>> = Vec::new();
    let mut current: Vec<usize> = Vec::new();
    let mut used: Vec<usize> = Vec::new();
    let mut bytes = 0u64;
    for (index, matched) in row_images.iter().enumerate() {
        let extra = matched.filter(|image| !used.contains(image));
        let extra_bytes = extra.map_or(0, |image| list[image].size);
        let full = current.len() >= limit
            || (extra.is_some() && !current.is_empty() && (used.len() >= MAX_ARCHIVE_ENTRIES || bytes + extra_bytes > MAX_ARCHIVE_BYTES));
        if full {
            chunks.push(std::mem::take(&mut current));
            used.clear();
            bytes = 0;
        }
        if let Some(image) = matched {
            if !used.contains(image) {
                used.push(*image);
                bytes += list[*image].size;
            }
        }
        current.push(index);
    }
    if !current.is_empty() {
        chunks.push(current);
    }

    let multiple = chunks.len() > 1;
    let mut files = Vec::with_capacity(chunks.len());
    for (number, chunk) in chunks.iter().enumerate() {
        let base = if multiple { format!("{stem}-{label}-{}", number + 1) } else { format!("{stem}-{label}") };
        let mut chunk_rows: Vec<Vec<String>> = chunk.iter().map(|&index| rows[index].clone()).collect();
        let mut entries: Vec<ArchiveEntry> = Vec::new();
        let mut order: Vec<usize> = Vec::new();
        let mut archive_bytes = 0u64;
        for (row, &index) in chunk_rows.iter_mut().zip(chunk) {
            let Some(image) = row_images[index] else { continue };
            let position = match order.iter().position(|item| *item == image) {
                Some(position) => position,
                None => {
                    order.push(image);
                    archive_bytes += list[image].size;
                    entries.push(ArchiveEntry {
                        zip_path: format!("images/{:03}.{}", order.len(), list[image].ext),
                        file_name: list[image].file_name.clone(),
                    });
                    order.len() - 1
                }
            };
            row[image_column] = entries[position].zip_path.clone();
        }
        let archive = (!entries.is_empty()).then(|| ArchivePlan { file_name: format!("{base}-图片.zip"), entries, bytes: archive_bytes });
        files.push(ExportFile { file_name: format!("{base}.csv"), content: csv_text(header, &chunk_rows), rows: chunk.len(), archive });
    }

    Ok(XianyuExportResult { files, exported, skipped, warnings })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn link(title: &str, provider: Provider, url: &str, shorts: &[(&str, &str)]) -> ExportLink {
        ExportLink {
            title: title.to_string(),
            provider,
            share_url: url.to_string(),
            passcode: None,
            short_links: shorts
                .iter()
                .map(|(name, short)| ExportShortLink {
                    channel_name: (*name).to_string(),
                    short_url: (*short).to_string(),
                })
                .collect(),
        }
    }

    fn opts(target: XianyuTarget) -> XianyuExportOptions {
        XianyuExportOptions { target: Some(target), ..Default::default() }
    }

    #[test]
    fn card_batch_renders_text_cards_byte_for_byte() {
        let links = vec![
            link("资源A", Provider::Baidu, "https://pan.baidu.com/s/1abc?pwd=k9x2", &[]),
            link("资源B", Provider::Quark, "https://pan.quark.cn/s/xyz", &[("闲鱼", "https://t.ydisks.com/aa")]),
        ];
        let result = build_xianyu_export(&links, &opts(XianyuTarget::CardBatch)).unwrap();
        assert_eq!((result.exported, result.files.len(), result.skipped.len()), (2, 1, 0));
        let file = &result.files[0];
        assert_eq!((file.file_name.as_str(), file.rows), ("Ydisks-闲鱼助手-卡密组.csv", 2));
        let expected = "\u{feff}名称,类型,内容,描述,启用,延迟秒\r\n\
            \"资源A\",\"text\",\"资源A\n链接：https://pan.baidu.com/s/1abc?pwd=k9x2\n提取码：k9x2\",\"\",\"是\",\"0\"\r\n\
            \"资源B\",\"text\",\"资源B\n链接：https://t.ydisks.com/aa\",\"\",\"是\",\"0\"\r\n";
        assert_eq!(file.content, expected);
        // 资源B 没有提取码：含 {code} 的行被去掉，并给出提示
        assert_eq!(result.warnings, vec!["1 条没有提取码：文案里含提取码的那一行已去掉。".to_string()]);
    }

    #[test]
    fn card_batch_custom_template_and_provider_labels() {
        let mut options = opts(XianyuTarget::CardBatch);
        options.content_template = Some("{provider} {title} {url} {code} {x} {".to_string());
        let links = vec![
            link("甲", Provider::Quark, "https://a", &[]),
            link("乙", Provider::Baidu, "https://b", &[]),
            link("丙", Provider::Xunlei, "https://c", &[]),
            link("丁", Provider::Unknown, "https://d", &[]),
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
        let mut with_code = link("夸克\"精选\"", Provider::Quark, "https://pan.quark.cn/s/q1", &[]);
        with_code.passcode = Some(" ab12 ".to_string());
        let links = vec![with_code, link("=SUM(1)", Provider::Quark, "https://pan.quark.cn/s/q2", &[])];
        let result = build_xianyu_export(&links, &options).unwrap();
        let expected = "\u{feff}模板名称,标题,描述,价格,库存,邮费模式,图片,付款发货启用,付款发货内容,变量.link,变量.code\r\n\
            \"夸克\"\"精选\"\"\",\"夸克\"\"精选\"\"\",\"\",\"9.90\",\"5\",\"free\",\"https://img/1.jpg\",\"是\",\"T7\",\"https://pan.quark.cn/s/q1\",\"ab12\"\r\n\
            \"'=SUM(1)\",\"'=SUM(1)\",\"\",\"9.90\",\"5\",\"free\",\"https://img/1.jpg\",\"是\",\"T7\",\"https://pan.quark.cn/s/q2\",\"\"\r\n";
        assert_eq!(result.files[0].content, expected);
        assert_eq!(result.files[0].file_name, "Ydisks-闲鱼助手-商品模板.csv");
        assert_eq!(
            result.warnings,
            vec!["1 条没有提取码：若发货模板引用了 {{custom.code}}，这些行导入时会提示缺少变量。".to_string()]
        );
    }

    #[test]
    fn listing_uses_defaults_and_warns_about_missing_fields() {
        let mut options = opts(XianyuTarget::Listing);
        options.account_id = Some("acc-1".to_string());
        let links = vec![link("资源", Provider::Xunlei, "https://pan.xunlei.com/s/x", &[])];
        let result = build_xianyu_export(&links, &options).unwrap();
        assert_eq!(result.files[0].file_name, "Ydisks-闲鱼助手-批量铺货.csv");
        assert!(result.files[0].content.contains(
            "\"acc-1\",\"资源\",\"\",\"\",\"99\",\"none\",\"\",\"否\",\"\",\"https://pan.xunlei.com/s/x\",\"\""
        ));
        assert_eq!(result.warnings.len(), 3);
        assert!(result.warnings[0].contains("价格") && result.warnings[1].contains("图片") && result.warnings[2].contains("发货模板"));
    }

    #[test]
    fn files_are_split_by_target_limit() {
        let links: Vec<ExportLink> = (0..120)
            .map(|index| link(&format!("资源{index}"), Provider::Quark, &format!("https://pan.quark.cn/s/{index}"), &[]))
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
    fn link_sources_and_skipped_entries() {
        let both = link("A", Provider::Quark, "https://orig/a", &[("渠道1", "https://s/1"), ("渠道2", " ")]);
        let none = link("B", Provider::Quark, " ", &[]);
        let untitled = link("  ", Provider::Quark, "https://orig/c", &[]);
        let only_orig = link("D", Provider::Quark, "https://orig/d", &[("渠道1", "")]);
        let links = vec![both, none, untitled, only_orig];

        let mut options = opts(XianyuTarget::ProductTemplate);
        options.link_source = Some("original".to_string());
        let result = build_xianyu_export(&links, &options).unwrap();
        assert!(result.files[0].content.contains("\"https://orig/a\""));
        assert_eq!(
            result.skipped,
            vec![
                SkippedLink { title: "B".into(), reason: "没有可用的链接".into() },
                SkippedLink { title: String::new(), reason: "标题为空".into() },
            ]
        );

        options.link_source = Some("prefer_short".to_string());
        let result = build_xianyu_export(&links, &options).unwrap();
        assert!(result.files[0].content.contains("\"https://s/1\""));
        assert!(result.files[0].content.contains("\"https://orig/d\""));

        options.link_source = Some("short: 渠道1 ".to_string());
        let result = build_xianyu_export(&links, &options).unwrap();
        assert_eq!(result.exported, 1);
        assert!(result.skipped.iter().any(|s| s.title == "D" && s.reason == "没有渠道「渠道1」的短链"));
        assert!(result.skipped.iter().any(|s| s.title == "B" && s.reason == "没有渠道「渠道1」的短链"));
    }

    #[test]
    fn invalid_options_are_errors() {
        let error = build_xianyu_export(&[], &XianyuExportOptions::default()).unwrap_err();
        assert_eq!(error, "请选择导出目标");
        for bad in ["short:", "short:  ", "nope"] {
            let mut options = opts(XianyuTarget::CardBatch);
            options.link_source = Some(bad.to_string());
            assert!(build_xianyu_export(&[], &options).unwrap_err().starts_with("链接来源无效"));
        }
        // 空白链接来源按默认处理；没有数据时得到零个文件
        let mut options = opts(XianyuTarget::CardBatch);
        options.link_source = Some("  ".to_string());
        let result = build_xianyu_export(&[], &options).unwrap();
        assert_eq!((result.files.len(), result.exported), (0, 0));
    }

    #[test]
    fn extract_code_prefers_passcode_then_query() {
        let mut entry = link("t", Provider::Baidu, "https://pan.baidu.com/s/1?pwd=abcd", &[]);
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
        let links = vec![link(&title, Provider::Quark, "https://a", &[])];
        let result = build_xianyu_export(&links, &opts(XianyuTarget::ProductTemplate)).unwrap();
        let line = result.files[0].content.lines().nth(1).unwrap().to_string();
        let first = format!("\"{}\"", "长".repeat(100));
        let second = format!("\"{}\"", "长".repeat(255));
        assert!(line.starts_with(&format!("{first},{second},")));
        assert_eq!(safe_stem(Some("  ")), "Ydisks-闲鱼助手");
        assert_eq!(safe_stem(None), "Ydisks-闲鱼助手");
    }

    fn synthetic(name: &str, size: u64) -> ImageFile {
        let (stem, ext) = name.rsplit_once('.').unwrap();
        ImageFile { file_name: name.into(), stem: stem.into(), ext: ext.into(), size }
    }

    #[test]
    fn archives_are_split_by_entry_count_and_byte_budget() {
        // 超过 450 张：商品模板每片最多 300 行，同时每个 ZIP 最多 450 张
        let titles: Vec<String> = (0..460).map(|n| format!("t{n}")).collect();
        let images: Vec<ImageFile> = titles.iter().map(|t| synthetic(&format!("{t}.jpg"), 10)).collect();
        let links: Vec<ExportLink> = titles.iter().map(|t| link(t, Provider::Quark, "https://a", &[])).collect();
        let mut options = opts(XianyuTarget::ProductTemplate);
        options.price = Some("1".into());
        let result = build_xianyu_export_with_images(&links, &options, Some(&images)).unwrap();
        assert_eq!(result.files.iter().map(|f| f.rows).collect::<Vec<_>>(), vec![300, 160]);
        // 大图：每张 30 MiB，一个 ZIP 最多放两张
        let big: Vec<ImageFile> = (0..3).map(|n| synthetic(&format!("g{n}.png"), 30 << 20)).collect();
        let links: Vec<ExportLink> = (0..3).map(|n| link(&format!("g{n}"), Provider::Quark, "https://a", &[])).collect();
        let result = build_xianyu_export_with_images(&links, &options, Some(&big)).unwrap();
        assert_eq!(result.files.iter().map(|f| f.rows).collect::<Vec<_>>(), vec![2, 1]);
        assert_eq!(result.files[0].file_name, "Ydisks-闲鱼助手-商品模板-1.csv");
        assert_eq!(result.files[1].archive.as_ref().unwrap().file_name, "Ydisks-闲鱼助手-商品模板-2-图片.zip");
        // 第二片重新从 001 开始编号
        assert!(result.files[1].content.contains("images/001.png"));
        // 没有同名图片的行不占 ZIP 名额
        let none = build_xianyu_export_with_images(&links, &options, Some(&[])).unwrap();
        assert!(none.files[0].archive.is_none());
        // 单行就超过预算时不会产生空片
        let huge = vec![synthetic("g0.png", 90 << 20)];
        let result = build_xianyu_export_with_images(&links[..1], &options, Some(&huge)).unwrap();
        assert_eq!(result.files.len(), 1);
    }
}
