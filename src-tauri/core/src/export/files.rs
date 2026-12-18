//! 把一批导出的 CSV 一次写进一个文件夹：数据量大时会拆成很多个文件，不必逐个弹出另存为对话框。
//!
//! 本模块会写本机文件，所以**不在**可移植命令注册表里：桌面端由原生命令调用，Pro 服务形态由 Pro 先检查
//! `PRO_FS_ROOTS` 再调用。

use std::fs;
use std::io::Write;
use std::path::Path;

use super::xianyu::ExportFile;

/// 文件名只能是一个名字：不含目录分隔符和 `:`（Windows 上 `C:x.csv` 会整个替换掉目标文件夹），不是 `.` / `..`。
fn valid_file_name(name: &str) -> bool {
    !name.trim().is_empty() && !name.contains(['/', '\\', ':']) && name != "." && name != ".."
}

/// 删掉本次已经写出的文件（尽力而为：删不掉也只能如实返回原来的写入错误）。
fn remove_all(paths: &[std::path::PathBuf]) {
    for path in paths {
        let _ = fs::remove_file(path);
    }
}

/// 把一批导出文件一次写进一个文件夹。已有同名文件时整批都不写（不覆盖用户的文件）；返回写出的文件个数。
pub fn write_export_files(dir: &str, files: &[ExportFile]) -> Result<usize, String> {
    let root = Path::new(dir.trim()).canonicalize().map_err(|e| format!("无法读取保存文件夹：{e}"))?;
    if !root.is_dir() {
        return Err("保存位置不是文件夹".to_string());
    }
    let mut seen = std::collections::HashSet::new();
    for file in files {
        let name = file.file_name.as_str();
        if !valid_file_name(name) {
            return Err(format!("文件名无效：{name}"));
        }
        if !seen.insert(name) {
            return Err(format!("同一批里有重名文件：{name}"));
        }
        // symlink_metadata 不跟随链接：悬空链接也算“已有同名”，避免写到一半才失败。
        if root.join(name).symlink_metadata().is_ok() {
            return Err(format!("文件夹里已有同名文件：{name}，请换一个文件夹"));
        }
    }
    let mut created = Vec::new();
    for file in files {
        let path = root.join(&file.file_name);
        // create_new：绝不覆盖已有文件。写到一半失败（如磁盘满）时删掉本次新建的文件，方便原样重试。
        let written = fs::OpenOptions::new().write(true).create_new(true).open(&path).and_then(|mut out| {
            created.push(path.clone());
            out.write_all(file.content.as_bytes())
        });
        if let Err(e) = written {
            remove_all(&created);
            return Err(format!("写入 {} 失败：{e}", file.file_name));
        }
    }
    Ok(files.len())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    fn temp_dir() -> PathBuf {
        let dir = std::env::temp_dir().join(format!("ydisks-export-files-{}", uuid::Uuid::now_v7()));
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn file(name: &str, content: &str) -> ExportFile {
        ExportFile { file_name: name.into(), content: content.into(), rows: 1 }
    }

    #[test]
    fn writes_everything_and_never_overwrites() {
        let out = temp_dir();
        let files = vec![file("a.csv", "x"), file("b.csv", "y")];
        assert_eq!(write_export_files(out.to_str().unwrap(), &files).unwrap(), 2);
        assert_eq!(fs::read_to_string(out.join("a.csv")).unwrap(), "x");
        assert_eq!(fs::read_to_string(out.join("b.csv")).unwrap(), "y");
        // 再写一次：已有同名文件，整批拒绝，原文件不变
        let again = write_export_files(out.to_str().unwrap(), &[file("c.csv", "z"), file("a.csv", "new")]).unwrap_err();
        assert!(again.contains("已有同名文件"));
        assert!(!out.join("c.csv").exists());
        assert_eq!(fs::read_to_string(out.join("a.csv")).unwrap(), "x");
    }

    #[test]
    fn rejects_duplicate_names_in_one_batch() {
        let out = temp_dir();
        let err = write_export_files(out.to_str().unwrap(), &[file("a.csv", "1"), file("a.csv", "2")]).unwrap_err();
        assert!(err.contains("重名"));
        assert!(!out.join("a.csv").exists());
    }

    /// 目标位置是指向别处的悬空符号链接：不能顺着链接写到文件夹外面。
    #[cfg(unix)]
    #[test]
    fn does_not_write_through_a_dangling_symlink() {
        let out = temp_dir();
        let elsewhere = temp_dir().join("escaped.csv");
        std::os::unix::fs::symlink(&elsewhere, out.join("a.csv")).unwrap();
        // 整批都不写：排在前面的文件也不能落盘
        let err = write_export_files(out.to_str().unwrap(), &[file("first.csv", "1"), file("a.csv", "x")]).unwrap_err();
        assert!(err.contains("已有同名文件"), "{err}");
        assert!(!elsewhere.exists() && !out.join("first.csv").exists());
    }

    #[test]
    fn rejects_bad_names_and_bad_folders() {
        let out = temp_dir();
        for name in ["../x.csv", "a/b.csv", "a\\b.csv", "C:x.csv", "..", ".", " "] {
            assert!(write_export_files(out.to_str().unwrap(), &[file(name, "x")]).unwrap_err().contains("文件名无效"), "{name}");
        }
        assert!(write_export_files(out.join("none").to_str().unwrap(), &[]).unwrap_err().contains("无法读取保存文件夹"));
        fs::write(out.join("plain.csv"), "x").unwrap();
        assert!(write_export_files(out.join("plain.csv").to_str().unwrap(), &[]).unwrap_err().contains("不是文件夹"));
    }

    #[test]
    fn a_failed_write_removes_what_this_batch_created() {
        let out = temp_dir();
        // 文件名超过系统上限：第二个文件创建失败
        let long = format!("{}.csv", "x".repeat(300));
        let err = write_export_files(out.to_str().unwrap(), &[file("a.csv", "1"), file(&long, "2")]).unwrap_err();
        assert!(err.contains("失败") || err.contains("无法"), "{err}");
        assert!(!out.join("a.csv").exists());
    }

    #[cfg(unix)]
    #[test]
    fn reports_write_failures() {
        use std::os::unix::fs::PermissionsExt;
        let locked = temp_dir();
        fs::set_permissions(&locked, fs::Permissions::from_mode(0o555)).unwrap();
        let denied = write_export_files(locked.to_str().unwrap(), &[file("a.csv", "x")]);
        fs::set_permissions(&locked, fs::Permissions::from_mode(0o755)).unwrap();
        // root 用户（CI）不受权限限制：此时写入成功也算通过
        assert!(denied.is_err() || denied == Ok(1));
    }
}
