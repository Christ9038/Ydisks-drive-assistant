//! 统一的「自己网盘目录」列举：返回指定目录下的文件与文件夹，供重命名、广告清理、批量分享选文件使用。
//!
//! 接口与目录浏览（[`crate::providers::folders`]）相同，只是不再只保留文件夹：
//! 夸克 `file/sort`、百度 `api/list`、迅雷 `drive/v1/files`。
//!
//! 已知限制：夸克单页 500 条、百度单次 100 条（与目录浏览一致，未做翻页）；迅雷按 `next_page_token` 翻页取全。

use serde_json::Value;

use crate::error::{backend_error, BackendClientError};
use crate::http::client::{as_string, json_error_message, url_with_params};
use crate::providers::baidu::{baidu_get_bdstoken, baidu_list_files};
use crate::providers::quark::{quark_get, quark_params};
use crate::providers::share::{baidu_entries, quark_entries, xunlei_entries};
use crate::providers::xunlei::{
    normalize_xunlei_credential, xunlei_json_get, xunlei_validate_drive_access,
};
use crate::providers::{
    normalize_baidu_folder_ref, normalize_quark_folder_ref, normalize_xunlei_parent_id,
    prefixed_baidu_folder_ref, prefixed_quark_folder_ref, prefixed_xunlei_folder_ref,
};
use crate::types::{Provider, ProviderFileEntry};

/// 迅雷只列出已完成且不在回收站的条目（与目录浏览的首选过滤一致）。
const XUNLEI_COMPLETE_NOT_TRASHED: &str =
    r#"{"phase":{"eq":"PHASE_TYPE_COMPLETE"},"trashed":{"eq":false}}"#;

/// 列出自己网盘指定目录（`folder_ref` 同目录浏览的引用格式）下的文件与文件夹。
pub async fn list_entries(
    provider: Provider,
    credential: &str,
    folder_ref: &str,
) -> Result<Vec<ProviderFileEntry>, BackendClientError> {
    match provider {
        Provider::Quark => {
            let mut params = quark_params();
            params.extend([
                ("pdir_fid", normalize_quark_folder_ref(folder_ref)),
                ("_page", "1".to_string()),
                ("_size", "500".to_string()),
                ("_fetch_total", "1".to_string()),
                ("_sort", "file_type:asc,updated_at:desc".to_string()),
            ]);
            let url = url_with_params("https://drive-pc.quark.cn/1/clouddrive/file/sort", &params);
            let data = quark_get(credential, &url, "quark_files").await?;
            let items = data
                .get("list")
                .and_then(Value::as_array)
                .cloned()
                .unwrap_or_default();
            Ok(with_folder_refs(quark_entries(&items), |entry| {
                prefixed_quark_folder_ref(&entry.id)
            }))
        }
        Provider::Baidu => {
            if credential.trim().is_empty() {
                return Err(backend_error(
                    "baidu_auth",
                    1001,
                    "百度账号缺少 Cookie，请先重新登录",
                ));
            }
            let path = normalize_baidu_folder_ref(folder_ref);
            let bdstoken = baidu_get_bdstoken(credential).await?;
            let items = baidu_list_files(credential, &path, &bdstoken).await?;
            Ok(baidu_entries_with_paths(&items))
        }
        Provider::Xunlei => {
            let mut credential = normalize_xunlei_credential(credential)?;
            let api_base = xunlei_validate_drive_access(&mut credential).await?;
            let parent_id = normalize_xunlei_parent_id(folder_ref);
            let files_url = format!("{api_base}/files");
            let mut page_token = String::new();
            let mut entries = Vec::new();
            loop {
                let url = url_with_params(
                    &files_url,
                    &[
                        ("parent_id", parent_id.clone()),
                        ("page_token", page_token.clone()),
                        ("limit", "100".to_string()),
                        ("with_audit", "true".to_string()),
                        ("filters", XUNLEI_COMPLETE_NOT_TRASHED.to_string()),
                    ],
                );
                let data = xunlei_json_get(&mut credential, &url, "xunlei_files", 30).await?;
                if data.get("files").and_then(Value::as_array).is_none() {
                    return Err(backend_error(
                        "xunlei_files",
                        1002,
                        json_error_message(&data, "迅雷目录接口未返回文件列表"),
                    ));
                }
                entries.extend(xunlei_entries(&data));
                page_token = as_string(data.get("next_page_token"));
                if page_token.is_empty() {
                    break;
                }
            }
            Ok(with_folder_refs(entries, |entry| {
                prefixed_xunlei_folder_ref(&entry.id)
            }))
        }
        Provider::Unknown => Err(backend_error("provider", -3, "不支持的网盘平台")),
    }
}

/// 为文件夹条目补上可继续浏览的目录引用。
fn with_folder_refs(
    entries: Vec<ProviderFileEntry>,
    folder_ref: impl Fn(&ProviderFileEntry) -> String,
) -> Vec<ProviderFileEntry> {
    entries
        .into_iter()
        .map(|mut entry| {
            if entry.is_dir {
                entry.folder_ref = Some(folder_ref(&entry));
            }
            entry
        })
        .collect()
}

/// 删除自己网盘里的文件 / 文件夹（进回收站）。`paths` 为完整路径（百度）。
///
/// 目前只有百度已用真实账号验证；夸克、迅雷尚未验证，返回明确的「暂不支持」。
/// 百度未做过安全验证时返回 stage 为 `baidu_verify` 的错误（`details.verifyUrl`），调用方弹出验证窗口后重试同一调用。
pub async fn delete_entries(
    provider: Provider,
    credential: &str,
    paths: &[String],
) -> Result<(), BackendClientError> {
    match provider {
        Provider::Baidu => {
            if credential.trim().is_empty() {
                return Err(backend_error("baidu_auth", 1001, "百度账号缺少 Cookie，请先重新登录"));
            }
            let bdstoken = baidu_get_bdstoken(credential).await?;
            crate::providers::baidu::baidu_delete(credential, &bdstoken, paths).await
        }
        Provider::Quark | Provider::Xunlei | Provider::Unknown => Err(backend_error(
            "delete_entries",
            -3,
            "该网盘的删除接口尚未验证，暂不支持",
        )),
    }
}

/// 百度文件夹的目录引用是完整路径（`path` 字段），不是 `fs_id`，这里按原始条目逐个补齐。
fn baidu_entries_with_paths(items: &[Value]) -> Vec<ProviderFileEntry> {
    items
        .iter()
        .filter_map(|item| {
            let mut entry = baidu_entries(std::slice::from_ref(item))
                .into_iter()
                .next()?;
            if entry.is_dir {
                let path = as_string(item.get("path"));
                if !path.is_empty() {
                    entry.folder_ref = Some(prefixed_baidu_folder_ref(&path));
                }
            }
            Some(entry)
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use pretty_assertions::assert_eq;
    use serde_json::json;

    #[test]
    fn with_folder_refs_should_only_fill_directories() {
        let entries = quark_entries(&[
            json!({"fid": "d1", "file_name": "目录", "dir": true}),
            json!({"fid": "f1", "file_name": "a.txt", "dir": false, "size": 3}),
        ]);
        let entries = with_folder_refs(entries, |entry| prefixed_quark_folder_ref(&entry.id));
        assert_eq!(Some(prefixed_quark_folder_ref("d1")), entries[0].folder_ref);
        assert_eq!(None, entries[1].folder_ref);
    }

    #[test]
    fn baidu_entries_with_paths_should_use_path_for_directories() {
        let entries = baidu_entries_with_paths(&[
            json!({"fs_id": 1, "server_filename": "资料", "isdir": 1, "path": "/我的资源/资料"}),
            json!({"fs_id": 2, "server_filename": "a.pdf", "isdir": 0, "size": 10, "path": "/我的资源/a.pdf"}),
            json!({"fs_id": 3, "server_filename": "无路径", "isdir": 1}),
            json!({"server_filename": "无 ID"}),
        ]);
        assert_eq!(3, entries.len());
        assert_eq!(
            Some(prefixed_baidu_folder_ref("/我的资源/资料")),
            entries[0].folder_ref
        );
        assert_eq!(None, entries[1].folder_ref);
        assert_eq!(10, entries[1].size);
        assert_eq!(None, entries[2].folder_ref);
    }

    /// 只读 live 测试：列出本机桌面端已登录账号的网盘根目录（不修改任何文件）。
    /// 运行：`cargo test -p ydisks-core -- --ignored live_list_entries`。
    #[test]
    #[ignore]
    fn live_list_entries_root_should_succeed_for_logged_in_accounts() {
        let runtime = tokio::runtime::Runtime::new().expect("runtime");
        for (key, provider) in [
            ("quark", Provider::Quark),
            ("baidu", Provider::Baidu),
            ("xunlei", Provider::Xunlei),
        ] {
            let Some(credential) = crate::db::testdb::read_connected_credential(key) else {
                eprintln!("跳过 {key}：本机没有已登录账号");
                continue;
            };
            let entries = runtime
                .block_on(list_entries(provider, &credential, ""))
                .unwrap_or_else(|error| panic!("{key} 列目录失败：{error:?}"));
            eprintln!("{key} 根目录 {} 项", entries.len());
            assert!(entries
                .iter()
                .all(|entry| !entry.id.is_empty() && !entry.name.is_empty()));
        }
    }

    #[test]
    fn list_entries_should_reject_unknown_provider_and_empty_baidu_cookie() {
        let runtime = tokio::runtime::Runtime::new().expect("runtime");
        assert_eq!(
            "provider",
            runtime
                .block_on(list_entries(Provider::Unknown, "c", ""))
                .unwrap_err()
                .stage
        );
        assert_eq!(
            "baidu_auth",
            runtime
                .block_on(list_entries(Provider::Baidu, " ", ""))
                .unwrap_err()
                .stage
        );
    }
}
