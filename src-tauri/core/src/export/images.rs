//! 导出时给商品配图：按文件名（等于资源标题）从一个本机文件夹里找图片，打成 ZIP 随 CSV 一起导入闲鱼助手。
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

/// 文件夹里的一张图片。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ImageFile {
    /// 文件名（含扩展名）。
    pub file_name: String,
    /// 去掉扩展名后的名称。
    pub stem: String,
    /// 小写扩展名。
    pub ext: String,
    /// 文件大小（字节）。
    pub size: u64,
}

/// 扫描结果。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ImageScan {
    /// 可用图片，按文件名排序。
    pub images: Vec<ImageFile>,
    /// 超过单张上限而被忽略的文件名。
    pub oversized: Vec<String>,
}

/// ZIP 里的一项：`zip_path` 是 ZIP 内的路径，`file_name` 是图片文件夹里的文件名。
#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ArchiveEntry {
    /// ZIP 内路径。
    pub zip_path: String,
    /// 图片文件名（只是名字，不含目录）。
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

/// 文件名里不能出现的字符替换成 `-`：标题里有 `/` 之类的字符时，图片文件只能用替换后的名字。
pub fn file_safe(text: &str) -> String {
    text.trim()
        .chars()
        .map(|ch| if matches!(ch, '/' | '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|') || ch.is_control() { '-' } else { ch })
        .collect()
}

/// 扫描文件夹（不含子文件夹），收集扩展名受支持的图片。
pub fn scan_image_dir(dir: &str) -> Result<ImageScan, String> {
    let path = Path::new(dir.trim());
    let read = fs::read_dir(path).map_err(fail("无法读取图片文件夹："))?;
    let mut images = Vec::new();
    let mut oversized = Vec::new();
    for entry in read.flatten() {
        let Ok(meta) = entry.metadata() else { continue };
        if !meta.is_file() {
            continue;
        }
        let file_name = entry.file_name().to_string_lossy().into_owned();
        let Some((stem, ext)) = file_name.rsplit_once('.') else { continue };
        let ext = ext.to_ascii_lowercase();
        if extension_rank(&ext) == usize::MAX || stem.is_empty() {
            continue;
        }
        if meta.len() > MAX_IMAGE_BYTES {
            oversized.push(file_name);
            continue;
        }
        images.push(ImageFile { stem: stem.to_string(), ext, size: meta.len(), file_name });
    }
    images.sort_by(|a, b| a.file_name.cmp(&b.file_name));
    oversized.sort();
    Ok(ImageScan { images, oversized })
}

/// 按小写文件名（不含扩展名）建立的图片索引：匹配一个标题是一次哈希查找，十万条标题也不会变慢。
pub struct ImageIndex {
    by_stem: HashMap<String, Vec<usize>>,
    ranks: Vec<usize>,
}

impl ImageIndex {
    /// 为一批图片建索引（只做一次）。
    pub fn new(images: &[ImageFile]) -> Self {
        let mut by_stem: HashMap<String, Vec<usize>> = HashMap::new();
        for (index, image) in images.iter().enumerate() {
            by_stem.entry(image.stem.trim().to_lowercase()).or_default().push(index);
        }
        Self { by_stem, ranks: images.iter().map(|image| extension_rank(&image.ext)).collect() }
    }

    /// 找与标题同名的图片，返回它在 `images` 里的下标：不分大小写，标题里的非法文件名字符按 `-` 处理；
    /// 同名多种格式时按扩展名顺序取。
    pub fn find(&self, title: &str) -> Option<usize> {
        let raw = title.trim().to_lowercase();
        let safe = file_safe(title).to_lowercase();
        let hits = self.by_stem.get(&raw).into_iter().chain(if safe == raw { None } else { self.by_stem.get(&safe) });
        hits.flatten().copied().min_by_key(|index| self.ranks[*index])
    }
}

/// 扫描文件夹并生成导出结果（图片匹配 + 每个 CSV 配套的 ZIP 描述）。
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
    if file_name.is_empty() || file_name.contains(['/', '\\']) || file_name == "." || file_name == ".." {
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
    use crate::export::xianyu::{ExportShortLink, XianyuTarget};
    use crate::types::Provider;
    use std::io::Read;

    fn temp_dir() -> PathBuf {
        let dir = std::env::temp_dir().join(format!("ydisks-images-{}", uuid::Uuid::now_v7()));
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn write(dir: &Path, name: &str, bytes: &[u8]) {
        fs::write(dir.join(name), bytes).unwrap();
    }

    fn link(title: &str) -> ExportLink {
        ExportLink {
            title: title.to_string(),
            provider: Provider::Quark,
            share_url: format!("https://pan.quark.cn/s/{title}"),
            passcode: None,
            short_links: Vec::<ExportShortLink>::new(),
        }
    }

    fn options() -> XianyuExportOptions {
        XianyuExportOptions { target: Some(XianyuTarget::ProductTemplate), price: Some("9.9".into()), ..Default::default() }
    }

    #[test]
    fn scan_collects_supported_images_only() {
        let dir = temp_dir();
        write(&dir, "b.PNG", b"1");
        write(&dir, "a.jpg", b"22");
        write(&dir, "c.txt", b"x");
        write(&dir, "noext", b"x");
        write(&dir, ".png", b"x");
        fs::create_dir(dir.join("sub.jpg")).unwrap();
        let huge = fs::File::create(dir.join("huge.webp")).unwrap();
        huge.set_len(MAX_IMAGE_BYTES + 1).unwrap();
        let scan = scan_image_dir(dir.to_str().unwrap()).unwrap();
        let names: Vec<_> = scan.images.iter().map(|i| (i.file_name.as_str(), i.stem.as_str(), i.ext.as_str(), i.size)).collect();
        assert_eq!(names, vec![("a.jpg", "a", "jpg", 2), ("b.PNG", "b", "png", 1)]);
        assert_eq!(scan.oversized, vec!["huge.webp".to_string()]);
        assert!(scan_image_dir(dir.join("missing").to_str().unwrap()).unwrap_err().contains("无法读取图片文件夹"));
    }

    #[test]
    fn find_image_matches_title_case_insensitively_and_by_safe_name() {
        let image = |name: &str| {
            let (stem, ext) = name.rsplit_once('.').unwrap();
            ImageFile { file_name: name.into(), stem: stem.into(), ext: ext.to_ascii_lowercase(), size: 1 }
        };
        let list = vec![image("Python 入门.PNG"), image("Python 入门.jpg"), image("a-b.webp"), image("c.gif")];
        // 同名多种格式：jpg 优先
        let index = ImageIndex::new(&list);
        let name = |title: &str| index.find(title).map(|i| list[i].file_name.as_str());
        assert_eq!(name(" python 入门 "), Some("Python 入门.jpg"));
        // 标题里的 / 在文件名里只能写成 -
        assert_eq!(name("a/b"), Some("a-b.webp"));
        assert_eq!(name("c"), Some("c.gif"));
        assert_eq!(name("没有"), None);
        assert_eq!(file_safe(" a:b*c? "), "a-b-c-");
    }

    #[test]
    fn summary_lists_at_most_five_names() {
        let names: Vec<String> = (1..=7).map(|n| n.to_string()).collect();
        assert_eq!(summary(&names[..2]), "1、2");
        assert_eq!(summary(&names), "1、2、3、4、5 等");
    }

    #[test]
    fn export_from_dir_matches_titles_and_builds_archive_plan() {
        let dir = temp_dir();
        write(&dir, "资源A.jpg", b"aaaa");
        write(&dir, "资源B.png", b"bb");
        let links = vec![link("资源A"), link("资源B"), link("资源A"), link("没有图")];
        let result = build_export_from_dir(&links, &options(), dir.to_str().unwrap()).unwrap();
        assert_eq!(result.files.len(), 1);
        let file = &result.files[0];
        // 同一张图片只放一次；第四行没有同名图片
        assert!(file.content.contains("\"images/001.jpg\"") && file.content.contains("\"images/002.png\""));
        assert_eq!(file.content.matches("images/001.jpg").count(), 2);
        let plan = file.archive.as_ref().unwrap();
        assert_eq!(plan.file_name, "Ydisks-虚拟商品-商品模板-图片.zip");
        assert_eq!(plan.bytes, 6);
        assert_eq!(
            plan.entries,
            vec![
                ArchiveEntry { zip_path: "images/001.jpg".into(), file_name: "资源A.jpg".into() },
                ArchiveEntry { zip_path: "images/002.png".into(), file_name: "资源B.png".into() },
            ]
        );
        assert!(result.warnings.iter().any(|w| w.contains("1 条没有找到与标题同名的图片") && w.contains("没有图")));
        // 打成 ZIP 并读回来
        let encoded = build_archive_base64(dir.to_str().unwrap(), &plan.entries).unwrap();
        let bytes = STANDARD.decode(encoded).unwrap();
        let mut archive = zip::ZipArchive::new(Cursor::new(bytes)).unwrap();
        assert_eq!(archive.len(), 2);
        let mut content = String::new();
        archive.by_name("images/001.jpg").unwrap().read_to_string(&mut content).unwrap();
        assert_eq!(content, "aaaa");
    }

    #[test]
    fn public_image_url_is_the_fallback_and_oversized_images_are_reported() {
        let dir = temp_dir();
        write(&dir, "有图.jpg", b"x");
        fs::File::create(dir.join("大图.jpg")).unwrap().set_len(MAX_IMAGE_BYTES + 1).unwrap();
        let mut opts = options();
        opts.image_url = Some("https://img/default.jpg".into());
        let result = build_export_from_dir(&[link("有图"), link("大图")], &opts, dir.to_str().unwrap()).unwrap();
        let content = &result.files[0].content;
        assert!(content.contains("\"images/001.jpg\"") && content.contains("\"https://img/default.jpg\""));
        // 有公共地址时，没有同名图片不再提示
        assert!(!result.warnings.iter().any(|w| w.contains("没有找到与标题同名")));
        assert!(result.warnings.iter().any(|w| w.starts_with("1 张图片超过 10 MiB") && w.contains("大图.jpg")));
        assert!(build_export_from_dir(&[], &opts, dir.join("none").to_str().unwrap()).is_err());
    }

    #[test]
    fn no_matching_image_means_no_archive() {
        let dir = temp_dir();
        write(&dir, "other.jpg", b"x");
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
        write(&dir, "a.jpg", b"x");
        let root = dir.to_str().unwrap();
        let entry = |zip: &str, name: &str| ArchiveEntry { zip_path: zip.into(), file_name: name.into() };
        for zip in ["", "/abs.jpg", "a/../b.jpg", "a\\b.jpg", "a//b.jpg", "./a.jpg"] {
            assert!(build_archive(root, &[entry(zip, "a.jpg")]).unwrap_err().contains("压缩包内路径无效"), "{zip}");
        }
        for name in ["", ".", "..", "x/a.jpg", "x\\a.jpg"] {
            assert!(build_archive(root, &[entry("images/1.jpg", name)]).unwrap_err().contains("图片文件名无效"), "{name}");
        }
        assert!(build_archive(root, &[entry("images/1.jpg", "gone.jpg")]).unwrap_err().contains("无法读取图片"));
        assert!(build_archive(dir.join("none").to_str().unwrap(), &[]).unwrap_err().contains("无法读取图片文件夹"));
        let many: Vec<_> = (0..=MAX_ARCHIVE_ENTRIES).map(|n| entry(&format!("images/{n}.jpg"), "a.jpg")).collect();
        assert!(build_archive(root, &many).unwrap_err().contains("最多"));
        // 一个目录冒充图片
        fs::create_dir(dir.join("d.jpg")).unwrap();
        assert!(build_archive(root, &[entry("images/1.jpg", "d.jpg")]).unwrap_err().contains("不在所选文件夹内"));
        // 单张超过上限（扫描之后文件被换大了）
        fs::File::create(dir.join("big.jpg")).unwrap().set_len(MAX_IMAGE_BYTES + 1).unwrap();
        assert!(build_archive(root, &[entry("images/1.jpg", "big.jpg")]).unwrap_err().contains("超过 10 MiB"));
        // 总大小超过 60 MiB
        fs::File::create(dir.join("ten.jpg")).unwrap().set_len(MAX_IMAGE_BYTES).unwrap();
        let heavy: Vec<_> = (0..7).map(|n| entry(&format!("images/{n}.jpg"), "ten.jpg")).collect();
        assert!(build_archive(root, &heavy).unwrap_err().contains("60 MiB"));
    }

    #[test]
    fn write_export_files_saves_everything_and_never_overwrites() {
        let pics = temp_dir();
        write(&pics, "甲.jpg", b"jjj");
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
        std::os::unix::fs::symlink(outside.join("secret.jpg"), dir.join("link.jpg")).unwrap();
        let entry = ArchiveEntry { zip_path: "images/1.jpg".into(), file_name: "link.jpg".into() };
        assert!(build_archive(dir.to_str().unwrap(), &[entry]).unwrap_err().contains("不在所选文件夹内"));
    }
}
