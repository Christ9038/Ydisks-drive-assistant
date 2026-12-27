//! 迅雷令牌的接力。
//!
//! 迅雷的 refresh token 用一次就换新，旧的随即作废。调用方手里拿的是读取时的凭证串，因此这里要保证：
//!
//! 1. 刷新成功后立刻把新令牌写回打开着的数据库，否则下次用旧令牌刷新会被要求重新登录；
//! 2. 同时进行的请求不会拿同一个旧令牌各刷一次：同一个令牌的刷新排队，后到的直接用前面换来的新令牌；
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
/// 刷新排队用：每个 refresh token 一把锁，一个账号的代理很慢时不拖住别的账号。
static TURNS: OnceLock<Mutex<HashMap<(String, String), Arc<tokio::sync::Mutex<()>>>>> = OnceLock::new();

/// 取某个 refresh token 的刷新锁；没人在用的顺手清掉。
pub(super) fn refresh_turn(refresh_token: &str) -> Arc<tokio::sync::Mutex<()>> {
    let mut turns = TURNS.get_or_init(Default::default).lock().unwrap_or_else(PoisonError::into_inner);
    turns.retain(|_, turn| Arc::strong_count(turn) > 1);
    turns.entry((request_scope(), refresh_token.to_string())).or_default().clone()
}

/// 手里的令牌已经被换过就改用最新的；返回是否换了。
pub(super) fn adopt_latest(credential: &mut XunleiCredential) -> bool {
    adopt_latest_in(&request_scope(), credential)
}

/// 同 [`adopt_latest`]，作用域由调用方给出（数据库线程里取不到当前作用域）。
fn adopt_latest_in(scope: &str, credential: &mut XunleiCredential) -> bool {
    if credential.refresh_token.is_empty() {
        return false;
    }
    let latest = LATEST.get_or_init(Default::default).lock().unwrap_or_else(PoisonError::into_inner);
    let Some(found) = latest.get(&(scope.to_string(), credential.refresh_token.clone())) else { return false };
    copy_tokens(found, credential);
    true
}

/// 只换令牌相关字段，设备号、接口地址等保持不变。
fn copy_tokens(from: &XunleiCredential, to: &mut XunleiCredential) {
    to.token_type = from.token_type.clone();
    to.access_token = from.access_token.clone();
    to.refresh_token = from.refresh_token.clone();
    to.expires_in = from.expires_in;
    to.user_id = from.user_id.clone();
}

/// 准备存库的凭证串：里面的令牌已经被别的请求换过时换成最新的，其他内容（含别的平台的凭证）原样返回。
/// 要在拿到数据库连接之后调用，才不会用旧令牌盖掉刚写回的新令牌。
pub(crate) fn latest_for_storage(scope: &str, raw: String) -> Result<String, BackendClientError> {
    let Some(mut credential) = parse_stored(&raw) else { return Ok(raw) };
    if !adopt_latest_in(scope, &mut credential) {
        return Ok(raw);
    }
    xunlei_credential_to_storage(&credential)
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
        latest.insert((scope, used.to_string()), credential.clone());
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
        targets.iter().try_for_each(|conn| save(&conn.lock().unwrap_or_else(PoisonError::into_inner), &scope, &used, &credential))
    })
    .await;
    if !matches!(saved, Ok(Ok(()))) {
        tracing::warn!("迅雷新令牌写回数据库失败，重启后可能需要重新登录");
    }
}

/// 把用着这个旧令牌的迅雷账号换成新凭证。之前某次没写成功、库里停在更早的令牌时也能认出来补上。
/// 账号期间重新登录过或已退出（令牌对不上）的不动。
fn save(conn: &Connection, scope: &str, used: &str, credential: &XunleiCredential) -> Result<(), BackendClientError> {
    for row in crate::db::account_repo::list_accounts(conn)? {
        let stored = row.credential.as_deref().filter(|_| row.provider == "xunlei").and_then(parse_stored);
        let Some(mut stored) = stored else { continue };
        if stored.refresh_token == used {
            copy_tokens(credential, &mut stored);
        } else if !adopt_latest_in(scope, &mut stored) || stored.refresh_token != credential.refresh_token {
            continue;
        }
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
