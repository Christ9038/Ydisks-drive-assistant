//! 导出时给商品配图：每个商品一个子文件夹，从一个本机图片文件夹里按序号找图片，打成 ZIP 随 CSV 一起导入。
//!
//! 约定：图片文件夹里放子文件夹 `2`、`3`、`4`…，文件夹号是商品在 CSV 里的行号（表头是第 1 行，第一个商品是第 2 行；
//! 每个 CSV 各自从 2 开始，所以导出要拆成多个文件时不自动匹配）；子文件夹里的图片从 0 开始编号：`0.jpg`、`1.jpg`…。一个商品可以有多张图，默认用 `0` 和 `1`。
//!
//! 本模块会读本机文件，所以**不在**可移植命令注册表里：桌面端由原生命令调用，Pro 服务形态由 Pro 先检查
//! `PRO_FS_ROOTS` 再调用。ZIP 的内容由前端回传的「文件名」重新在文件夹里解析，不信任前端给的路径。

use std::collections::HashMap;
use std::fs;
use std::io::{Cursor, Write};
use std::path::{Path, PathBuf};

use base64::engine::general_purpose::STANDARD;
use base64::Engine;
use serde::{Deserialize, Serialize};
use zip::write::SimpleFileOptions;
use zip::{CompressionMethod, ZipWriter};

use super::xianyu::{build_xianyu_export_with_images, ExportFile, ExportLink, XianyuExportOptions, XianyuExportResult};

/// 支持的图片扩展名，同名时按这个顺序取第一个。
pub const IMAGE_EXTENSIONS: [&str; 5] = ["jpg", "jpeg", "png", "webp", "gif"];
/// 闲鱼助手单张图片上限（10 MiB），超过的图片不会被使用。
pub const MAX_IMAGE_BYTES: u64 = 10 << 20;
/// 一个 ZIP 最多放多少张图片（闲鱼助手上限 500）。
pub const MAX_ARCHIVE_ENTRIES: usize = 450;
/// 一个 ZIP 里图片总大小上限：控制在 60 MiB，既低于闲鱼助手的 200 MiB 上传上限，也不让界面与核心之间传太大的数据。
pub const MAX_ARCHIVE_BYTES: u64 = 60 << 20;

/// 图片文件夹里的一张图片：`<商品序号>/<图片编号>.<扩展名>`。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ImageFile {
    /// 相对图片文件夹的路径，如 `3/0.jpg`。
    pub file_name: String,
    /// 商品序号（子文件夹名）。
    pub folder: u32,
    /// 图片编号（文件名）。
    pub number: u32,
    /// 小写扩展名。
    pub ext: String,
    /// 文件大小（字节）。
    pub size: u64,
}

/// 扫描结果。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ImageScan {
    /// 可用图片。
    pub images: Vec<ImageFile>,
    /// 超过单张上限而被忽略的文件。
    pub oversized: Vec<String>,
}

/// ZIP 里的一项：`zip_path` 是 ZIP 内的路径，`file_name` 是图片文件夹里的文件名。
#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ArchiveEntry {
    /// ZIP 内路径。
    pub zip_path: String,
    /// 图片在图片文件夹里的相对路径（`商品序号/文件名`）。
    pub file_name: String,
}

/// 与某个 CSV 配套的图片 ZIP 的描述；内容在保存时才读取。
#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ArchivePlan {
    /// 建议的 ZIP 文件名。
    pub file_name: String,
    /// 包含的图片。
    pub entries: Vec<ArchiveEntry>,
    /// 图片总大小（字节）。
    pub bytes: u64,
}

/// 把底层错误转成「前缀 + 原因」的文字；所有错误路径共用这一个转换。
fn fail<E: std::fmt::Display>(prefix: &str) -> impl FnOnce(E) -> String + '_ {
    move |error| format!("{prefix}{error}")
}

fn extension_rank(ext: &str) -> usize {
    IMAGE_EXTENSIONS.iter().position(|known| *known == ext).unwrap_or(usize::MAX)
}

/// 名字只由数字组成（`0`、`12`），返回数值。
fn number_of(name: &str) -> Option<u32> {
    (!name.is_empty() && name.len() <= 9 && name.bytes().all(|b| b.is_ascii_digit())).then(|| name.parse().ok()).flatten()
}

/// 扫描图片文件夹：只看名字是数字的子文件夹，里面名字是数字、扩展名受支持的图片。
pub fn scan_image_dir(dir: &str) -> Result<ImageScan, String> {
    let root = Path::new(dir.trim());
    let read = fs::read_dir(root).map_err(fail("无法读取图片文件夹："))?;
    let mut images = Vec::new();
    let mut oversized = Vec::new();
    for entry in read.flatten() {
        let folder_name = entry.file_name().to_string_lossy().into_owned();
        let Some(folder) = number_of(&folder_name) else { continue };
        if !entry.metadata().is_ok_and(|meta| meta.is_dir()) {
            continue;
        }
        let Ok(inner) = fs::read_dir(entry.path()) else { continue };
        for file in inner.flatten() {
            let Ok(meta) = file.metadata() else { continue };
            if !meta.is_file() {
                continue;
            }
            let name = file.file_name().to_string_lossy().into_owned();
            let Some((stem, ext)) = name.rsplit_once('.') else { continue };
            let ext = ext.to_ascii_lowercase();
            let Some(number) = number_of(stem) else { continue };
            if extension_rank(&ext) == usize::MAX {
                continue;
            }
            let file_name = format!("{folder_name}/{name}");
            if meta.len() > MAX_IMAGE_BYTES {
                oversized.push(file_name);
                continue;
            }
            images.push(ImageFile { file_name, folder, number, ext, size: meta.len() });
        }
    }
    images.sort_by(|a, b| (a.folder, a.number, extension_rank(&a.ext), &a.file_name).cmp(&(b.folder, b.number, extension_rank(&b.ext), &b.file_name)));
    oversized.sort();
    Ok(ImageScan { images, oversized })
}

/// 按（商品序号，图片编号）建立的索引：找一张图是一次哈希查找，十万个商品也不会变慢。
pub struct ImageIndex {
    by_key: HashMap<(u32, u32), usize>,
}

impl ImageIndex {
    /// 为一批图片建索引（只做一次）。同一序号同一编号有多种格式时，按扩展名顺序取第一个。
    pub fn new(images: &[ImageFile]) -> Self {
        let mut by_key: HashMap<(u32, u32), usize> = HashMap::new();
        for (index, image) in images.iter().enumerate() {
            let slot = by_key.entry((image.folder, image.number)).or_insert(index);
            if extension_rank(&image.ext) < extension_rank(&images[*slot].ext) {
                *slot = index;
            }
        }
        Self { by_key }
    }

    /// 商品 `folder` 的第 `number` 张图在 `images` 里的下标。
    pub fn find(&self, folder: u32, number: u32) -> Option<usize> {
        self.by_key.get(&(folder, number)).copied()
    }
}

/// 留空时每个商品用哪几张图：批量商品不会只有一张图。
pub const DEFAULT_IMAGE_NUMBERS: &str = "0,1";

/// 一个商品最多使用多少张图片。
pub const MAX_PICKS: usize = 20;

/// 解析“使用哪几张图”：`0`、`0,1,2`、`0-2`，分隔符可以是逗号、顿号、空格；留空就是 [`DEFAULT_IMAGE_NUMBERS`]（`0,1`）。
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
        return parse_numbers(DEFAULT_IMAGE_NUMBERS);
    }
    if numbers.len() > MAX_PICKS {
        return Err(format!("一个商品最多使用 {MAX_PICKS} 张图片"));
    }
    Ok(numbers)
}

/// 扫描图片文件夹并生成导出结果（按序号匹配图片 + 每个 CSV 配套的 ZIP 描述）。
pub fn build_export_from_dir(
    links: &[ExportLink],
    options: &XianyuExportOptions,
    dir: &str,
) -> Result<XianyuExportResult, String> {
    let scan = scan_image_dir(dir)?;
    let mut result = build_xianyu_export_with_images(links, options, Some(&scan.images))?;
    if !scan.oversized.is_empty() {
        result.warnings.push(format!(
            "{} 张图片超过 10 MiB，已忽略：{}",
            scan.oversized.len(),
            summary(&scan.oversized)
        ));
    }
    Ok(result)
}

/// 最多列出 5 个名字，其余写「等」。
pub fn summary(names: &[String]) -> String {
    let shown = names.iter().take(5).cloned().collect::<Vec<_>>().join("、");
    if names.len() > 5 {
        format!("{shown} 等")
    } else {
        shown
    }
}

fn valid_zip_path(path: &str) -> bool {
    !path.is_empty()
        && !path.starts_with('/')
        && !path.contains('\\')
        && path.split('/').all(|part| !part.is_empty() && part != "." && part != "..")
}

fn read_entry(root: &Path, file_name: &str) -> Result<Vec<u8>, String> {
    // 只接受 `商品序号/文件名` 两级，序号必须是数字：不信任界面回传的路径。
    let valid = file_name
        .split_once('/')
        .is_some_and(|(folder, name)| number_of(folder).is_some() && !name.is_empty() && !name.contains(['/', '\\']) && name != "." && name != "..");
    if !valid {
        return Err(format!("图片文件名无效：{file_name}"));
    }
    let path: PathBuf = root.join(file_name);
    let canonical = path.canonicalize().map_err(fail(&format!("无法读取图片 {file_name}：")))?;
    if !canonical.starts_with(root) || !canonical.is_file() {
        return Err(format!("图片不在所选文件夹内：{file_name}"));
    }
    let meta = fs::metadata(&canonical).map_err(fail(&format!("无法读取图片 {file_name}：")))?;
    if meta.len() > MAX_IMAGE_BYTES {
        return Err(format!("图片超过 10 MiB：{file_name}"));
    }
    fs::read(&canonical).map_err(fail(&format!("无法读取图片 {file_name}：")))
}

/// 把图片打成 ZIP（不压缩：图片本身已是压缩格式）。文件名由调用方回传，这里重新在文件夹里解析并确认没有越出文件夹。
pub fn build_archive(dir: &str, entries: &[ArchiveEntry]) -> Result<Vec<u8>, String> {
    let root = Path::new(dir.trim()).canonicalize().map_err(fail("无法读取图片文件夹："))?;
    if entries.len() > MAX_ARCHIVE_ENTRIES {
        return Err(format!("一个压缩包最多 {MAX_ARCHIVE_ENTRIES} 张图片"));
    }
    let mut writer = ZipWriter::new(Cursor::new(Vec::new()));
    let options = SimpleFileOptions::default().compression_method(CompressionMethod::Stored);
    let mut total = 0u64;
    for entry in entries {
        if !valid_zip_path(&entry.zip_path) {
            return Err(format!("压缩包内路径无效：{}", entry.zip_path));
        }
        let bytes = read_entry(&root, &entry.file_name)?;
        total += bytes.len() as u64;
        if total > MAX_ARCHIVE_BYTES {
            return Err("图片总大小超过压缩包上限（60 MiB）".to_string());
        }
        writer.start_file(entry.zip_path.as_str(), options).map_err(fail("写入压缩包失败："))?;
        writer.write_all(&bytes).map_err(fail("写入压缩包失败："))?;
    }
    Ok(writer.finish().map_err(fail("生成压缩包失败："))?.into_inner())
}

/// 文件名只能是一个名字：不含目录分隔符，不是 `.` / `..`。
fn valid_file_name(name: &str) -> bool {
    !name.trim().is_empty() && !name.contains(['/', '\\']) && name != "." && name != ".."
}

/// 把一批导出文件（CSV 与配套的图片压缩包）一次写进一个文件夹，免得十万条数据要点几百次保存对话框。
/// 已有同名文件时整批都不写（不覆盖用户的文件）；返回写出的文件个数。
pub fn write_export_files(dir: &str, files: &[ExportFile], image_dir: &str) -> Result<usize, String> {
    let root = Path::new(dir.trim()).canonicalize().map_err(fail("无法读取保存文件夹："))?;
    if !root.is_dir() {
        return Err("保存位置不是文件夹".to_string());
    }
    let mut names: Vec<&str> = Vec::new();
    for file in files {
        names.push(file.file_name.as_str());
        if let Some(plan) = &file.archive {
            names.push(plan.file_name.as_str());
        }
    }
    for name in &names {
        if !valid_file_name(name) {
            return Err(format!("文件名无效：{name}"));
        }
        if root.join(name).exists() {
            return Err(format!("文件夹里已有同名文件：{name}，请换一个文件夹"));
        }
    }
    for file in files {
        fs::write(root.join(&file.file_name), file.content.as_bytes()).map_err(fail(&format!("写入 {} 失败：", file.file_name)))?;
        if let Some(plan) = &file.archive {
            let bytes = build_archive(image_dir, &plan.entries)?;
            fs::write(root.join(&plan.file_name), bytes).map_err(fail(&format!("写入 {} 失败：", plan.file_name)))?;
        }
    }
    Ok(names.len())
}

/// 生成 ZIP 并按 base64 返回，便于经 JSON 交给界面保存。
pub fn build_archive_base64(dir: &str, entries: &[ArchiveEntry]) -> Result<String, String> {
    build_archive(dir, entries).map(|bytes| STANDARD.encode(bytes))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::export::xianyu::XianyuTarget;
    use crate::types::Provider;
    use std::io::Read;

    fn temp_dir() -> PathBuf {
        let dir = std::env::temp_dir().join(format!("ydisks-images-{}", uuid::Uuid::now_v7()));
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    /// 在图片文件夹里写 `folder/name`。
    fn write(dir: &Path, rel: &str, bytes: &[u8]) {
        let path = dir.join(rel);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, bytes).unwrap();
    }

    fn link(title: &str) -> ExportLink {
        ExportLink {
            title: title.to_string(),
            provider: Provider::Quark,
            share_url: format!("https://pan.quark.cn/s/{title}"),
            passcode: None,
        }
    }

    fn options() -> XianyuExportOptions {
        XianyuExportOptions { target: Some(XianyuTarget::ProductTemplate), price: Some("9.9".into()), ..Default::default() }
    }

    #[test]
    fn scan_collects_numbered_folders_and_images_only() {
        let dir = temp_dir();
        write(&dir, "0/0.jpg", b"22");
        write(&dir, "0/1.PNG", b"1");
        write(&dir, "10/0.webp", b"3");
        write(&dir, "0/readme.txt", b"x");
        write(&dir, "0/cover.jpg", b"x");
        write(&dir, "0/2.txt", b"x");
        write(&dir, "0/noext", b"x");
        write(&dir, "abc/0.jpg", b"x");
        write(&dir, "0/sub/1.jpg", b"x");
        write(&dir, "loose.jpg", b"x");
        write(&dir, "5", b"a file named like a folder");
        fs::create_dir_all(dir.join("0/9.jpg")).unwrap();
        fs::create_dir_all(dir.join("7")).unwrap();
        let huge = fs::File::create(dir.join("0/3.jpg")).unwrap();
        huge.set_len(MAX_IMAGE_BYTES + 1).unwrap();
        let scan = scan_image_dir(dir.to_str().unwrap()).unwrap();
        let names: Vec<_> = scan.images.iter().map(|i| (i.file_name.as_str(), i.folder, i.number, i.ext.as_str(), i.size)).collect();
        assert_eq!(names, vec![("0/0.jpg", 0, 0, "jpg", 2), ("0/1.PNG", 0, 1, "png", 1), ("10/0.webp", 10, 0, "webp", 1)]);
        assert_eq!(scan.oversized, vec!["0/3.jpg".to_string()]);
        assert!(scan_image_dir(dir.join("missing").to_str().unwrap()).unwrap_err().contains("无法读取图片文件夹"));
        assert_eq!(number_of("007"), Some(7));
        assert_eq!((number_of(""), number_of("1a"), number_of("1234567890")), (None, None, None));
    }

    #[test]
    fn index_finds_by_folder_and_number_and_prefers_jpg() {
        let image = |name: &str, folder: u32, number: u32| {
            let ext = name.rsplit_once('.').unwrap().1.to_ascii_lowercase();
            ImageFile { file_name: name.into(), folder, number, ext, size: 1 }
        };
        let list = vec![image("0/0.png", 0, 0), image("0/0.jpg", 0, 0), image("0/0.webp", 0, 0), image("1/2.gif", 1, 2)];
        let index = ImageIndex::new(&list);
        let name = |folder, number| index.find(folder, number).map(|i| list[i].file_name.as_str());
        // 同序号同编号多种格式：jpg 优先，webp 不会顶掉它
        assert_eq!((name(0, 0), name(1, 2), name(1, 0), name(2, 0)), (Some("0/0.jpg"), Some("1/2.gif"), None, None));
    }

    #[test]
    fn numbers_accept_lists_and_ranges_and_default_to_zero_and_one() {
        // 批量商品不会只有一张图：留空就是 0 和 1
        assert_eq!(parse_numbers("").unwrap(), vec![0, 1]);
        assert_eq!(parse_numbers("  ").unwrap(), vec![0, 1]);
        assert_eq!(parse_numbers("0").unwrap(), vec![0]);
        assert_eq!(parse_numbers("0,2、1，2 3").unwrap(), vec![0, 2, 1, 3]);
        assert_eq!(parse_numbers("0-2;5").unwrap(), vec![0, 1, 2, 5]);
        for bad in ["a", "1-", "-1", "3-1", "1-2-3", "0-99", "x-2"] {
            assert!(parse_numbers(bad).unwrap_err().contains("写法不对"), "{bad}");
        }
        let many = (0..=MAX_PICKS).map(|n| n.to_string()).collect::<Vec<_>>().join(",");
        assert!(parse_numbers(&many).unwrap_err().contains("最多"));
    }

    #[test]
    fn summary_lists_at_most_five_names() {
        let names: Vec<String> = (1..=7).map(|n| n.to_string()).collect();
        assert_eq!(summary(&names[..2]), "1、2");
        assert_eq!(summary(&names), "1、2、3、4、5 等");
    }

    #[test]
    fn export_matches_images_by_product_position_and_builds_archive_plan() {
        let dir = temp_dir();
        // 文件夹号 = 商品在 CSV 里的行号（表头是第 1 行，第一个商品是第 2 行）
        write(&dir, "2/0.jpg", b"aaaa");
        write(&dir, "2/1.jpg", b"AA");
        write(&dir, "3/0.png", b"bb");
        // 第 4 行没有文件夹；第 5 行有文件夹但编号 0、1 都缺失
        write(&dir, "5/5.jpg", b"zz");
        let links = vec![link("资源A"), link("资源B"), link("资源C"), link("资源D")];
        let result = build_export_from_dir(&links, &options(), dir.to_str().unwrap()).unwrap();
        assert_eq!(result.files.len(), 1);
        let file = &result.files[0];
        // 默认用编号 0 和 1：每个商品一个以行号命名的文件夹，一眼就知道图属于哪一行
        assert!(file.content.contains("\"2/0.jpg;2/1.jpg\""));
        // 第 3 行只有编号 0：编号 1 照样预填（.jpg）
        assert!(file.content.contains("\"3/0.png;3/1.jpg\""));
        // 没找到图片的商品（第 4、5 行）：图片列按配置预填路径，压缩包里没有它们
        assert!(file.content.contains("\"4/0.jpg;4/1.jpg\"") && file.content.contains("\"5/0.jpg;5/1.jpg\""));
        let plan = file.archive.as_ref().unwrap();
        assert_eq!(plan.file_name, "Ydisks-虚拟商品-商品模板-图片.zip");
        assert_eq!(plan.bytes, 8);
        assert_eq!(
            plan.entries,
            vec![
                ArchiveEntry { zip_path: "2/0.jpg".into(), file_name: "2/0.jpg".into() },
                ArchiveEntry { zip_path: "2/1.jpg".into(), file_name: "2/1.jpg".into() },
                ArchiveEntry { zip_path: "3/0.png".into(), file_name: "3/0.png".into() },
            ]
        );
        let warning = result.warnings.iter().find(|w| w.contains("2 个商品没有找到图片")).expect("缺图提示");
        assert!(warning.contains("4（资源C）") && warning.contains("5（资源D）"), "{warning}");
        assert!(result.warnings.iter().any(|w| w.contains("1 个商品只找到了部分编号") && w.contains("3（资源B）")), "{:?}", result.warnings);
        assert_eq!(result.first_rows.iter().map(|r| (r.index, r.title.as_str())).collect::<Vec<_>>(), vec![(0, "资源A"), (1, "资源B"), (2, "资源C"), (3, "资源D")]);
        // 打成 ZIP 并读回来
        let encoded = build_archive_base64(dir.to_str().unwrap(), &plan.entries).unwrap();
        let bytes = STANDARD.decode(encoded).unwrap();
        let mut archive = zip::ZipArchive::new(Cursor::new(bytes)).unwrap();
        assert_eq!(archive.len(), 3);
        let mut content = String::new();
        archive.by_name("2/0.jpg").unwrap().read_to_string(&mut content).unwrap();
        assert_eq!(content, "aaaa");
    }

    #[test]
    fn several_images_per_product_are_joined_with_semicolons() {
        let dir = temp_dir();
        write(&dir, "2/0.jpg", b"a");
        write(&dir, "2/1.png", b"b");
        write(&dir, "2/2.jpg", b"c");
        write(&dir, "3/1.png", b"d");
        let mut opts = options();
        opts.image_numbers = Some("0-1".into());
        let result = build_export_from_dir(&[link("甲"), link("乙")], &opts, dir.to_str().unwrap()).unwrap();
        let content = &result.files[0].content;
        // 第一个商品（第 2 行）两张
        assert!(content.contains("\"2/0.jpg;2/1.png\""), "{content}");
        // 第二个商品（第 3 行）只有编号 1：编号 0 没找到也预填
        assert!(content.contains("\"3/0.jpg;3/1.png\""), "{content}");
        assert_eq!(result.files[0].archive.as_ref().unwrap().entries.len(), 3);
        // 编号写错：整个导出失败并说明写法
        opts.image_numbers = Some("甲".into());
        assert!(build_export_from_dir(&[link("甲")], &opts, dir.to_str().unwrap()).unwrap_err().contains("写法不对"));
    }

    #[test]
    fn public_image_url_is_the_fallback_and_oversized_images_are_reported() {
        let dir = temp_dir();
        write(&dir, "2/0.jpg", b"x");
        fs::File::create(dir.join("3/0.jpg").parent().map(|p| { fs::create_dir_all(p).unwrap(); dir.join("3/0.jpg") }).unwrap())
            .unwrap()
            .set_len(MAX_IMAGE_BYTES + 1)
            .unwrap();
        let mut opts = options();
        opts.image_url = Some("https://img/default.jpg".into());
        let result = build_export_from_dir(&[link("有图"), link("大图")], &opts, dir.to_str().unwrap()).unwrap();
        let content = &result.files[0].content;
        // 填了公共网址：有图的商品只放找到的图，一张都没找到的商品用网址
        assert!(content.contains("\"2/0.jpg\"") && content.contains("\"https://img/default.jpg\""));
        // 有商品图片网址时，没有图片不再提示
        assert!(!result.warnings.iter().any(|w| w.contains("没有找到图片")));
        assert!(result.warnings.iter().any(|w| w.starts_with("1 张图片超过 10 MiB") && w.contains("3/0.jpg")));
        assert!(build_export_from_dir(&[], &opts, dir.join("none").to_str().unwrap()).is_err());
    }

    #[test]
    fn no_matching_image_means_no_archive() {
        let dir = temp_dir();
        write(&dir, "5/0.jpg", b"x");
        let result = build_export_from_dir(&[link("甲")], &options(), dir.to_str().unwrap()).unwrap();
        assert!(result.files[0].archive.is_none());
        let card = XianyuExportOptions { target: Some(XianyuTarget::CardBatch), ..Default::default() };
        let result = build_export_from_dir(&[link("other")], &card, dir.to_str().unwrap()).unwrap();
        // 卡密组没有图片列：不打包也不提示图片
        assert!(result.files[0].archive.is_none() && result.warnings.iter().all(|w| !w.contains("图片")));
    }

    #[test]
    fn archive_rejects_bad_entries_and_oversized_totals() {
        let dir = temp_dir();
        write(&dir, "0/0.jpg", b"x");
        let root = dir.to_str().unwrap();
        let entry = |zip: &str, name: &str| ArchiveEntry { zip_path: zip.into(), file_name: name.into() };
        for zip in ["", "/abs.jpg", "a/../b.jpg", "a\\b.jpg", "a//b.jpg", "./a.jpg"] {
            assert!(build_archive(root, &[entry(zip, "0/0.jpg")]).unwrap_err().contains("压缩包内路径无效"), "{zip}");
        }
        for name in ["", ".", "..", "a.jpg", "0/", "0/.", "0/..", "x/0.jpg", "0\\0.jpg", "0/a/b.jpg", "../0.jpg", "../x/0.jpg", "0/a\\b.jpg"] {
            assert!(build_archive(root, &[entry("images/1.jpg", name)]).unwrap_err().contains("图片文件名无效"), "{name}");
        }
        assert!(build_archive(root, &[entry("images/1.jpg", "0/gone.jpg")]).unwrap_err().contains("无法读取图片"));
        assert!(build_archive(dir.join("none").to_str().unwrap(), &[]).unwrap_err().contains("无法读取图片文件夹"));
        let many: Vec<_> = (0..=MAX_ARCHIVE_ENTRIES).map(|n| entry(&format!("images/{n}.jpg"), "0/0.jpg")).collect();
        assert!(build_archive(root, &many).unwrap_err().contains("最多"));
        // 一个目录冒充图片
        fs::create_dir_all(dir.join("0/1.jpg")).unwrap();
        assert!(build_archive(root, &[entry("images/1.jpg", "0/1.jpg")]).unwrap_err().contains("不在所选文件夹内"));
        // 单张超过上限（扫描之后文件被换大了）
        fs::File::create(dir.join("0/2.jpg")).unwrap().set_len(MAX_IMAGE_BYTES + 1).unwrap();
        assert!(build_archive(root, &[entry("images/1.jpg", "0/2.jpg")]).unwrap_err().contains("超过 10 MiB"));
        // 总大小超过 60 MiB
        fs::File::create(dir.join("0/3.jpg")).unwrap().set_len(MAX_IMAGE_BYTES).unwrap();
        let heavy: Vec<_> = (0..7).map(|n| entry(&format!("images/{n}.jpg"), "0/3.jpg")).collect();
        assert!(build_archive(root, &heavy).unwrap_err().contains("60 MiB"));
    }

    #[test]
    fn write_export_files_saves_everything_and_never_overwrites() {
        let pics = temp_dir();
        write(&pics, "2/0.jpg", b"jjj");
        let out = temp_dir();
        let result = build_export_from_dir(&[link("甲")], &options(), pics.to_str().unwrap()).unwrap();
        let written = write_export_files(out.to_str().unwrap(), &result.files, pics.to_str().unwrap()).unwrap();
        assert_eq!(written, 2);
        assert!(out.join("Ydisks-虚拟商品-商品模板.csv").is_file() && out.join("Ydisks-虚拟商品-商品模板-图片.zip").is_file());
        // 没有图片压缩包的纯 CSV 也能写
        let plain_dir = temp_dir();
        let plain = vec![ExportFile { file_name: "p.csv".into(), content: "x".into(), rows: 1, archive: None }];
        assert_eq!(write_export_files(plain_dir.to_str().unwrap(), &plain, "").unwrap(), 1);
        assert_eq!(fs::read_to_string(plain_dir.join("p.csv")).unwrap(), "x");
        // 再写一次：已有同名文件，整批拒绝，原文件不变
        let again = write_export_files(out.to_str().unwrap(), &result.files, pics.to_str().unwrap()).unwrap_err();
        assert!(again.contains("已有同名文件"));
        // 名字里带目录的不行；保存位置不存在或不是文件夹不行
        let fresh = temp_dir();
        let mut evil = result.files.clone();
        evil[0].file_name = "../x.csv".into();
        assert!(write_export_files(fresh.to_str().unwrap(), &evil, "").unwrap_err().contains("文件名无效"));
        let mut evil_zip = result.files.clone();
        evil_zip[0].archive.as_mut().unwrap().file_name = "a/b.zip".into();
        assert!(write_export_files(fresh.to_str().unwrap(), &evil_zip, "").unwrap_err().contains("文件名无效"));
        assert!(write_export_files(out.join("none").to_str().unwrap(), &[], "").unwrap_err().contains("无法读取保存文件夹"));
        assert!(write_export_files(out.join("Ydisks-虚拟商品-商品模板.csv").to_str().unwrap(), &[], "").unwrap_err().contains("不是文件夹"));
        // 压缩包里的图片读不到：报错
        let out2 = temp_dir();
        assert!(write_export_files(out2.to_str().unwrap(), &result.files, pics.join("none").to_str().unwrap()).is_err());
        // 目录不可写：写入失败
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let locked = temp_dir();
            fs::set_permissions(&locked, fs::Permissions::from_mode(0o555)).unwrap();
            let denied = write_export_files(locked.to_str().unwrap(), &result.files, pics.to_str().unwrap());
            fs::set_permissions(&locked, fs::Permissions::from_mode(0o755)).unwrap();
            // root 用户（CI）不受权限限制：此时写入成功也算通过
            assert!(denied.is_err() || denied == Ok(2));
        }
    }

    #[cfg(unix)]
    #[test]
    fn archive_refuses_symlinks_that_leave_the_folder() {
        let dir = temp_dir();
        let outside = temp_dir();
        write(&outside, "secret.jpg", b"secret");
        fs::create_dir_all(dir.join("0")).unwrap();
        std::os::unix::fs::symlink(outside.join("secret.jpg"), dir.join("0/0.jpg")).unwrap();
        let entry = ArchiveEntry { zip_path: "images/1.jpg".into(), file_name: "0/0.jpg".into() };
        assert!(build_archive(dir.to_str().unwrap(), &[entry]).unwrap_err().contains("不在所选文件夹内"));
    }
}
