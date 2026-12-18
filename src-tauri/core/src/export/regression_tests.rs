//! 导出到闲鱼助手的回归测试：锁定闲鱼助手实际依赖的文件格式（逐字节），以及图片列的预填路径写法。
//!
//! 闲鱼助手一侧的约束（来自其导入代码）：
//! - 表头不能加引号（BOM 后紧跟引号会让 Go 的 CSV 解析器认不出第一列）；
//! - 图片列的相对路径不能以 `/` 开头、不能含 `..`，且必须真的在用户上传的压缩包里；
//! - 压缩包不超过 200 MiB / 500 个文件，每行最多 9 张图片，单张不超过 10 MiB。
//!
//! 导出时用户还没有图片、也没法预知商品顺序，所以图片列只按配置预填 `<行号>/<编号>.jpg`，不读也不打包任何图片。
//! 最后一个测试会把一份固定的样例写到临时目录，`scripts/gate/xianyu-import.sh` 用它去真实导入一个一次性的闲鱼助手实例。

use std::fs;

use super::xianyu::{build_xianyu_export, ExportLink, XianyuExportOptions, XianyuExportResult, XianyuTarget};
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
        price: Some("9.9".into()),
        stock: Some(5),
        delivery_template_id: Some("7".into()),
        image_numbers: Some("0,1".into()),
        account_id: Some("acc-1".into()),
        file_stem: Some("fixture".into()),
        ..Default::default()
    }
}

/// 每个 CSV 引用的图片数不超过上限（照表打包后能整包导入）。
fn assert_image_budget(result: &XianyuExportResult) {
    for file in &result.files {
        let images = file.content.matches(".jpg").count();
        assert!(images <= super::xianyu::MAX_IMAGES_PER_FILE, "{}：{images} 张图片", file.file_name);
    }
}

/// 每个 CSV 都要满足的约定：BOM、CRLF、表头不加引号；图片列的路径合法，且第 n 行（表头是第 1 行）的路径是 `n/<编号>.jpg`。
fn assert_contract(result: &XianyuExportResult) {
    assert_image_budget(result);
    for file in &result.files {
        assert!(file.content.starts_with('\u{feff}'), "{}：缺少 BOM", file.file_name);
        assert!(file.content.ends_with("\r\n"), "{}：行尾不是 CRLF", file.file_name);
        let body = file.content.trim_start_matches('\u{feff}');
        let header = body.lines().next().unwrap();
        assert!(!header.contains('"'), "{}：表头不能加引号：{header}", file.file_name);
        let Some(image_col) = header.split(',').position(|c| c == "图片") else { continue };
        for (offset, line) in body.split("\r\n").skip(1).filter(|l| !l.is_empty()).enumerate() {
            let cell = line.split("\",\"").nth(image_col).unwrap().trim_matches('"');
            if cell.is_empty() || cell.starts_with("http") {
                continue;
            }
            // 多张图片用英文分号隔开；文件夹号就是这一行在本文件里的行号（表头是第 1 行）
            for path in cell.split(';') {
                assert!(!path.starts_with('/') && !path.contains(".."), "{}：路径不合法 {path}", file.file_name);
                let (folder, name) = path.split_once('/').expect("路径应是 行号/编号.jpg");
                assert_eq!(folder, (offset + 2).to_string(), "{}：{path} 的行号与所在行不一致", file.file_name);
                assert!(name.strip_suffix(".jpg").is_some_and(|n| n.parse::<u32>().is_ok()), "{}：{path}", file.file_name);
            }
        }
    }
}

#[test]
fn product_template_is_byte_exact_with_one_folder_per_product() {
    let links = vec![
        link("资源A", "https://pan.quark.cn/s/a", Some("x1")),
        link("资源B", "https://pan.quark.cn/s/b", None),
        link("资源C", "https://pan.quark.cn/s/c", Some("x3")),
    ];
    let result = build_xianyu_export(&links, &options(XianyuTarget::ProductTemplate)).unwrap();
    assert_eq!(result.files.len(), 1);
    // 用户选了每个商品两张图（0,1）；文件夹号就是商品在 CSV 里的行号（表头是第 1 行，第一个商品是第 2 行）
    let expected = "\u{feff}模板名称,标题,描述,价格,库存,邮费模式,图片,付款发货启用,付款发货内容,变量.link,变量.code\r\n\
\"资源A\",\"资源A\",\"\",\"9.9\",\"5\",\"none\",\"2/0.jpg;2/1.jpg\",\"是\",\"T7\",\"https://pan.quark.cn/s/a\",\"x1\"\r\n\
\"资源B\",\"资源B\",\"\",\"9.9\",\"5\",\"none\",\"3/0.jpg;3/1.jpg\",\"是\",\"T7\",\"https://pan.quark.cn/s/b\",\"\"\r\n\
\"资源C\",\"资源C\",\"\",\"9.9\",\"5\",\"none\",\"4/0.jpg;4/1.jpg\",\"是\",\"T7\",\"https://pan.quark.cn/s/c\",\"x3\"\r\n";
    assert_eq!(result.files[0].content, expected);
    assert_eq!(result.files[0].file_name, "fixture-商品模板.csv");
    // 提示里写明规则：行号文件夹、图片文件名要与表格一致
    assert!(result.warnings.iter().any(|w| w.starts_with("图片列已按每个商品 2 张图预填路径") && w.contains("2/0.jpg;2/1.jpg") && w.contains("压缩成 ZIP")), "{:?}", result.warnings);
    assert_contract(&result);
}

#[test]
fn image_numbers_choose_which_images_each_product_gets() {
    let links = vec![link("甲", "https://x/1", None)];
    let mut opts = options(XianyuTarget::ProductTemplate);
    for (spec, cell) in [("0", "2/0.jpg"), ("0-2", "2/0.jpg;2/1.jpg;2/2.jpg"), ("0，3、5", "2/0.jpg;2/3.jpg;2/5.jpg"), ("1,2", "2/1.jpg;2/2.jpg")] {
        opts.image_numbers = Some(spec.into());
        let result = build_xianyu_export(&links, &opts).unwrap();
        assert!(result.files[0].content.contains(&format!("\"{cell}\"")), "{spec}：{}", result.files[0].content);
        assert_contract(&result);
    }
    // 编号写错：整个导出失败并说明写法
    opts.image_numbers = Some("甲".into());
    assert!(build_xianyu_export(&links, &opts).unwrap_err().contains("写法不对"));
}

#[test]
fn listing_uses_account_column_and_the_same_image_paths() {
    let result = build_xianyu_export(&[link("a", "https://x/a", Some("c"))], &options(XianyuTarget::Listing)).unwrap();
    let content = &result.files[0].content;
    assert!(content.starts_with("\u{feff}账号ID,标题,描述,价格,库存,邮费模式,图片,"));
    assert!(content.contains("\"acc-1\",\"a\",\"\",\"9.9\",\"5\",\"none\",\"2/0.jpg;2/1.jpg\""));
    assert!(result.files[0].file_name.ends_with("批量铺货.csv"));
    assert_contract(&result);
}

#[test]
fn awkward_titles_stay_safe_and_image_paths_follow_the_row_not_the_title() {
    let links = vec![link("a/b", "https://x/1", None), link("=cmd", "https://x/2", None), link("换行\n标题", "https://x/3", None)];
    let result = build_xianyu_export(&links, &options(XianyuTarget::ProductTemplate)).unwrap();
    let content = &result.files[0].content;
    // 公式注入：以 = 开头的单元格加 ' 前缀；图片列仍是安全的相对路径，与标题里的字符无关
    assert!(content.contains("\"'=cmd\""));
    assert!(content.contains("\"2/0.jpg;2/1.jpg\"") && content.contains("\"3/0.jpg;3/1.jpg\"") && content.contains("\"4/0.jpg;4/1.jpg\""));
    // 含换行的标题留在引号里，不会拆成两行数据（它所在的行仍是第 4 行）
    assert!(content.contains("\"换行\n标题\""));
}

#[test]
fn large_exports_split_into_files_that_each_restart_at_line_two() {
    let links: Vec<_> = (0..310).map(|n| link(&format!("t{n}"), &format!("https://x/{n}"), Some("c"))).collect();
    let result = build_xianyu_export(&links, &options(XianyuTarget::ProductTemplate)).unwrap();
    assert_eq!(result.files.iter().map(|f| f.rows).collect::<Vec<_>>(), vec![120, 120, 70]);
    assert_eq!(result.files[1].file_name, "fixture-商品模板-2.csv");
    // 每个文件各自从第 2 行开始：用户打开哪个文件，就对着哪个文件的行号准备图片
    let first = result.files[0].content.lines().nth(1).unwrap();
    let last_of_first = result.files[0].content.lines().last().unwrap();
    let first_of_second = result.files[1].content.trim_start_matches('\u{feff}').lines().nth(1).unwrap().to_string();
    assert!(first.contains("\"2/0.jpg;2/1.jpg\"") && last_of_first.contains("\"121/0.jpg;121/1.jpg\""), "{first} / {last_of_first}");
    assert!(first_of_second.contains("\"2/0.jpg;2/1.jpg\""), "{first_of_second}");
    assert_contract(&result);
}

#[test]
fn public_image_url_replaces_the_prefilled_paths() {
    let mut opts = options(XianyuTarget::ProductTemplate);
    opts.image_url = Some("https://img.example/default.jpg".into());
    let result = build_xianyu_export(&[link("a", "https://x/a", None), link("b", "https://x/b", None)], &opts).unwrap();
    let content = &result.files[0].content;
    assert_eq!(content.matches("\"https://img.example/default.jpg\"").count(), 2);
    assert!(!content.contains("/0.jpg") && result.warnings.iter().all(|w| !w.starts_with("图片列已按")), "{:?}", result.warnings);
    assert_contract(&result);
}

#[test]
fn card_batch_has_no_image_column_and_ignores_image_numbers() {
    let mut opts = options(XianyuTarget::CardBatch);
    opts.image_numbers = Some("甲".into());
    let result = build_xianyu_export(&[link("a", "https://x/a", Some("c"))], &opts).unwrap();
    assert!(!result.files[0].content.contains(".jpg") && result.warnings.iter().all(|w| !w.contains("图片")));
    assert_contract(&result);
}

/// 固定样例：`scripts/gate/xianyu-import.sh` 把它导入真实的闲鱼助手实例。
/// 写出 `template.csv`，以及前两个商品的图片（`pics/<行号>/<编号>.jpg`，按 CSV 里的路径放）；第三个商品故意不备图。
#[test]
fn write_import_fixture_for_the_helper_gate() {
    let out = std::env::temp_dir().join("ydisks-xianyu-fixture");
    let _ = fs::remove_dir_all(&out);
    let pics = out.join("pics");
    let links = vec![
        link("Python 入门课", "https://pan.quark.cn/s/aaa", Some("ab12")),
        link("设计素材合集", "https://pan.quark.cn/s/bbb", Some("cd34")),
        link("没有图的资源", "https://pan.quark.cn/s/ccc", Some("ef56")),
    ];
    let mut opts = options(XianyuTarget::ProductTemplate);
    opts.delivery_template_id = None;
    let result = build_xianyu_export(&links, &opts).unwrap();
    assert_contract(&result);
    fs::create_dir_all(&out).unwrap();
    fs::write(out.join("template.csv"), result.files[0].content.as_bytes()).unwrap();
    // 按 CSV 里预填的路径把图片放好：用户导出后就是这样对着表格准备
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

/// 十万条链接也要在可接受的时间内完成。
#[test]
fn a_hundred_thousand_links_stay_fast() {
    let n = 100_000;
    let links: Vec<_> = (0..n).map(|i| link(&format!("资源 {i}"), &format!("https://x/{i}"), Some("c"))).collect();
    let started = std::time::Instant::now();
    let result = build_xianyu_export(&links, &options(XianyuTarget::ProductTemplate)).unwrap();
    assert!(started.elapsed().as_secs() < 30, "导出十万条用了 {:?}", started.elapsed());
    assert_eq!(result.exported, n);
    // 每个商品 2 张图：每个 CSV 最多 240 张图，即 120 行
    assert_eq!(result.files.len(), n.div_ceil(120));
}
