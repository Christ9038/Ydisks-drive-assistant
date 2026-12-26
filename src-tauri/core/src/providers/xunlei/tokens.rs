//! 迅雷令牌的接力。
//!
//! 迅雷的 refresh token 用一次就换新，旧的随即作废。调用方手里拿的是读取时的凭证串，因此这里要保证：
//!
//! 1. 刷新成功后立刻把新令牌写回打开着的数据库，否则下次用旧令牌刷新会被要求重新登录；
//! 2. 同时进行的请求不会拿同一个旧令牌各刷一次：刷新排队，后到的直接用前面换来的新令牌；
//! 3. 还拿着旧凭证串的任务，解析凭证时自动换成最新的令牌，并仍能认出属于哪个账号（[`xunlei_same_credential`]）。

use std::collections::HashMap;
use std::sync::{Arc, Mutex, OnceLock, PoisonError, Weak};

use rusqlite::{params, Connection};

use super::{normalize_xunlei_credential, xunlei_credential_to_storage, XunleiCredential};
use crate::error::BackendClientError;
use crate::http::client::request_scope;

type Sink = (String, Weak<Mutex<Connection>>);

/// （作用域 + 用过的 refresh token）→ 最新凭证。只在内存里。
static LATEST: OnceLock<Mutex<HashMap<(String, String), XunleiCredential>>> = OnceLock::new();
/// 打开着的账号数据库。
static SINKS: OnceLock<Mutex<Vec<Sink>>> = OnceLock::new();
/// 刷新排队用。
pub(super) static REFRESHING: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

fn key(refresh_token: &str) -> (String, String) {
    (request_scope(), refresh_token.to_string())
}

/// 手里的令牌已经被换过就改用最新的；返回是否换了。
pub(super) fn adopt_latest(credential: &mut XunleiCredential) -> bool {
    if credential.refresh_token.is_empty() {
        return false;
    }
    let latest = LATEST.get_or_init(Default::default).lock().unwrap_or_else(PoisonError::into_inner);
    let Some(found) = latest.get(&key(&credential.refresh_token)) else { return false };
    credential.token_type = found.token_type.clone();
    credential.access_token = found.access_token.clone();
    credential.refresh_token = found.refresh_token.clone();
    credential.expires_in = found.expires_in;
    credential.user_id = found.user_id.clone();
    true
}

/// 登记打开的数据库，之后刷新出的令牌会写回这里。
pub(crate) fn register_database(conn: &Arc<Mutex<Connection>>) {
    let mut sinks = SINKS.get_or_init(Default::default).lock().unwrap_or_else(PoisonError::into_inner);
    sinks.retain(|(_, sink)| sink.strong_count() > 0);
    sinks.push((request_scope(), Arc::downgrade(conn)));
}

/// 记下一次刷新的结果并写回数据库。写库失败只记日志：本次运行里仍能用内存中的新令牌。
pub(super) async fn remember(used: &str, credential: &XunleiCredential) {
    if used != credential.refresh_token {
        let mut latest = LATEST.get_or_init(Default::default).lock().unwrap_or_else(PoisonError::into_inner);
        let scope = request_scope();
        for ((entry_scope, _), value) in latest.iter_mut() {
            if *entry_scope == scope && value.refresh_token == used {
                *value = credential.clone();
            }
        }
        latest.insert(key(used), credential.clone());
    }
    let scope = request_scope();
    let targets: Vec<Arc<Mutex<Connection>>> = SINKS
        .get_or_init(Default::default)
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .iter()
        .filter(|(sink_scope, _)| *sink_scope == scope)
        .filter_map(|(_, sink)| sink.upgrade())
        .collect();
    let (used, credential) = (used.to_string(), credential.clone());
    let saved = tokio::task::spawn_blocking(move || {
        targets.iter().try_for_each(|conn| save(&conn.lock().unwrap_or_else(PoisonError::into_inner), &used, &credential))
    })
    .await;
    if !matches!(saved, Ok(Ok(()))) {
        tracing::warn!("迅雷新令牌写回数据库失败，重启后可能需要重新登录");
    }
}

/// 把用着这个旧令牌的迅雷账号换成新凭证。账号期间重新登录过或已退出（令牌对不上）的不动。
fn save(conn: &Connection, used: &str, credential: &XunleiCredential) -> Result<(), BackendClientError> {
    for row in crate::db::account_repo::list_accounts(conn)? {
        let stored = row.credential.as_deref().filter(|_| row.provider == "xunlei").and_then(parse_stored);
        let Some(mut stored) = stored.filter(|stored| stored.refresh_token == used) else { continue };
        stored.token_type = credential.token_type.clone();
        stored.access_token = credential.access_token.clone();
        stored.refresh_token = credential.refresh_token.clone();
        stored.expires_in = credential.expires_in;
        stored.user_id = credential.user_id.clone();
        conn.execute(
            "UPDATE provider_accounts SET credential = ?2 WHERE id = ?1",
            params![row.id, xunlei_credential_to_storage(&stored)?],
        )
        .map_err(crate::error::fail_with("db", -7, "保存迅雷令牌失败："))?;
    }
    Ok(())
}

/// 数据库里存的原样（不替换成最新令牌）。
fn parse_stored(raw: &str) -> Option<XunleiCredential> {
    serde_json::from_str(raw.trim().strip_prefix("xunlei:token_json:")?).ok()
}

/// 两个凭证串是否属于同一次登录：完全相同，或其中一个是令牌刷新前的旧版本。
/// 下游按凭证查账号（例如确定代理出口）时必须用它，不能直接比较字符串。
pub fn xunlei_same_credential(a: &str, b: &str) -> bool {
    if a == b {
        return true;
    }
    if !(a.starts_with("xunlei:token_json:") && b.starts_with("xunlei:token_json:")) {
        return false;
    }
    match (normalize_xunlei_credential(a), normalize_xunlei_credential(b)) {
        (Ok(a), Ok(b)) => !a.refresh_token.is_empty() && a.refresh_token == b.refresh_token,
        _ => false,
    }
}
