//! 导出到闲鱼助手的回归测试：锁定闲鱼助手实际依赖的文件格式（逐字节），以及图片列的预填路径写法。
//!
//! 闲鱼助手一侧的约束（来自其导入代码）：
//! - 表头不能加引号（BOM 后紧跟引号会让 Go 的 CSV 解析器认不出第一列）；
//! - 图片列的相对路径不能以 `/` 开头、不能含 `..`，且必须真的在用户上传的压缩包里；
//! - 压缩包不超过 200 MiB / 500 个文件，每行最多 9 张图片，单张不超过 10 MiB。
//!
//! 商品的标题、价格、图片由用户在编辑器里填好；图片列写 `<行号>/<序号>.<扩展名>`，打包时按同样路径放进 ZIP。
//! 最后一个测试会把一份固定的样例写到临时目录，`scripts/gate/xianyu-import.sh` 用它去真实导入一个一次性的闲鱼助手实例。

use std::fs;

use super::xianyu::{build_product_csv, build_xianyu_export, EditedProduct, ExportLink, XianyuExportOptions, XianyuExportResult, XianyuTarget};
use crate::types::Provider;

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
        delivery_template_id: Some("7".into()),
        account_id: Some("acc-1".into()),
        file_stem: Some("fixture".into()),
        ..Default::default()
    }
}

fn product(title: &str, url: &str, code: Option<&str>) -> (EditedProduct, Vec<String>) {
    let edited = EditedProduct {
        link: link(title, url, code),
        title: title.into(),
        description: String::new(),
        price: "9.9".into(),
        stock: Some(5),
    };
    (edited, vec!["jpg".into(), "jpg".into()])
}

/// 每个 CSV 都要满足的约定：BOM、CRLF、表头不加引号；图片列的路径合法，且第 n 行（表头是第 1 行）的路径是 `n/<序号>.jpg`。
fn assert_contract(result: &XianyuExportResult) {
    for file in &result.files {
        assert!(file.content.starts_with('\u{feff}'), "{}：缺少 BOM", file.file_name);
        assert!(file.content.ends_with("\r\n"), "{}：行尾不是 CRLF", file.file_name);
        let body = file.content.trim_start_matches('\u{feff}');
        let header = body.lines().next().unwrap();
        assert!(!header.contains('"'), "{}：表头不能加引号：{header}", file.file_name);
        let Some(image_col) = header.split(',').position(|c| c == "图片") else { continue };
        for (offset, line) in body.split("\r\n").skip(1).filter(|l| !l.is_empty()).enumerate() {
            let cell = line.split("\",\"").nth(image_col).unwrap().trim_matches('"');
            for path in cell.split(';') {
                assert!(!path.starts_with('/') && !path.contains(".."), "{}：路径不合法 {path}", file.file_name);
                let (folder, name) = path.split_once('/').expect("路径应是 行号/序号.jpg");
                assert_eq!(folder, (offset + 2).to_string(), "{}：{path} 的行号与所在行不一致", file.file_name);
                assert!(name.strip_suffix(".jpg").is_some_and(|n| n.parse::<u32>().is_ok()), "{}：{path}", file.file_name);
            }
        }
    }
}

#[test]
fn awkward_titles_stay_safe_and_image_paths_follow_the_row_not_the_title() {
    let products = vec![product("a/b", "https://x/1", None), product("=cmd", "https://x/2", None), product("换行\n标题", "https://x/3", None)];
    let result = build_product_csv(&products, &options(XianyuTarget::ProductTemplate)).unwrap();
    let content = &result.files[0].content;
    // 公式注入：以 = 开头的单元格加 ' 前缀；图片列仍是安全的相对路径，与标题里的字符无关
    assert!(content.contains("\" =cmd\""));
    assert!(content.contains("\"2/0.jpg;2/1.jpg\"") && content.contains("\"3/0.jpg;3/1.jpg\"") && content.contains("\"4/0.jpg;4/1.jpg\""));
    // 含换行的标题留在引号里，不会拆成两行数据（它所在的行仍是第 4 行）
    assert!(content.contains("\"换行\n标题\""));
}

#[test]
fn listing_and_card_batch_keep_the_csv_contract() {
    let listing = build_product_csv(&[product("a", "https://x/a", Some("c"))], &options(XianyuTarget::Listing)).unwrap();
    assert!(listing.files[0].content.starts_with("\u{feff}账号ID,标题,描述,价格,库存,邮费模式,图片,"));
    assert_contract(&listing);
    let card = build_xianyu_export(&[link("a", "https://x/a", Some("c"))], &options(XianyuTarget::CardBatch)).unwrap();
    assert!(!card.files[0].content.contains(".jpg"));
    assert_contract(&card);
}

/// 固定样例：`scripts/gate/xianyu-import.sh` 把它导入真实的闲鱼助手实例。
/// 写出 `template.csv`，以及前两个商品的图片（`pics/<行号>/<编号>.jpg`，按 CSV 里的路径放）；第三个商品故意不备图。
#[test]
fn write_import_fixture_for_the_helper_gate() {
    let out = std::env::temp_dir().join("ydisks-xianyu-fixture");
    let _ = fs::remove_dir_all(&out);
    let pics = out.join("pics");
    let products = vec![
        product("Python 入门课", "https://pan.quark.cn/s/aaa", Some("ab12")),
        product("设计素材合集", "https://pan.quark.cn/s/bbb", Some("cd34")),
        product("没有图的资源", "https://pan.quark.cn/s/ccc", Some("ef56")),
    ];
    let mut products = products;
    // 以公式字符开头的介绍：脚本核对导入后与原文一致
    products[0].0.description = "- 自动发货\n- 永久有效".into();
    let mut opts = options(XianyuTarget::ProductTemplate);
    opts.delivery_template_id = None;
    let result = build_product_csv(&products, &opts).unwrap();
    assert_contract(&result);
    fs::create_dir_all(&out).unwrap();
    fs::write(out.join("template.csv"), result.files[0].content.as_bytes()).unwrap();
    // 图片按 CSV 里的路径放好（与打包导出写进 ZIP 的路径一致）
    for (path, rgb) in [("2/0.jpg", [200u8, 30, 30]), ("2/1.jpg", [200, 200, 30]), ("3/0.jpg", [30, 30, 200]), ("3/1.jpg", [30, 200, 30])] {
        assert!(result.files[0].content.contains(path), "{path}");
        let file = pics.join(path);
        fs::create_dir_all(file.parent().unwrap()).unwrap();
        fs::write(file, tiny_png(rgb)).unwrap();
    }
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

/// 卡密组一次导出十万条也要在可接受的时间内完成。
#[test]
fn a_hundred_thousand_links_stay_fast() {
    let n = 100_000;
    let links: Vec<_> = (0..n).map(|i| link(&format!("资源 {i}"), &format!("https://x/{i}"), Some("c"))).collect();
    let started = std::time::Instant::now();
    let result = build_xianyu_export(&links, &options(XianyuTarget::CardBatch)).unwrap();
    assert!(started.elapsed().as_secs() < 30, "导出十万条用了 {:?}", started.elapsed());
    assert_eq!(result.exported, n);
    assert_eq!(result.files.len(), n.div_ceil(200));
}
