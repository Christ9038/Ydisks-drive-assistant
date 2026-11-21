//! 代理池与账号网络方式仓储。
//!
//! 代理地址含账号密码：本模块的读取函数只在 Rust 侧使用；返回前端的结构一律用脱敏地址。

use rusqlite::{params, Connection, OptionalExtension};
use serde::Serialize;

use crate::db::account_repo::now_iso;
use crate::error::{backend_error, BackendClientError};
use crate::http::network::{mask_proxy_url, parse_proxy_url, NetworkConfig};

/// 返回前端的代理展示信息（地址已脱敏）。
#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct ProxyView {
    pub id: String,
    pub name: String,
    pub masked_url: String,
}

/// 账号的网络方式（只含选择，不含代理地址）。
#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct AccountNetworkView {
    pub account_id: String,
    /// `direct` | `proxy`
    pub network_mode: String,
    pub proxy_id: Option<String>,
}

fn db_err(action: &str, e: impl std::fmt::Display) -> BackendClientError {
    backend_error("db", -7, format!("{action}失败：{e}"))
}

/// 列出代理池（脱敏）。
pub fn list_proxies(conn: &Connection) -> Result<Vec<ProxyView>, BackendClientError> {
    let mut stmt = conn
        .prepare("SELECT id, name, url FROM proxies ORDER BY created_at, id")
        .map_err(|e| db_err("读取代理", e))?;
    let rows = stmt
        .query_map([], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, String>(2)?,
            ))
        })
        .map_err(|e| db_err("读取代理", e))?;
    let mut out = Vec::new();
    for row in rows {
        let (id, name, url) = row.map_err(|e| db_err("读取代理", e))?;
        out.push(ProxyView {
            id,
            name,
            masked_url: mask_proxy_url(&url),
        });
    }
    Ok(out)
}

/// 新增或更新代理。`url` 先经 [`parse_proxy_url`] 校验规整；更新时 `url` 为空表示保持原地址不变
/// （前端只持有脱敏地址，改名时不必重新输入密码）。
pub fn upsert_proxy(
    conn: &Connection,
    id: &str,
    name: &str,
    url: &str,
) -> Result<ProxyView, BackendClientError> {
    let name = name.trim();
    if name.is_empty() {
        return Err(backend_error("network", -3, "代理名称不能为空"));
    }
    let normalized = if url.trim().is_empty() {
        let existing: Option<String> = conn
            .query_row("SELECT url FROM proxies WHERE id = ?1", params![id], |r| {
                r.get(0)
            })
            .optional()
            .map_err(|e| db_err("查询代理", e))?;
        existing.ok_or_else(|| backend_error("network", -3, "代理地址不能为空"))?
    } else {
        parse_proxy_url(url)?
    };
    conn.execute(
        "INSERT INTO proxies (id, name, url, created_at) VALUES (?1, ?2, ?3, ?4)
         ON CONFLICT(id) DO UPDATE SET name = excluded.name, url = excluded.url",
        params![id, name, normalized, now_iso()],
    )
    .map_err(|e| db_err("保存代理", e))?;
    Ok(ProxyView {
        id: id.to_string(),
        name: name.to_string(),
        masked_url: mask_proxy_url(&normalized),
    })
}

/// 删除代理，并把引用它的账号恢复为直连，避免账号悬挂在不存在的出口上。
pub fn delete_proxy(conn: &Connection, id: &str) -> Result<(), BackendClientError> {
    conn.execute(
        "UPDATE provider_accounts SET network_mode = 'direct', proxy_id = NULL WHERE proxy_id = ?1",
        params![id],
    )
    .map_err(|e| db_err("清理账号代理引用", e))?;
    conn.execute("DELETE FROM proxies WHERE id = ?1", params![id])
        .map_err(|e| db_err("删除代理", e))?;
    Ok(())
}

/// 设置账号网络方式。`proxy` 模式必须指向已存在的代理；`direct` 会清空 `proxy_id`。
pub fn set_account_network(
    conn: &Connection,
    account_id: &str,
    mode: &str,
    proxy_id: Option<&str>,
) -> Result<(), BackendClientError> {
    let proxy_id = match mode {
        "direct" => None,
        "proxy" => {
            let pid = proxy_id
                .filter(|v| !v.is_empty())
                .ok_or_else(|| backend_error("network", -3, "请选择代理"))?;
            let exists: bool = conn
                .query_row("SELECT 1 FROM proxies WHERE id = ?1", params![pid], |_| {
                    Ok(true)
                })
                .optional()
                .map_err(|e| db_err("查询代理", e))?
                .unwrap_or(false);
            if !exists {
                return Err(backend_error("network", -3, "所选代理不存在"));
            }
            Some(pid)
        }
        other => {
            return Err(backend_error(
                "network",
                -3,
                format!("未知的网络方式：{other}"),
            ));
        }
    };
    let affected = conn
        .execute(
            "UPDATE provider_accounts SET network_mode = ?2, proxy_id = ?3 WHERE id = ?1",
            params![account_id, mode, proxy_id],
        )
        .map_err(|e| db_err("保存账号网络方式", e))?;
    if affected == 0 {
        return Err(backend_error("db", -3, "账号不存在"));
    }
    Ok(())
}

/// 列出所有账号的网络方式。
pub fn list_account_networks(
    conn: &Connection,
) -> Result<Vec<AccountNetworkView>, BackendClientError> {
    let mut stmt = conn
        .prepare("SELECT id, network_mode, proxy_id FROM provider_accounts")
        .map_err(|e| db_err("读取账号网络方式", e))?;
    let rows = stmt
        .query_map([], |row| {
            Ok(AccountNetworkView {
                account_id: row.get(0)?,
                network_mode: row.get(1)?,
                proxy_id: row.get(2)?,
            })
        })
        .map_err(|e| db_err("读取账号网络方式", e))?;
    rows.map(|r| r.map_err(|e| db_err("读取账号网络方式", e)))
        .collect()
}

/// 解析账号实际使用的出口。账号不存在返回错误；代理记录已丢失时为避免「悄悄直连泄露本机 IP」，
/// 返回错误而不是回退直连。
pub fn load_account_network(
    conn: &Connection,
    account_id: &str,
) -> Result<NetworkConfig, BackendClientError> {
    let row: Option<(String, Option<String>)> = conn
        .query_row(
            "SELECT network_mode, proxy_id FROM provider_accounts WHERE id = ?1",
            params![account_id],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()
        .map_err(|e| db_err("查询账号网络方式", e))?;
    let (mode, proxy_id) = row.ok_or_else(|| backend_error("db", -3, "账号不存在"))?;
    if mode != "proxy" {
        return Ok(NetworkConfig::Direct);
    }
    let pid = proxy_id.ok_or_else(|| backend_error("network", -3, "账号已选择代理但未指定代理"))?;
    let url: Option<String> = conn
        .query_row("SELECT url FROM proxies WHERE id = ?1", params![pid], |r| {
            r.get(0)
        })
        .optional()
        .map_err(|e| db_err("查询代理", e))?;
    let url =
        url.ok_or_else(|| backend_error("network", -3, "账号使用的代理已被删除，请重新选择"))?;
    Ok(NetworkConfig::proxy(pid, url))
}

#[cfg(test)]
mod tests {
    use super::*;
    use pretty_assertions::assert_eq;

    fn conn() -> Connection {
        let c = Connection::open_in_memory().unwrap();
        crate::db::migrate(&c).unwrap();
        c.execute(
            "INSERT INTO provider_accounts (id,provider,display_name,status,login_name,created_at,updated_at)
             VALUES ('a1','quark','主号','connected','u','n','n')",
            [],
        )
        .unwrap();
        c
    }

    #[test]
    fn new_account_defaults_to_direct() {
        let c = conn();
        assert_eq!(
            NetworkConfig::Direct,
            load_account_network(&c, "a1").unwrap()
        );
    }

    #[test]
    fn upsert_masks_and_validates() {
        let c = conn();
        let v = upsert_proxy(&c, "p1", " 日本 ", "http://u:pw@10.0.0.1:8080/").unwrap();
        assert_eq!("日本", v.name);
        assert_eq!("http://***@10.0.0.1:8080", v.masked_url);
        assert!(upsert_proxy(&c, "p2", "x", "ftp://h:1").is_err());
        assert!(upsert_proxy(&c, "p3", "  ", "http://h:1").is_err());
        assert_eq!(1, list_proxies(&c).unwrap().len());
    }

    #[test]
    fn empty_url_on_update_keeps_existing_address() {
        let c = conn();
        upsert_proxy(&c, "p1", "旧名", "http://u:pw@10.0.0.1:8080").unwrap();
        upsert_proxy(&c, "p1", "新名", "").unwrap();
        set_account_network(&c, "a1", "proxy", Some("p1")).unwrap();
        assert_eq!(
            NetworkConfig::proxy("p1", "http://u:pw@10.0.0.1:8080"),
            load_account_network(&c, "a1").unwrap()
        );
        assert_eq!("新名", list_proxies(&c).unwrap()[0].name);
        assert!(upsert_proxy(&c, "nope", "n", "").is_err());
    }

    #[test]
    fn set_network_validates_inputs() {
        let c = conn();
        upsert_proxy(&c, "p1", "n", "socks5://127.0.0.1:1080").unwrap();
        assert!(set_account_network(&c, "a1", "proxy", None).is_err());
        assert!(set_account_network(&c, "a1", "proxy", Some("missing")).is_err());
        assert!(set_account_network(&c, "a1", "vpn", None).is_err());
        assert!(set_account_network(&c, "ghost", "direct", None).is_err());
        set_account_network(&c, "a1", "proxy", Some("p1")).unwrap();
        set_account_network(&c, "a1", "direct", Some("p1")).unwrap();
        assert_eq!(None, list_account_networks(&c).unwrap()[0].proxy_id);
    }

    #[test]
    fn deleting_proxy_resets_accounts_to_direct() {
        let c = conn();
        upsert_proxy(&c, "p1", "n", "http://127.0.0.1:1").unwrap();
        set_account_network(&c, "a1", "proxy", Some("p1")).unwrap();
        delete_proxy(&c, "p1").unwrap();
        assert_eq!(
            NetworkConfig::Direct,
            load_account_network(&c, "a1").unwrap()
        );
        assert!(list_proxies(&c).unwrap().is_empty());
    }

    #[test]
    fn missing_proxy_record_fails_instead_of_falling_back_to_direct() {
        let c = conn();
        c.execute(
            "UPDATE provider_accounts SET network_mode='proxy', proxy_id='gone' WHERE id='a1'",
            [],
        )
        .unwrap();
        assert!(load_account_network(&c, "a1").is_err());
    }

    #[test]
    fn unknown_account_errors() {
        assert!(load_account_network(&conn(), "ghost").is_err());
    }
}
