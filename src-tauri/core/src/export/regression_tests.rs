//! 导出到闲鱼助手的回归测试：锁定闲鱼助手实际依赖的文件格式（逐字节），以及 CSV 与图片压缩包之间的约定。
//!
//! 闲鱼助手一侧的约束（来自其导入代码）：
//! - 表头不能加引号（BOM 后紧跟引号会让 Go 的 CSV 解析器认不出第一列）；
//! - 图片列的相对路径不能以 `/` 开头、不能含 `..`，且必须真的在压缩包里；
//! - 压缩包不超过 200 MiB / 500 个文件，每行最多 9 张图片，单张不超过 10 MiB。
//!
//! 最后一个测试会把一份固定的样例（CSV + ZIP）写到临时目录，`scripts/gate/xianyu-import.sh`
//! 用它去真实导入一个一次性的闲鱼助手实例。

use std::collections::HashSet;
use std::fs;
use std::io::{Cursor, Read};
use std::path::{Path, PathBuf};

use super::images::{build_archive, build_export_from_dir, MAX_ARCHIVE_BYTES, MAX_ARCHIVE_ENTRIES};
use super::xianyu::{ExportLink, XianyuExportOptions, XianyuExportResult, XianyuTarget};
use crate::types::Provider;

fn folder(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("ydisks-export-regression-{tag}-{}", uuid::Uuid::now_v7()));
    fs::create_dir_all(&dir).unwrap();
    dir
}

fn link(title: &str, url: &str, code: Option<&str>) -> ExportLink {
    ExportLink {
        title: title.into(),
        provider: Provider::Quark,
        share_url: url.into(),
        passcode: code.map(Into::into),
    }
}

fn options(target: XianyuTarget) -> XianyuExportOptions {
    XianyuExportOptions {
        target: Some(target),
        price: Some("9.9".into()),
        stock: Some(5),
        delivery_template_id: Some("7".into()),
        account_id: Some("acc-1".into()),
        file_stem: Some("fixture".into()),
        ..Default::default()
    }
}

fn zip_entries(bytes: Vec<u8>) -> Vec<(String, Vec<u8>, zip::CompressionMethod)> {
    let mut archive = zip::ZipArchive::new(Cursor::new(bytes)).unwrap();
    (0..archive.len())
        .map(|i| {
            let mut file = archive.by_index(i).unwrap();
            let mut data = Vec::new();
            file.read_to_end(&mut data).unwrap();
            (file.name().unwrap().to_string(), data, file.compression())
        })
        .collect()
}

/// 每个 CSV 与配套压缩包都要满足的约定：图片列的路径都在压缩包里，路径合法，压缩包没有多余文件。
fn assert_contract(dir: &Path, result: &XianyuExportResult) {
    for file in &result.files {
        assert!(file.content.starts_with('\u{feff}'), "{}：缺少 BOM", file.file_name);
        // 记录以 CRLF 结尾（单元格内部允许有单独的换行）
        assert!(file.content.ends_with("\r\n"), "{}：行尾不是 CRLF", file.file_name);
        let header = file.content.trim_start_matches('\u{feff}').lines().next().unwrap();
        assert!(!header.contains('"'), "{}：表头不能加引号：{header}", file.file_name);
        let image_col = header.split(',').position(|c| c == "图片");
        let Some(image_col) = image_col else { continue };
        let entries = match &file.archive {
            Some(plan) => zip_entries(build_archive(dir.to_str().unwrap(), &plan.entries).unwrap()),
            None => Vec::new(),
        };
        let names: HashSet<&str> = entries.iter().map(|e| e.0.as_str()).collect();
        assert!(entries.len() <= MAX_ARCHIVE_ENTRIES);
        assert!(entries.iter().map(|e| e.1.len() as u64).sum::<u64>() <= MAX_ARCHIVE_BYTES);
        let mut used = HashSet::new();
        for line in file.content.trim_start_matches('\u{feff}').split("\r\n").skip(1).filter(|l| !l.is_empty()) {
            let cell = line.split("\",\"").nth(image_col).unwrap().trim_matches('"');
            if cell.is_empty() || cell.starts_with("http") {
                continue;
            }
            // 多张图片用英文分号隔开
            for path in cell.split(';') {
                assert!(!path.starts_with('/') && !path.contains(".."), "{}：路径不合法 {path}", file.file_name);
                if names.contains(path) {
                    used.insert(path.to_string());
                } else {
                    // 没找到图片的商品：图片列按配置预填文件名，等用户对着表格补图（不在压缩包里是预期的）。
                    let (dir, name) = path.split_once('/').expect("预填路径应是 行号/编号.扩展名");
                    assert!(dir.parse::<u32>().is_ok_and(|n| n >= 2) && name.split_once('.').is_some_and(|(n, _)| n.parse::<u32>().is_ok()), "{}：预填路径写法不对 {path}", file.file_name);
                }
            }
        }
        assert_eq!(used.len(), names.len(), "{}：压缩包里有没被引用的图片", file.file_name);
        // 图片原样存放，不压缩
        assert!(entries.iter().all(|e| e.2 == zip::CompressionMethod::Stored));
    }
}

/// 在图片文件夹里写 `folder/name`。
fn put(dir: &Path, rel: &str, bytes: &[u8]) {
    let path = dir.join(rel);
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, bytes).unwrap();
}

#[test]
fn product_template_with_images_is_byte_exact() {
    let dir = folder("golden");
    // 文件夹号 = 商品在 CSV 里的行号（表头是第 1 行）；默认每个商品用 0 和 1 两张图
    put(&dir, "2/0.jpg", b"AAAA");
    put(&dir, "2/1.jpg", b"CC");
    put(&dir, "3/0.PNG", b"BB");
    put(&dir, "3/1.PNG", b"DD");
    let links = vec![
        link("资源A", "https://pan.quark.cn/s/a", Some("x1")),
        link("资源B", "https://pan.quark.cn/s/b", None),
        link("资源A", "https://pan.quark.cn/s/a2", Some("x2")),
        link("没有图", "https://pan.quark.cn/s/c", Some("x3")),
    ];
    let result = build_export_from_dir(&links, &options(XianyuTarget::ProductTemplate), dir.to_str().unwrap()).unwrap();
    assert_eq!(result.files.len(), 1);
    // 图片按行号对应：第 2 行的商品用 2/，第 3 行用 3/；第 4、5 行没有文件夹，图片列仍预填路径，压缩包里没有它们
    let expected = "\u{feff}模板名称,标题,描述,价格,库存,邮费模式,图片,付款发货启用,付款发货内容,变量.link,变量.code\r\n\
\"资源A\",\"资源A\",\"\",\"9.9\",\"5\",\"none\",\"2/0.jpg;2/1.jpg\",\"是\",\"T7\",\"https://pan.quark.cn/s/a\",\"x1\"\r\n\
\"资源B\",\"资源B\",\"\",\"9.9\",\"5\",\"none\",\"3/0.png;3/1.png\",\"是\",\"T7\",\"https://pan.quark.cn/s/b\",\"\"\r\n\
\"资源A\",\"资源A\",\"\",\"9.9\",\"5\",\"none\",\"4/0.jpg;4/1.jpg\",\"是\",\"T7\",\"https://pan.quark.cn/s/a2\",\"x2\"\r\n\
\"没有图\",\"没有图\",\"\",\"9.9\",\"5\",\"none\",\"5/0.jpg;5/1.jpg\",\"是\",\"T7\",\"https://pan.quark.cn/s/c\",\"x3\"\r\n";
    assert_eq!(result.files[0].content, expected);
    assert_eq!(result.files[0].file_name, "fixture-商品模板.csv");
    let plan = result.files[0].archive.as_ref().unwrap();
    assert_eq!(plan.file_name, "fixture-商品模板-图片.zip");
    let entries = zip_entries(build_archive(dir.to_str().unwrap(), &plan.entries).unwrap());
    assert_eq!(
        entries.iter().map(|e| (e.0.as_str(), e.1.as_slice())).collect::<Vec<_>>(),
        vec![("2/0.jpg", b"AAAA".as_slice()), ("2/1.jpg", b"CC".as_slice()), ("3/0.png", b"BB".as_slice()), ("3/1.png", b"DD".as_slice())]
    );
    assert_contract(&dir, &result);
}

#[test]
fn several_images_per_product_use_semicolons_and_stay_in_the_archive() {
    let dir = folder("multi");
    put(&dir, "2/0.jpg", b"a");
    put(&dir, "2/1.jpg", b"b");
    put(&dir, "2/2.png", b"c");
    let mut opts = options(XianyuTarget::ProductTemplate);
    opts.image_numbers = Some("0-2".into());
    let result = build_export_from_dir(&[link("甲", "https://x/1", None)], &opts, dir.to_str().unwrap()).unwrap();
    assert!(result.files[0].content.contains("\"2/0.jpg;2/1.jpg;2/2.png\""));
    assert_contract(&dir, &result);
}

#[test]
fn listing_uses_account_column_and_the_same_image_contract() {
    let dir = folder("listing");
    put(&dir, "2/0.webp", b"w");
    let result =
        build_export_from_dir(&[link("a", "https://x/a", Some("c"))], &options(XianyuTarget::Listing), dir.to_str().unwrap()).unwrap();
    let content = &result.files[0].content;
    assert!(content.starts_with("\u{feff}账号ID,标题,描述,价格,库存,邮费模式,图片,"));
    assert!(content.contains("\"acc-1\",\"a\",\"\",\"9.9\",\"5\",\"none\",\"2/0.webp;2/1.jpg\""));
    assert!(result.files[0].file_name.ends_with("批量铺货.csv"));
    assert_contract(&dir, &result);
}

#[test]
fn awkward_titles_stay_safe_and_images_follow_position_not_title() {
    let dir = folder("awkward");
    put(&dir, "2/0.jpg", b"1");
    put(&dir, "3/0.png", b"2");
    let links = vec![link("a/b", "https://x/1", None), link("=cmd", "https://x/2", None), link("换行\n标题", "https://x/3", None)];
    let result = build_export_from_dir(&links, &options(XianyuTarget::ProductTemplate), dir.to_str().unwrap()).unwrap();
    let content = &result.files[0].content;
    // 公式注入：以 = 开头的单元格加 ' 前缀；图片列仍是安全的相对路径，与标题里的字符无关
    assert!(content.contains("\"'=cmd\""));
    assert!(content.contains("\"2/0.jpg;2/1.jpg\"") && content.contains("\"3/0.png;3/1.jpg\""));
    // 含换行的标题留在引号里，不会拆成两行数据
    assert!(content.contains("\"换行\n标题\""));
    assert_contract(&dir, &result);
}

#[test]
fn large_exports_split_into_files_that_each_restart_at_line_two_without_auto_matching() {
    let dir = folder("split");
    for n in 0..310 {
        put(&dir, &format!("{}/0.jpg", n + 2), &[n as u8]);
    }
    let links: Vec<_> = (0..310).map(|n| link(&format!("t{n}"), &format!("https://x/{n}"), Some("c"))).collect();
    let result = build_export_from_dir(&links, &options(XianyuTarget::ProductTemplate), dir.to_str().unwrap()).unwrap();
    assert_eq!(result.files.iter().map(|f| f.rows).collect::<Vec<_>>(), vec![300, 10]);
    assert_eq!(result.files[1].file_name, "fixture-商品模板-2.csv");
    // 每个 CSV 的行号都从 2 开始，一个图片文件夹对应不了多个文件：不自动匹配、不打包，只预填路径并提示
    assert!(result.files.iter().all(|f| f.archive.is_none()));
    assert!(result.warnings.iter().any(|w| w.contains("拆成 2 个文件")), "{:?}", result.warnings);
    let second = result.files[1].content.trim_start_matches('\u{feff}').lines().nth(1).unwrap().to_string();
    assert!(second.contains("\"2/0.jpg;2/1.jpg\""), "{second}");
    assert_contract(&dir, &result);
}

#[test]
fn public_url_rows_and_missing_folder_behave() {
    let dir = folder("fallback");
    put(&dir, "2/0.jpg", b"1");
    let mut opts = options(XianyuTarget::ProductTemplate);
    opts.image_url = Some("https://img.example/default.jpg".into());
    let result = build_export_from_dir(&[link("a", "https://x/a", None), link("b", "https://x/b", None)], &opts, dir.to_str().unwrap()).unwrap();
    assert!(result.files[0].content.contains("\"2/0.jpg\""));
    assert!(result.files[0].content.contains("\"https://img.example/default.jpg\""));
    assert_contract(&dir, &result);
    assert!(build_export_from_dir(&[], &opts, dir.join("gone").to_str().unwrap()).is_err());
}

/// 固定样例：`scripts/gate/xianyu-import.sh` 把它导入真实的闲鱼助手实例。
#[test]
fn write_import_fixture_for_the_helper_gate() {
    let out = std::env::temp_dir().join("ydisks-xianyu-fixture");
    let _ = fs::remove_dir_all(&out);
    let pics = out.join("pics");
    fs::create_dir_all(&pics).unwrap();
    // 文件夹号 = 行号：第 2、3 行的商品各有两张图；第 4 行的商品没有图
    for (name, rgb) in [("2/0.png", [200u8, 30, 30]), ("2/1.png", [200, 200, 30]), ("3/0.PNG", [30, 30, 200]), ("3/1.PNG", [30, 200, 30])] {
        put(&pics, name, &tiny_png(rgb));
    }
    let links = vec![
        link("Python 入门课", "https://pan.quark.cn/s/aaa", Some("ab12")),
        link("设计素材合集", "https://pan.quark.cn/s/bbb", Some("cd34")),
        link("没有图的资源", "https://pan.quark.cn/s/ccc", Some("ef56")),
    ];
    let mut opts = options(XianyuTarget::ProductTemplate);
    opts.delivery_template_id = None;
    let result = build_export_from_dir(&links, &opts, pics.to_str().unwrap()).unwrap();
    let file = &result.files[0];
    fs::write(out.join("template.csv"), file.content.as_bytes()).unwrap();
    fs::write(out.join("images.zip"), build_archive(pics.to_str().unwrap(), &file.archive.as_ref().unwrap().entries).unwrap()).unwrap();
    assert_contract(&pics, &result);
}

/// 标准 CRC-32（PNG 用），按位计算即可。
fn crc32(data: &[u8]) -> u32 {
    let mut crc = !0u32;
    for byte in data {
        crc ^= *byte as u32;
        for _ in 0..8 {
            crc = if crc & 1 == 1 { (crc >> 1) ^ 0xEDB8_8320 } else { crc >> 1 };
        }
    }
    !crc
}

/// 64×64 纯色 PNG（手写，避免为测试引入图片库）。
fn tiny_png(rgb: [u8; 3]) -> Vec<u8> {
    fn chunk(kind: &[u8; 4], data: &[u8]) -> Vec<u8> {
        let mut body = kind.to_vec();
        body.extend_from_slice(data);
        let mut out = (data.len() as u32).to_be_bytes().to_vec();
        out.extend_from_slice(&body);
        out.extend_from_slice(&crc32(&body).to_be_bytes());
        out
    }
    // zlib「存储」块：不依赖压缩库。
    let raw: Vec<u8> = (0..64).flat_map(|_| std::iter::once(0u8).chain((0..64).flat_map(|_| rgb))).collect();
    let mut z = vec![0x78, 0x01, 0x01];
    z.extend_from_slice(&(raw.len() as u16).to_le_bytes());
    z.extend_from_slice(&(!(raw.len() as u16)).to_le_bytes());
    z.extend_from_slice(&raw);
    let (mut a, mut b) = (1u32, 0u32);
    for byte in &raw {
        a = (a + *byte as u32) % 65521;
        b = (b + a) % 65521;
    }
    z.extend_from_slice(&((b << 16) | a).to_be_bytes());
    let mut png = b"\x89PNG\r\n\x1a\n".to_vec();
    png.extend(chunk(b"IHDR", &[0, 0, 0, 64, 0, 0, 0, 64, 8, 2, 0, 0, 0]));
    png.extend(chunk(b"IDAT", &z));
    png.extend(chunk(b"IEND", &[]));
    png
}

/// 十万条链接配十万张图片也要在可接受的时间内完成（按序号一次哈希查找，不能退化成逐条线性扫描）。
#[test]
fn a_hundred_thousand_links_with_a_hundred_thousand_images_stay_fast() {
    use super::images::ImageFile;
    use super::xianyu::build_xianyu_export_with_images;
    let n = 100_000;
    let images: Vec<ImageFile> = (0..n)
        .map(|i| ImageFile { file_name: format!("{i}/0.jpg"), folder: i as u32, number: 0, ext: "jpg".into(), size: 10 })
        .collect();
    let links: Vec<_> = (0..n).map(|i| link(&format!("资源 {i}"), &format!("https://x/{i}"), Some("c"))).collect();
    let started = std::time::Instant::now();
    let result = build_xianyu_export_with_images(&links, &options(XianyuTarget::ProductTemplate), Some(&images)).unwrap();
    assert!(started.elapsed().as_secs() < 30, "导出十万条用了 {:?}", started.elapsed());
    assert_eq!(result.exported, n);
    // 每个 CSV 最多 300 行
    assert_eq!(result.files.len(), n.div_ceil(300));
    // 要拆成多个文件时不自动匹配图片：不打包
    assert!(result.files.iter().all(|f| f.archive.is_none()));
}

#[test]
fn image_column_is_prefilled_from_the_config_before_any_image_exists() {
    // 导出时图片还没准备：没有图片文件夹、没有图片网址，也要按配置把文件名写进图片列，让用户对着表格准备。
    let links = vec![link("甲", "https://x/1", None), link("乙", "https://x/2", None)];
    let mut opts = options(XianyuTarget::ProductTemplate);
        // 默认每个商品用 0 和 1 两张图，路径是 行号/编号.jpg
    let by_default = crate::export::xianyu::build_xianyu_export(&links, &opts).unwrap();
    assert!(by_default.files[0].content.contains("\"2/0.jpg;2/1.jpg\"") && by_default.files[0].content.contains("\"3/0.jpg;3/1.jpg\""), "{}", by_default.files[0].content);
    opts.image_numbers = Some("0,2".into());
    let result = crate::export::xianyu::build_xianyu_export(&links, &opts).unwrap();
    let content = &result.files[0].content;
    assert!(content.contains("\"2/0.jpg;2/2.jpg\"") && content.contains("\"3/0.jpg;3/2.jpg\""), "{content}");
    assert!(result.files[0].archive.is_none());
    assert!(result.warnings.iter().any(|w| w.contains("预填") && w.contains("0,2")), "{:?}", result.warnings);
    // 空文件夹同样预填；填了公共图片网址时不预填
    let empty = folder("empty");
    let from_dir = build_export_from_dir(&links, &opts, empty.to_str().unwrap()).unwrap();
    assert_eq!(from_dir.files[0].content, *content);
    opts.image_url = Some("https://img/a.jpg".into());
    let with_url = crate::export::xianyu::build_xianyu_export(&links, &opts).unwrap();
    assert!(with_url.files[0].content.contains("\"https://img/a.jpg\"") && !with_url.files[0].content.contains("2/0.jpg"));
}

#[test]
fn partial_and_full_matches_decide_which_warnings_appear() {
    let mut opts = options(XianyuTarget::ProductTemplate);
    opts.image_numbers = Some("0,1".into());
    let links = vec![link("甲", "https://x/1", None), link("乙", "https://x/2", None)];
    // 每个商品的每个编号都找到了：图片都在压缩包里，不再提示用户自己准备
    let full = folder("full");
    for rel in ["2/0.jpg", "2/1.jpg", "3/0.jpg", "3/1.jpg"] {
        put(&full, rel, b"x");
    }
    let result = build_export_from_dir(&links, &opts, full.to_str().unwrap()).unwrap();
    assert!(result.warnings.iter().all(|w| !w.contains("预填") && !w.contains("部分编号")), "{:?}", result.warnings);
    assert_contract(&full, &result);
    // 乙只有编号 0：缺的文件名仍预填，并提示补图
    let part = folder("part");
    for rel in ["2/0.jpg", "2/1.jpg", "3/0.jpg"] {
        put(&part, rel, b"x");
    }
    let result = build_export_from_dir(&links, &opts, part.to_str().unwrap()).unwrap();
    assert!(result.files[0].content.contains("\"3/0.jpg;3/1.jpg\""));
    assert_eq!(result.files[0].archive.as_ref().unwrap().entries.len(), 3);
    assert!(result.warnings.iter().any(|w| w.contains("1 个商品只找到了部分编号") && w.contains("3（乙）")), "{:?}", result.warnings);
    assert!(result.warnings.iter().any(|w| w.contains("预填")));
    assert_contract(&part, &result);
    // 填了公共网址：只放找到的图，缺的不预填，也不提示
    opts.image_url = Some("https://img/a.jpg".into());
    let result = build_export_from_dir(&links, &opts, part.to_str().unwrap()).unwrap();
    assert!(result.files[0].content.contains("\"3/0.jpg\"") && !result.files[0].content.contains("3/1.jpg"));
    assert!(result.warnings.iter().all(|w| !w.starts_with("图片列已按")));
    // 缺的编号不会预填，但要告诉用户这个商品的图比别的少
    assert!(result.warnings.iter().any(|w| w.contains("1 个商品只找到了部分编号") && w.contains("不会预填") && w.contains("3（乙）")), "{:?}", result.warnings);
    // 卡密组：残留的错误图片编号不影响导出
    let mut card = options(XianyuTarget::CardBatch);
    card.image_numbers = Some("甲".into());
    assert!(crate::export::xianyu::build_xianyu_export(&links, &card).is_ok());
}
