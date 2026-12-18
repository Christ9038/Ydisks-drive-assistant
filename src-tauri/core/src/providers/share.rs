//! 统一的分享读取与创建：链接检测读取他人分享的根目录，批量分享用自己网盘里的文件创建新分享。
//!
//! 全部复用转存流程里已验证的接口（夸克 `sharepage/token+detail`、百度 `share/verify+wxlist/list`、
//! 迅雷 `drive/v1/share`；建分享分别为夸克 `share`、百度 `share/pset`、迅雷 `drive/v1/share`）。

use serde_json::Value;

use crate::error::{backend_error, BackendClientError};
use crate::http::client::{
    as_string, extract_query_param, generated_passcode, json_scalar_to_string,
};
use crate::providers::baidu::{baidu_create_share, baidu_get_bdstoken, baidu_read_share};
use crate::providers::quark::{
    extract_quark_pwd_id, quark_create_share, quark_get_stoken, quark_share_items,
};
use crate::providers::xunlei::{
    extract_xunlei_share_id, normalize_xunlei_credential, xunlei_browse_share, xunlei_create_share,
};
use crate::types::{Provider, ProviderFileEntry, ShareInspection};

/// 读取分享链接的根目录内容。失效、需要提取码、提取码错误等情况以平台错误返回，由调用方分类。
pub async fn inspect_share(
    provider: Provider,
    credential: &str,
    source_url: &str,
) -> Result<ShareInspection, BackendClientError> {
    let entries = match provider {
        Provider::Quark => {
            let pwd_id = extract_quark_pwd_id(source_url)
                .ok_or_else(|| backend_error("quark_parse", -3, "无法识别夸克分享链接"))?;
            let passcode = extract_query_param(source_url, "pwd").unwrap_or_default();
            let stoken = quark_get_stoken(credential, &pwd_id, &passcode).await?;
            quark_entries(&quark_share_items(credential, &pwd_id, &stoken).await?)
        }
        Provider::Baidu => {
            baidu_entries(&baidu_read_share(credential, source_url).await?.file_list)
        }
        Provider::Xunlei => {
            let mut credential = normalize_xunlei_credential(credential)?;
            let share_id = extract_xunlei_share_id(source_url)
                .ok_or_else(|| backend_error("xunlei_parse", -3, "无法识别迅雷分享链接"))?;
            let pass_code = extract_query_param(source_url, "pwd").unwrap_or_default();
            let browse = xunlei_browse_share(&mut credential, &share_id, &pass_code).await?;
            if let Some(error) = xunlei_ended_share_error(&browse) {
                return Err(error);
            }
            // 没有 files 数组说明响应异常，不能当成“空分享”（链接检测会误报有效）。
            if browse.get("files").and_then(serde_json::Value::as_array).is_none() {
                return Err(backend_error("xunlei_share", -4, "迅雷分享接口未返回文件列表，请稍后重试"));
            }
            xunlei_entries(&browse)
        }
        Provider::Unknown => return Err(backend_error("provider", -3, "不支持的网盘平台")),
    };
    let title = entries
        .first()
        .map(|entry| entry.name.clone())
        .unwrap_or_default();
    Ok(ShareInspection {
        provider,
        title,
        entries,
    })
}

/// 迅雷对已取消 / 已过期的分享不报错，而是正常返回空文件列表，状态写在 `share_status`
/// （`DELETED` = 分享已删除，`EXPIRED` = 分享已过期，文案在 `share_status_text`）。
/// 不识别的话会被当成“分享里没有文件”，所以在这里转成明确的错误。
fn xunlei_ended_share_error(browse: &serde_json::Value) -> Option<BackendClientError> {
    let status = browse.get("share_status").and_then(serde_json::Value::as_str).unwrap_or_default();
    let fallback = match status {
        "DELETED" => "分享已删除",
        "EXPIRED" => "分享已过期",
        _ => return None,
    };
    let text = browse.get("share_status_text").and_then(serde_json::Value::as_str).unwrap_or_default();
    Some(backend_error("xunlei_share", -4, if text.is_empty() { fallback } else { text }))
}

/// 用自己网盘里已有的文件创建永久分享（平台随机提取码），返回带提取码的分享链接。
/// `file_ids` 为 [`ProviderFileEntry::id`]；`title` 仅夸克使用。
pub async fn create_share(
    provider: Provider,
    credential: &str,
    file_ids: &[String],
    title: &str,
) -> Result<String, BackendClientError> {
    if file_ids.is_empty() {
        return Err(backend_error("share_create", -3, "请至少选择一个文件"));
    }
    match provider {
        Provider::Quark => quark_create_share(credential, file_ids, title).await,
        Provider::Baidu => {
            if credential.trim().is_empty() {
                return Err(backend_error(
                    "baidu_auth",
                    1001,
                    "百度账号缺少 Cookie，请先重新登录",
                ));
            }
            let cookie = credential.trim();
            let bdstoken = baidu_get_bdstoken(cookie).await?;
            baidu_create_share(cookie, &bdstoken, file_ids, &generated_passcode()).await
        }
        Provider::Xunlei => {
            let mut credential = normalize_xunlei_credential(credential)?;
            xunlei_create_share(&mut credential, file_ids).await
        }
        Provider::Unknown => Err(backend_error("provider", -3, "不支持的网盘平台")),
    }
}

/// 把夸克条目（`fid` / `file_name` / `dir` / `size`）转换为统一结构，缺 ID 或文件名的条目丢弃。
pub(crate) fn quark_entries(items: &[Value]) -> Vec<ProviderFileEntry> {
    items
        .iter()
        .filter_map(|item| {
            entry(
                as_string(item.get("fid")),
                as_string(item.get("file_name")),
                item.get("dir").and_then(Value::as_bool).unwrap_or_default(),
                item.get("size"),
                modified_at(item.get("updated_at")),
            )
        })
        .collect()
}

/// 把百度条目（`fs_id` / `server_filename` 或 `filename` / `isdir` / `size`）转换为统一结构。
pub(crate) fn baidu_entries(items: &[Value]) -> Vec<ProviderFileEntry> {
    items
        .iter()
        .filter_map(|item| {
            let name = as_string(item.get("server_filename"));
            let name = if name.is_empty() {
                as_string(item.get("filename"))
            } else {
                name
            };
            entry(
                json_scalar_to_string(item.get("fs_id")),
                name,
                json_scalar_to_string(item.get("isdir")) == "1",
                item.get("size"),
                modified_at(item.get("server_mtime")),
            )
        })
        .collect()
}

/// 把迅雷接口数据里的 `files`（`id` / `name` / `kind` / `size`）转换为统一结构。
pub(crate) fn xunlei_entries(data: &Value) -> Vec<ProviderFileEntry> {
    data.get("files")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|item| {
            entry(
                as_string(item.get("id")),
                as_string(item.get("name")),
                as_string(item.get("kind")) == "drive#folder",
                item.get("size"),
                modified_at(item.get("modified_time")),
            )
        })
        .collect()
}

/// 组装统一条目；ID 或文件名为空时返回 `None`。`size` 兼容数字与数字字符串，文件夹恒为 0。
fn entry(
    id: String,
    name: String,
    is_dir: bool,
    size: Option<&Value>,
    modified_at: Option<i64>,
) -> Option<ProviderFileEntry> {
    if id.is_empty() || name.is_empty() {
        return None;
    }
    let size = if is_dir {
        0
    } else {
        json_scalar_to_string(size)
            .parse::<u64>()
            .unwrap_or_default()
    };
    Some(ProviderFileEntry {
        id,
        name,
        is_dir,
        size,
        folder_ref: None,
        modified_at,
    })
}

/// 把平台的修改时间统一为 Unix 秒：数字（或数字字符串）超过 1e11 视为毫秒，否则为秒；
/// 字符串走 RFC 3339（迅雷）。0 / 负数 / 无法解析一律视为未知。
pub(crate) fn modified_at(value: Option<&Value>) -> Option<i64> {
    let value = value?;
    let numeric = value.as_i64().or_else(|| {
        value
            .as_str()
            .and_then(|text| text.trim().parse::<i64>().ok())
    });
    let seconds = match numeric {
        Some(number) if number > 100_000_000_000 => number / 1000,
        Some(number) => number,
        None => chrono::DateTime::parse_from_rfc3339(value.as_str()?.trim())
            .ok()?
            .timestamp(),
    };
    (seconds > 0).then_some(seconds)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn xunlei_deleted_and_expired_shares_are_errors_not_empty_lists() {
        let deleted = xunlei_ended_share_error(&serde_json::json!({"share_status": "DELETED", "share_status_text": "分享已删除", "files": []})).unwrap();
        assert_eq!(("xunlei_share", "分享已删除"), (deleted.stage.as_str(), deleted.message.as_str()));
        let expired = xunlei_ended_share_error(&serde_json::json!({"share_status": "EXPIRED"})).unwrap();
        assert_eq!("分享已过期", expired.message);
        assert!(xunlei_ended_share_error(&serde_json::json!({"share_status": "OK", "files": []})).is_none());
        assert!(xunlei_ended_share_error(&serde_json::json!({})).is_none());
    }
    use pretty_assertions::assert_eq;
    use serde_json::json;

    fn file(id: &str, name: &str, size: u64) -> ProviderFileEntry {
        ProviderFileEntry {
            id: id.into(),
            name: name.into(),
            is_dir: false,
            size,
            folder_ref: None,
            modified_at: None,
        }
    }

    fn dir(id: &str, name: &str) -> ProviderFileEntry {
        ProviderFileEntry {
            id: id.into(),
            name: name.into(),
            is_dir: true,
            size: 0,
            folder_ref: None,
            modified_at: None,
        }
    }

    #[test]
    fn quark_entries_should_map_files_and_dirs_and_skip_incomplete_items() {
        let items = vec![
            json!({"fid": "f1", "file_name": "a.mp4", "dir": false, "size": 1024}),
            json!({"fid": "d1", "file_name": "合集", "dir": true, "size": 99}),
            json!({"fid": "", "file_name": "no-id"}),
            json!({"fid": "f2"}),
        ];
        assert_eq!(
            vec![file("f1", "a.mp4", 1024), dir("d1", "合集")],
            quark_entries(&items)
        );
    }

    #[test]
    fn baidu_entries_should_accept_numeric_ids_and_filename_fallback() {
        let items = vec![
            json!({"fs_id": 123456789012_u64, "server_filename": "a.pdf", "isdir": 0, "size": 2048}),
            json!({"fs_id": "42", "filename": "资料", "isdir": "1"}),
            json!({"server_filename": "no-id"}),
        ];
        assert_eq!(
            vec![file("123456789012", "a.pdf", 2048), dir("42", "资料")],
            baidu_entries(&items)
        );
    }

    #[test]
    fn xunlei_entries_should_read_files_array_and_string_sizes() {
        let data = json!({"files": [
            {"id": "x1", "name": "b.zip", "kind": "drive#file", "size": "4096"},
            {"id": "x2", "name": "目录", "kind": "drive#folder", "size": "0"},
            {"id": "x3", "name": "坏大小", "kind": "drive#file", "size": "n/a"},
        ]});
        assert_eq!(
            vec![
                file("x1", "b.zip", 4096),
                dir("x2", "目录"),
                file("x3", "坏大小", 0)
            ],
            xunlei_entries(&data)
        );
        assert!(xunlei_entries(&json!({"error": "x"})).is_empty());
    }

    /// 只读 live 测试：读取 `YDISKS_LIVE_<平台>_SHARE_URL` 指定的分享（不转存、不建分享）。
    /// 运行：`YDISKS_LIVE_QUARK_SHARE_URL=... cargo test -p ydisks-core -- --ignored live_inspect_share`。
    #[test]
    #[cfg(feature = "live-tests")]
    #[ignore]
    fn live_inspect_share_should_read_configured_shares() {
        let runtime = tokio::runtime::Runtime::new().expect("runtime");
        for (key, provider) in [
            ("quark", Provider::Quark),
            ("baidu", Provider::Baidu),
            ("xunlei", Provider::Xunlei),
        ] {
            let Ok(url) = std::env::var(format!("YDISKS_LIVE_{}_SHARE_URL", key.to_uppercase()))
            else {
                eprintln!("跳过 {key}：未设置分享链接");
                continue;
            };
            let Some(credential) = crate::db::testdb::read_connected_credential(key) else {
                eprintln!("跳过 {key}：本机没有已登录账号");
                continue;
            };
            let inspection = runtime
                .block_on(inspect_share(provider, &credential, &url))
                .unwrap_or_else(|error| panic!("{key} 读取分享失败：{error:?}"));
            eprintln!(
                "{key} 分享「{}」{} 项",
                inspection.title,
                inspection.entries.len()
            );
            assert!(!inspection.entries.is_empty());
        }
    }

    #[test]
    fn create_share_should_reject_empty_selection_and_unknown_provider() {
        let runtime = tokio::runtime::Runtime::new().expect("runtime");
        let err = runtime
            .block_on(create_share(Provider::Quark, "c", &[], "t"))
            .unwrap_err();
        assert_eq!("share_create", err.stage);
        let err = runtime
            .block_on(create_share(Provider::Unknown, "c", &["1".into()], "t"))
            .unwrap_err();
        assert_eq!("provider", err.stage);
        let err = runtime
            .block_on(create_share(Provider::Baidu, " ", &["1".into()], "t"))
            .unwrap_err();
        assert_eq!("baidu_auth", err.stage);
        let err = runtime
            .block_on(inspect_share(Provider::Unknown, "c", "https://x"))
            .unwrap_err();
        assert_eq!("provider", err.stage);
    }

    #[test]
    fn modified_at_should_normalise_each_platform_format() {
        // 夸克：毫秒
        assert_eq!(
            Some(1_700_000_000),
            modified_at(Some(&json!(1_700_000_000_123_i64)))
        );
        // 百度：秒（数字或字符串）
        assert_eq!(
            Some(1_700_000_000),
            modified_at(Some(&json!(1_700_000_000)))
        );
        assert_eq!(Some(1_700_000_000), modified_at(Some(&json!("1700000000"))));
        // 迅雷：RFC 3339
        assert_eq!(
            Some(1_700_000_000),
            modified_at(Some(&json!("2023-11-14T22:13:20.000+00:00")))
        );
        // 未知
        assert_eq!(None, modified_at(None));
        assert_eq!(None, modified_at(Some(&json!(0))));
        assert_eq!(None, modified_at(Some(&json!("not a date"))));
    }

    #[test]
    fn entries_should_carry_modified_at() {
        let quark = quark_entries(&[
            json!({"fid": "f", "file_name": "a", "dir": false, "size": 1, "updated_at": 1_700_000_000_000_i64}),
        ]);
        assert_eq!(Some(1_700_000_000), quark[0].modified_at);
        let baidu = baidu_entries(&[
            json!({"fs_id": 1, "server_filename": "a", "isdir": 0, "size": 1, "server_mtime": 1_700_000_000}),
        ]);
        assert_eq!(Some(1_700_000_000), baidu[0].modified_at);
        let xunlei = xunlei_entries(
            &json!({"files": [{"id": "x", "name": "a", "kind": "drive#file", "size": "1", "modified_time": "2023-11-14T22:13:20Z"}]}),
        );
        assert_eq!(Some(1_700_000_000), xunlei[0].modified_at);
    }
}
