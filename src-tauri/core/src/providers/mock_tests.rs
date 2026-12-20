//! 夸克、百度网盘接口的模拟测试：用 [`MockServer`] 扮演网盘服务端，验证完整的请求顺序、请求参数和对各种响应的处理。
//! 迅雷的模拟测试在 `xunlei/mock_tests.rs`（需要访问凭证的内部字段）。

use pretty_assertions::assert_eq;
use serde_json::json;

use crate::http::mock::{fault_matrix, MockResponse, MockServer};
use crate::providers::baidu::{baidu_create_share, transfer_baidu_share, transfer_baidu_share_with};
use crate::providers::PreShare;
use crate::providers::quark::{quark_create_share, transfer_quark_share};

const QUARK_TOKEN: &str = "https://drive-h.quark.cn/1/clouddrive/share/sharepage/token";
const QUARK_DETAIL: &str = "https://drive-h.quark.cn/1/clouddrive/share/sharepage/detail";
const QUARK_SAVE: &str = "https://drive.quark.cn/1/clouddrive/share/sharepage/save";
const QUARK_TASK: &str = "https://drive-pc.quark.cn/1/clouddrive/task";
const QUARK_SHARE: &str = "https://drive-pc.quark.cn/1/clouddrive/share";
const QUARK_PASSWORD: &str = "https://drive-pc.quark.cn/1/clouddrive/share/password";

const BAIDU_VERIFY: &str = "https://pan.baidu.com/share/verify";
const BAIDU_WXLIST: &str = "https://pan.baidu.com/share/wxlist";
const BAIDU_SHARE_LIST: &str = "https://pan.baidu.com/share/list";
const BAIDU_BDSTOKEN: &str = "https://pan.baidu.com/api/gettemplatevariable";
const BAIDU_TRANSFER: &str = "https://pan.baidu.com/share/transfer";
const BAIDU_LIST: &str = "https://pan.baidu.com/api/list";
const BAIDU_PSET: &str = "https://pan.baidu.com/share/pset";

fn quark_ok(data: serde_json::Value) -> serde_json::Value {
    json!({ "status": 200, "code": 0, "data": data })
}

/// 夸克转存成功路径的全部接口。
async fn quark_happy_server() -> MockServer {
    let server = MockServer::start().await;
    server
        .on("POST", QUARK_TOKEN, quark_ok(json!({ "stoken": "st-1" })))
        .on(
            "GET",
            QUARK_DETAIL,
            json!({ "status": 200, "data": { "list": [
                { "fid": "f1", "share_fid_token": "t1", "file_name": "第1集.mp4" },
                { "fid": "f2", "share_fid_token": "t2", "file_name": "第2集.mp4" }
            ] }, "metadata": { "_total": 2 } }),
        )
        .on("POST", QUARK_SAVE, quark_ok(json!({ "task_id": "save-task" })))
        // 第一次查保存任务，第二次查建分享任务：任务接口共用一个地址，按顺序返回。
        .on_seq(
            "GET",
            QUARK_TASK,
            vec![
                quark_ok(json!({ "status": 2, "save_as": { "save_as_top_fids": ["n1", "n2"] } })),
                quark_ok(json!({ "status": 2, "share_id": "share-9" })),
            ],
        )
        .on("POST", QUARK_SHARE, quark_ok(json!({ "task_id": "share-task" })))
        .on("POST", QUARK_PASSWORD, quark_ok(json!({ "share_url": "https://pan.quark.cn/s/new123" })));
    server
}

#[tokio::test]
async fn quark_transfer_runs_the_full_flow_with_the_right_parameters() {
    let server = quark_happy_server().await;
    let result = server
        .run(transfer_quark_share("__pus=abc", "https://pan.quark.cn/s/4f63d8c91a7b?pwd=8391", "fid:dir-9", "  剧集  "))
        .await
        .unwrap();
    assert_eq!(("https://pan.quark.cn/s/new123", vec!["n1".to_string(), "n2".to_string()], "剧集"), (result.share_url.as_str(), result.saved_fids, result.title.as_str()));

    // 顺序：取 stoken → 读分享 → 保存 → 查保存任务 → 建分享 → 查建分享任务 → 取分享链接。
    let order: Vec<String> = server.paths();
    assert_eq!(
        vec![
            "POST drive-h.quark.cn/1/clouddrive/share/sharepage/token",
            "GET drive-h.quark.cn/1/clouddrive/share/sharepage/detail",
            "POST drive.quark.cn/1/clouddrive/share/sharepage/save",
            "GET drive-pc.quark.cn/1/clouddrive/task",
            "POST drive-pc.quark.cn/1/clouddrive/share",
            "GET drive-pc.quark.cn/1/clouddrive/task",
            "POST drive-pc.quark.cn/1/clouddrive/share/password",
        ],
        order
    );
    let token = server.only(QUARK_TOKEN);
    assert_eq!((json!("4f63d8c91a7b"), json!("8391")), (token.json()["pwd_id"].clone(), token.json()["passcode"].clone()));
    assert_eq!(Some("__pus=abc"), token.header("cookie"));
    assert_eq!(Some("ucpro".to_string()), token.param("pr"));

    let detail = server.only(QUARK_DETAIL);
    assert_eq!((Some("st-1".to_string()), Some("1".to_string())), (detail.param("stoken"), detail.param("_page")));

    let save = server.only(QUARK_SAVE).json();
    assert_eq!(json!(["f1", "f2"]), save["fid_list"]);
    assert_eq!(json!(["t1", "t2"]), save["fid_token_list"]);
    assert_eq!(json!("dir-9"), save["to_pdir_fid"]);

    let share = server.only(QUARK_SHARE).json();
    // 新分享：只分享刚保存的文件，永久有效（expired_type=1），标题去掉首尾空白。
    assert_eq!((json!(["n1", "n2"]), json!(1), json!("剧集")), (share["fid_list"].clone(), share["expired_type"].clone(), share["title"].clone()));
    assert_eq!(json!("share-9"), server.only(QUARK_PASSWORD).json()["share_id"]);
}

#[tokio::test]
async fn quark_detail_pages_through_large_shares() {
    let server = quark_happy_server().await;
    let page = |fid: &str| json!({ "status": 200, "data": { "list": [{ "fid": fid, "share_fid_token": format!("t-{fid}") }] }, "metadata": { "_total": 60 } });
    server.on_seq("GET", QUARK_DETAIL, vec![page("p1"), page("p2")]);
    server.run(transfer_quark_share("c=1", "https://pan.quark.cn/s/abc", "0", "t")).await.unwrap();
    let pages: Vec<Option<String>> = server.requests_to(QUARK_DETAIL).iter().map(|r| r.param("_page")).collect();
    assert_eq!(vec![Some("1".to_string()), Some("2".to_string())], pages);
    assert_eq!(json!(["p1", "p2"]), server.only(QUARK_SAVE).json()["fid_list"]);
    // 根目录写作 "0"。
    assert_eq!(json!("0"), server.only(QUARK_SAVE).json()["to_pdir_fid"]);
}

#[tokio::test]
async fn quark_errors_are_mapped_and_stop_the_flow() {
    // 登录态过期：统一报 quark_auth / 401，提示重新登录。
    let server = MockServer::start().await;
    server.on("POST", QUARK_TOKEN, json!({ "status": 401, "code": 31001, "message": "require login [guest]" }));
    let error = server.run(transfer_quark_share("c=1", "https://pan.quark.cn/s/abc", "0", "t")).await.unwrap_err();
    assert_eq!(("quark_auth", 401), (error.stage.as_str(), error.code));
    assert_eq!(1, server.requests().len(), "失败后不应继续请求");

    // 分享被取消：带上夸克的原文。
    let server = MockServer::start().await;
    server.on("POST", QUARK_TOKEN, json!({ "status": 404, "code": 41006, "message": "分享不存在" }));
    let error = server.run(transfer_quark_share("c=1", "https://pan.quark.cn/s/abc", "0", "t")).await.unwrap_err();
    assert_eq!(("quark_token", 404, "分享不存在"), (error.stage.as_str(), error.code, error.message.as_str()));

    // 分享里没有文件。
    let server = quark_happy_server().await;
    server.on("GET", QUARK_DETAIL, json!({ "status": 200, "data": { "list": [] }, "metadata": { "_total": 0 } }));
    let error = server.run(transfer_quark_share("c=1", "https://pan.quark.cn/s/abc", "0", "t")).await.unwrap_err();
    assert_eq!("quark_detail", error.stage);
    assert!(server.requests_to(QUARK_SAVE).is_empty());

    // 没有 Cookie：直接报错，不发任何请求。
    let server = MockServer::start().await;
    let error = server.run(transfer_quark_share("  ", "https://pan.quark.cn/s/abc", "0", "t")).await.unwrap_err();
    assert_eq!(("quark_auth", 1001), (error.stage.as_str(), error.code));
    assert!(server.requests().is_empty());
}

#[tokio::test]
async fn quark_share_ban_reports_the_recovery_time() {
    let server = MockServer::start().await;
    server.on(
        "POST",
        QUARK_SHARE,
        json!({ "status": 41029, "code": 41029, "message": "分享次数超限", "metadata": { "share_control": { "forbidden_to": "2026-12-08 10:00" } } }),
    );
    let error = server.run(quark_create_share("c=1", &["n1".to_string()], "t")).await.unwrap_err();
    assert_eq!((41029, "分享次数超限，恢复时间：2026-12-08 10:00"), (error.code, error.message.as_str()));
}

#[tokio::test]
async fn quark_http_failures_surface_as_errors() {
    let server = MockServer::start().await;
    server.on_responses("POST", QUARK_TOKEN, vec![MockResponse::text(502, "")]);
    let error = server.run(transfer_quark_share("c=1", "https://pan.quark.cn/s/abc", "0", "t")).await.unwrap_err();
    assert_eq!(502, error.code);
}

/// 百度转存成功路径（带提取码）的全部接口。
async fn baidu_happy_server() -> MockServer {
    let server = MockServer::start().await;
    server
        .on("POST", BAIDU_VERIFY, json!({ "errno": 0, "randsk": "rand%2Bsk" }))
        .on(
            "GET",
            BAIDU_WXLIST,
            json!({ "errno": 0, "data": { "shareid": 777, "share_uk": "888", "list": [
                { "fs_id": 11, "server_filename": "合集", "isdir": 1 },
                { "fs_id": 12, "server_filename": "说明.txt", "isdir": 0 }
            ] } }),
        )
        .on("GET", BAIDU_BDSTOKEN, json!({ "errno": 0, "result": { "bdstoken": "bd-tok" } }))
        .on("POST", BAIDU_TRANSFER, json!({ "errno": 0 }))
        .on(
            "GET",
            BAIDU_LIST,
            json!({ "errno": 0, "list": [
                { "fs_id": 901, "server_filename": "合集" },
                { "fs_id": 902, "server_filename": "说明.txt" },
                { "fs_id": 903, "server_filename": "别的文件" }
            ] }),
        )
        .on("POST", BAIDU_PSET, json!({ "errno": 0, "link": "https://pan.baidu.com/s/1NEWLINK" }));
    server
}

#[tokio::test]
async fn baidu_transfer_runs_the_full_flow_with_the_right_parameters() {
    let server = baidu_happy_server().await;
    let result = server
        .run(transfer_baidu_share("BDUSS=u1", "https://pan.baidu.com/s/1abcDEF?pwd=9x8y", "baidu:path:/资源/新", "合集"))
        .await
        .unwrap();
    // 沿用原提取码（4 位），只分享刚转存的同名文件，不带上目录里别的文件。
    assert_eq!("https://pan.baidu.com/s/1NEWLINK?pwd=9x8y", result.share_url);
    assert_eq!(vec!["901".to_string(), "902".to_string()], result.saved_fids);

    assert_eq!(
        vec![
            "POST pan.baidu.com/share/verify",
            "GET pan.baidu.com/share/wxlist",
            "GET pan.baidu.com/api/gettemplatevariable",
            "POST pan.baidu.com/share/transfer",
            "GET pan.baidu.com/api/list",
            "POST pan.baidu.com/share/pset",
        ],
        server.paths()
    );
    let verify = server.only(BAIDU_VERIFY);
    // surl 去掉开头的 1；提取码在表单里。
    assert_eq!((Some("abcDEF".to_string()), Some("9x8y".to_string())), (verify.param("surl"), verify.form("pwd")));
    // 验证得到的 randsk 写进 BDCLND Cookie，后续请求都带上。
    let wxlist = server.only(BAIDU_WXLIST);
    assert!(wxlist.header("cookie").unwrap().contains("BDCLND=rand%2Bsk"), "{:?}", wxlist.header("cookie"));
    assert!(wxlist.header("cookie").unwrap().contains("BDUSS=u1"));

    let transfer = server.only(BAIDU_TRANSFER);
    assert_eq!(
        (Some("777".to_string()), Some("888".to_string()), Some("bd-tok".to_string())),
        (transfer.param("shareid"), transfer.param("from"), transfer.param("bdstoken"))
    );
    assert!(transfer.header("cookie").unwrap().contains("BDCLND=rand%2Bsk"));
    assert_eq!((Some("[11,12]".to_string()), Some("/资源/新".to_string())), (transfer.form("fsidlist"), transfer.form("path")));
    assert_eq!(Some("https://pan.baidu.com/s/1abcDEF"), transfer.header("referer"));
    assert_eq!(Some("/资源/新".to_string()), server.only(BAIDU_LIST).param("dir"));

    let pset = server.only(BAIDU_PSET);
    // period=0 是永久有效。
    assert_eq!(
        (Some(r#"["901","902"]"#.to_string()), Some("0".to_string()), Some("9x8y".to_string())),
        (pset.form("fid_list"), pset.form("period"), pset.form("pwd"))
    );
}

#[tokio::test]
async fn baidu_without_passcode_skips_verify_and_generates_one() {
    let server = baidu_happy_server().await;
    let result = server.run(transfer_baidu_share("BDUSS=u1", "https://pan.baidu.com/s/1abcDEF", "/", "t")).await.unwrap();
    assert!(server.requests_to(BAIDU_VERIFY).is_empty());
    let pwd = server.only(BAIDU_PSET).form("pwd").unwrap();
    assert_eq!(4, pwd.len());
    assert_eq!(format!("https://pan.baidu.com/s/1NEWLINK?pwd={pwd}"), result.share_url);
    // 没有提取码时不带 sekey。
    assert_eq!(None, server.only(BAIDU_TRANSFER).param("sekey"));
}

#[tokio::test]
async fn baidu_wxlist_failure_falls_back_to_share_list() {
    let server = baidu_happy_server().await;
    server.on("GET", BAIDU_WXLIST, json!({ "errno": 9019 }));
    server.on(
        "GET",
        BAIDU_SHARE_LIST,
        json!({ "errno": 0, "share_id": "555", "uk": "666", "list": [{ "fs_id": 11, "server_filename": "合集" }] }),
    );
    server.run(transfer_baidu_share("BDUSS=u1", "https://pan.baidu.com/s/1abcDEF?pwd=9x8y", "/", "t")).await.unwrap();
    let transfer = server.only(BAIDU_TRANSFER);
    assert_eq!((Some("555".to_string()), Some("666".to_string())), (transfer.param("shareid"), transfer.param("from")));
    // share/list 没给 seckey 时，用提取码验证拿到的 randsk（已解码）。
    assert_eq!(Some("rand+sk".to_string()), transfer.param("sekey"));
    assert_eq!(Some("abcDEF".to_string()), server.only(BAIDU_SHARE_LIST).param("shorturl"));

    // share/list 自己给了 seckey：用它，不用验证拿到的。
    let server = baidu_happy_server().await;
    server.on("GET", BAIDU_WXLIST, json!({ "errno": 9019 }));
    server.on(
        "GET",
        BAIDU_SHARE_LIST,
        json!({ "errno": 0, "share_id": "555", "uk": "666", "seckey": "own-key", "list": [{ "fs_id": 11, "server_filename": "合集" }] }),
    );
    server.run(transfer_baidu_share("BDUSS=u1", "https://pan.baidu.com/s/1abcDEF?pwd=9x8y", "/", "t")).await.unwrap();
    assert_eq!(Some("own-key".to_string()), server.only(BAIDU_TRANSFER).param("sekey"));
}

#[tokio::test]
async fn baidu_errors_are_mapped_and_stop_the_flow() {
    // 提取码错误。
    let server = baidu_happy_server().await;
    server.on("POST", BAIDU_VERIFY, json!({ "errno": -9, "err_msg": "提取码错误" }));
    let error = server.run(transfer_baidu_share("BDUSS=u1", "https://pan.baidu.com/s/1abc?pwd=zzzz", "/", "t")).await.unwrap_err();
    assert_eq!(("baidu_verify", 1002, "提取码错误"), (error.stage.as_str(), error.code, error.message.as_str()));
    assert_eq!(1, server.requests().len());

    // 转存失败（如空间不足）：带百度的说明与 errno，不再建分享。
    let server = baidu_happy_server().await;
    server.on("POST", BAIDU_TRANSFER, json!({ "errno": -10, "show_msg": "网盘空间不足" }));
    let error = server.run(transfer_baidu_share("BDUSS=u1", "https://pan.baidu.com/s/1abc", "/", "t")).await.unwrap_err();
    assert_eq!(("baidu_transfer", -10, "网盘空间不足"), (error.stage.as_str(), error.code, error.message.as_str()));
    assert!(server.requests_to(BAIDU_PSET).is_empty());

    // errno=200025 按成功处理，继续建分享。
    let server = baidu_happy_server().await;
    server.on("POST", BAIDU_TRANSFER, json!({ "errno": 200025 }));
    server.run(transfer_baidu_share("BDUSS=u1", "https://pan.baidu.com/s/1abc", "/", "t")).await.unwrap();
    assert_eq!(1, server.requests_to(BAIDU_PSET).len());

    // 转存后在目标目录里找不到同名文件。
    let server = baidu_happy_server().await;
    server.on("GET", BAIDU_LIST, json!({ "errno": 0, "list": [] }));
    let error = server.run(transfer_baidu_share("BDUSS=u1", "https://pan.baidu.com/s/1abc", "/资源", "t")).await.unwrap_err();
    assert_eq!("baidu_share", error.stage);
    // 依次在目标目录、根目录、/我的资源 里找过。
    let dirs: Vec<Option<String>> = server.requests_to(BAIDU_LIST).iter().map(|r| r.param("dir")).collect();
    assert_eq!(vec![Some("/资源".to_string()), Some("/".to_string()), Some("/我的资源".to_string())], dirs);

    // 没有 Cookie：不发请求。
    let server = MockServer::start().await;
    let error = server.run(transfer_baidu_share(" ", "https://pan.baidu.com/s/1abc", "/", "t")).await.unwrap_err();
    assert_eq!(("baidu_auth", 1001), (error.stage.as_str(), error.code));
    assert!(server.requests().is_empty());
}

#[tokio::test]
async fn baidu_create_share_rejects_failures_and_normalizes_short_links() {
    let server = MockServer::start().await;
    server.on("POST", BAIDU_PSET, json!({ "errno": 0, "shorturl": "1abcXYZ" }));
    let url = server.run(baidu_create_share("BDUSS=u1", "bd", &["1".to_string()], "abcd")).await.unwrap();
    assert_eq!("https://pan.baidu.com/s/1abcXYZ?pwd=abcd", url);

    let server = MockServer::start().await;
    server.on("POST", BAIDU_PSET, json!({ "errno": 110, "show_msg": "分享次数超限" }));
    let error = server.run(baidu_create_share("BDUSS=u1", "bd", &["1".to_string()], "abcd")).await.unwrap_err();
    assert_eq!("baidu_share", error.stage);
}

// ———— 只读接口：检测分享、列目录；以及用自己的文件建分享 ————

use crate::providers::folders::{list_quark_folders, list_xunlei_folders};
use crate::providers::share::{create_share, inspect_share};
use crate::types::Provider;

const XUNLEI_SHARE: &str = "https://api-pan.xunlei.com/drive/v1/share";
const XUNLEI_FILES: &str = "https://api-pan.xunlei.com/drive/v1/files";
const QUARK_FILES: &str = "https://drive-pc.quark.cn/1/clouddrive/file/sort";

/// 已登录的迅雷凭证存储串（字段同 `XunleiCredential`）。
fn xunlei_credential() -> String {
    format!(
        "xunlei:token_json:{}",
        json!({
            "tokenType": "Bearer", "accessToken": "at-1", "refreshToken": "rt-1", "expiresIn": 7200, "userId": "u1",
            "clientId": crate::config::XUNLEI_CLIENT_ID, "clientVersion": "", "deviceId": "dev-1", "apiBase": ""
        })
    )
}

#[tokio::test]
async fn inspect_share_reads_the_root_entries_of_each_platform() {
    let server = quark_happy_server().await;
    let quark = server.run(inspect_share(Provider::Quark, "c=1", "https://pan.quark.cn/s/abc?pwd=1234")).await.unwrap();
    assert_eq!(("第1集.mp4", 2), (quark.title.as_str(), quark.entries.len()));
    // 只读：不会保存、不会建分享。
    assert!(server.requests_to(QUARK_SAVE).is_empty() && server.requests_to(QUARK_SHARE).is_empty());

    let server = baidu_happy_server().await;
    let baidu = server.run(inspect_share(Provider::Baidu, "BDUSS=u1", "https://pan.baidu.com/s/1abc?pwd=9x8y")).await.unwrap();
    assert_eq!(("合集", true, "12"), (baidu.title.as_str(), baidu.entries[0].is_dir, baidu.entries[1].id.as_str()));
    assert!(server.requests_to(BAIDU_TRANSFER).is_empty());

    let server = MockServer::start().await;
    server.on(
        "GET",
        XUNLEI_SHARE,
        json!({ "share_status": "OK", "files": [{ "id": "x1", "name": "电影", "kind": "drive#folder" }, { "id": "x2", "name": "a.mp4", "kind": "drive#file", "size": "1024" }] }),
    );
    let xunlei = server.run(inspect_share(Provider::Xunlei, &xunlei_credential(), "https://pan.xunlei.com/s/VOabc")).await.unwrap();
    assert_eq!(("电影", true, 1024), (xunlei.title.as_str(), xunlei.entries[0].is_dir, xunlei.entries[1].size));
}

#[tokio::test]
async fn inspect_share_turns_ended_xunlei_shares_into_errors() {
    // 迅雷对已过期 / 已删除的分享返回空列表加状态，要识别成失效，不能当成“空分享”。
    for (status, text) in [("EXPIRED", "分享已过期"), ("DELETED", "分享已删除")] {
        let server = MockServer::start().await;
        server.on("GET", XUNLEI_SHARE, json!({ "share_status": status, "share_status_text": text, "files": [] }));
        let error = server.run(inspect_share(Provider::Xunlei, &xunlei_credential(), "https://pan.xunlei.com/s/VOabc")).await.unwrap_err();
        assert_eq!(("xunlei_share", text), (error.stage.as_str(), error.message.as_str()));
    }
}

#[tokio::test]
async fn create_share_uses_each_platforms_share_api() {
    let server = baidu_happy_server().await;
    let url = server.run(create_share(Provider::Baidu, "BDUSS=u1", &["901".to_string()], "t")).await.unwrap();
    assert!(url.starts_with("https://pan.baidu.com/s/1NEWLINK?pwd="), "{url}");
    assert_eq!(Some("bd-tok".to_string()), server.only(BAIDU_PSET).param("bdstoken"));

    let server = MockServer::start().await;
    server.on("POST", XUNLEI_SHARE, json!({ "share_url": "https://pan.xunlei.com/s/N", "pass_code": "p1" }));
    let url = server.run(create_share(Provider::Xunlei, &xunlei_credential(), &["x1".to_string()], "t")).await.unwrap();
    assert_eq!("https://pan.xunlei.com/s/N?pwd=p1", url);
    assert_eq!(json!("-1"), server.only(XUNLEI_SHARE).json()["expiration_days"]);

    // 没选文件：不发请求。
    let server = MockServer::start().await;
    assert!(server.run(create_share(Provider::Quark, "c=1", &[], "t")).await.is_err());
    assert!(server.requests().is_empty());
}

#[tokio::test]
async fn folder_listing_keeps_only_folders_and_pages_through_xunlei() {
    let server = MockServer::start().await;
    server.on(
        "GET",
        QUARK_FILES,
        quark_ok(json!({ "list": [{ "fid": "d1", "file_name": "剧集", "dir": true }, { "fid": "f1", "file_name": "a.mp4", "dir": false }] })),
    );
    let quark = server.run(list_quark_folders("c=1", "fid:root-1")).await.unwrap();
    assert_eq!(1, quark.len());
    assert_eq!(("剧集", "quark:fid:d1"), (quark[0].name.as_str(), quark[0].folder_ref.as_str()));
    assert_eq!(Some("root-1".to_string()), server.only(QUARK_FILES).param("pdir_fid"));

    // 迅雷：先校验目录权限，再按 next_page_token 翻页。
    let server = MockServer::start().await;
    server.on_seq(
        "GET",
        XUNLEI_FILES,
        vec![
            json!({ "files": [] }),
            json!({ "files": [{ "id": "a", "name": "一", "kind": "drive#folder" }, { "id": "z", "name": "f.mp4", "kind": "drive#file" }], "next_page_token": "p2" }),
            json!({ "files": [{ "id": "b", "name": "二", "kind": "drive#folder" }], "next_page_token": "" }),
        ],
    );
    let xunlei = server.run(list_xunlei_folders(&xunlei_credential(), "xunlei:parent_id:top")).await.unwrap();
    assert_eq!(vec!["一", "二"], xunlei.iter().map(|f| f.name.as_str()).collect::<Vec<_>>());
    let tokens: Vec<Option<String>> = server.requests_to(XUNLEI_FILES).iter().skip(1).map(|r| r.param("page_token")).collect();
    assert_eq!(vec![Some(String::new()), Some("p2".to_string())], tokens);
    assert!(server.requests_to(XUNLEI_FILES)[1].param("filters").unwrap().contains("\"trashed\":{\"eq\":false}"));
}

#[tokio::test]
async fn baidu_shares_the_transferred_copies_reported_by_the_transfer_api() {
    // 目标目录里已有同名旧文件时，新文件会被改名（ondup=newcopy）；接口给出的 to_fs_id 才是这次转存的。
    let server = baidu_happy_server().await;
    server.on(
        "POST",
        BAIDU_TRANSFER,
        json!({ "errno": 0, "extra": { "list": [
            { "from": "/合集", "to": "/资源/合集(1)", "to_fs_id": 5001 },
            { "from": "/说明.txt", "to": "/资源/说明(1).txt", "to_fs_id": "5002" },
            // 无效与重复的 ID 跳过。
            { "from": "/a", "to_fs_id": 0 },
            { "from": "/b" },
            { "from": "/合集", "to_fs_id": "5001" }
        ] } }),
    );
    let result = server.run(transfer_baidu_share("BDUSS=u1", "https://pan.baidu.com/s/1abc", "/资源", "t")).await.unwrap();
    assert_eq!(vec!["5001".to_string(), "5002".to_string()], result.saved_fids);
    assert_eq!(Some(r#"["5001","5002"]"#.to_string()), server.only(BAIDU_PSET).form("fid_list"));
    // 有了准确的 ID 就不再按文件名去目录里找。
    assert!(server.requests_to(BAIDU_LIST).is_empty());
}

#[tokio::test]
async fn baidu_name_lookup_skips_entries_without_an_id() {
    // 转存接口没给 to_fs_id，按文件名在目录里找：同名但没有 ID 的条目跳过。
    let server = baidu_happy_server().await;
    server.on("GET", BAIDU_LIST, json!({ "errno": 0, "list": [{ "server_filename": "合集" }, { "fs_id": 902, "server_filename": "说明.txt" }] }));
    let result = server.run(transfer_baidu_share("BDUSS=u1", "https://pan.baidu.com/s/1abc", "/资源", "t")).await.unwrap();
    assert_eq!(vec!["902".to_string()], result.saved_fids);
}

// ———— 列自己网盘的目录：翻页取全、错误不吞掉、bdstoken 复用 ————

use crate::providers::files::list_entries;

#[tokio::test]
async fn quark_and_baidu_listings_page_through_large_folders() {
    // 夸克每页 500 条：第一页满 500 条才继续翻。
    let server = MockServer::start().await;
    let page = |n: usize, prefix: &str| -> Vec<serde_json::Value> {
        (0..n).map(|i| json!({ "fid": format!("{prefix}{i}"), "file_name": format!("{prefix}{i}.mp4"), "dir": false })).collect()
    };
    server.on_seq("GET", QUARK_FILES, vec![quark_ok(json!({ "list": page(500, "a") })), quark_ok(json!({ "list": page(3, "b") }))]);
    let quark = server.run(list_entries(Provider::Quark, "c=1", "")).await.unwrap();
    assert_eq!(503, quark.len());
    let pages: Vec<Option<String>> = server.requests_to(QUARK_FILES).iter().map(|r| r.param("_page")).collect();
    assert_eq!(vec![Some("1".to_string()), Some("2".to_string())], pages);

    // 百度每页 100 条。
    let server = MockServer::start().await;
    let baidu_page = |n: usize, start: usize| -> serde_json::Value {
        json!({ "errno": 0, "list": (start..start + n).map(|i| json!({ "fs_id": i, "server_filename": format!("f{i}"), "isdir": 0, "path": format!("/d/f{i}") })).collect::<Vec<_>>() })
    };
    server.on("GET", BAIDU_BDSTOKEN, json!({ "errno": 0, "result": { "bdstoken": "bd-tok" } }));
    server.on_seq("GET", BAIDU_LIST, vec![baidu_page(100, 0), baidu_page(100, 100), baidu_page(7, 200)]);
    let baidu = server.run(list_entries(Provider::Baidu, "BDUSS=u1", "baidu:path:/d")).await.unwrap();
    assert_eq!(207, baidu.len());
    let pages: Vec<(Option<String>, Option<String>)> = server.requests_to(BAIDU_LIST).iter().map(|r| (r.param("page"), r.param("num"))).collect();
    assert_eq!(vec![(Some("1".into()), Some("100".into())), (Some("2".into()), Some("100".into())), (Some("3".into()), Some("100".into()))], pages);
}

#[tokio::test]
async fn baidu_listing_errors_are_reported_instead_of_looking_empty() {
    // 登录失效等错误：如实报错，不能当成“目录是空的”（否则广告清理会显示没有广告）。
    let server = MockServer::start().await;
    server.on("GET", BAIDU_BDSTOKEN, json!({ "errno": 0, "result": { "bdstoken": "bd-tok" } }));
    server.on("GET", BAIDU_LIST, json!({ "errno": -6, "show_msg": "登录状态已失效" }));
    let error = server.run(list_entries(Provider::Baidu, "BDUSS=u1", "/")).await.unwrap_err();
    assert_eq!(("baidu_list", -6, "登录状态已失效"), (error.stage.as_str(), error.code, error.message.as_str()));

    // 目录不存在（-9）按空目录处理：转存后在 /我的资源 里找文件时，这个目录可能本来就没有。
    let server = MockServer::start().await;
    server.on("GET", BAIDU_BDSTOKEN, json!({ "errno": 0, "result": { "bdstoken": "bd-tok" } }));
    server.on("GET", BAIDU_LIST, json!({ "errno": -9 }));
    assert!(server.run(list_entries(Provider::Baidu, "BDUSS=u1", "/没有")).await.unwrap().is_empty());
}

#[tokio::test]
async fn baidu_bdstoken_is_reused_across_folders() {
    // 扫描很多目录时只取一次 bdstoken。
    let server = MockServer::start().await;
    server.on("GET", BAIDU_BDSTOKEN, json!({ "errno": 0, "result": { "bdstoken": "bd-tok" } }));
    server.on("GET", BAIDU_LIST, json!({ "errno": 0, "list": [] }));
    for dir in ["/a", "/b", "/c"] {
        server.run(list_entries(Provider::Baidu, "BDUSS=cache-me", dir)).await.unwrap();
    }
    assert_eq!(1, server.requests_to(BAIDU_BDSTOKEN).len());
    assert_eq!(3, server.requests_to(BAIDU_LIST).len());
    // 换了登录态（Cookie 不同）要重新取。
    server.run(list_entries(Provider::Baidu, "BDUSS=other", "/a")).await.unwrap();
    assert_eq!(2, server.requests_to(BAIDU_BDSTOKEN).len());
    // 缓存过期后重新取。缓存键带模拟服务的作用域，回拨也要在作用域里做。
    server.run(async { crate::providers::baidu::expire_cached_bdstoken("BDUSS=other") }).await;
    server.run(list_entries(Provider::Baidu, "BDUSS=other", "/b")).await.unwrap();
    assert_eq!(3, server.requests_to(BAIDU_BDSTOKEN).len());
}

// ———— 登录态校验（账号信息）与按平台分发 ————

use crate::providers::{list_provider_folders, provider_account_info, transfer_provider_share};

#[tokio::test]
async fn quark_account_info_probes_the_drive_and_picks_a_display_name() {
    let server = MockServer::start().await;
    server.on("GET", QUARK_FILES, quark_ok(json!({ "list": [] })));
    // 会员接口失败时退回账号接口的昵称。
    server.on_responses("GET", "https://drive-pc.quark.cn/1/clouddrive/member", vec![MockResponse::text(500, "")]);
    server.on("GET", "https://pan.quark.cn/account/info", json!({ "data": { "nickname": "小明" } }));
    let result = server.run(provider_account_info(Provider::Quark, "a=1; b=2")).await.unwrap();
    assert_eq!(("小明", 2), (result.login_name.as_str(), result.cookie_count));
    // 两个接口都没有名字：默认名。
    server.on("GET", "https://pan.quark.cn/account/info", json!({}));
    assert_eq!("夸克已登录账号", server.run(provider_account_info(Provider::Quark, "a=1")).await.unwrap().login_name);
    // 读不了根目录：登录态无效。
    server.on("GET", QUARK_FILES, json!({ "status": 401, "code": 31001, "message": "require login" }));
    assert_eq!(("quark_auth".to_string(), 401), {
        let e = server.run(provider_account_info(Provider::Quark, "a=1")).await.unwrap_err();
        (e.stage, e.code)
    });
    assert_eq!(1001, provider_account_info(Provider::Quark, " ").await.unwrap_err().code);
}

#[tokio::test]
async fn baidu_account_info_uses_the_quota_api_to_confirm_the_login() {
    let server = MockServer::start().await;
    server.on("GET", "https://pan.baidu.com/rest/2.0/xpan/nas", json!({ "errno": 0, "baidu_name": "百度小明" }));
    server.on("GET", "https://pan.baidu.com/api/quota", json!({ "errno": 0, "total": 1 }));
    let result = server.run(provider_account_info(Provider::Baidu, " BDUSS=b; STOKEN=s ")).await.unwrap();
    assert_eq!(("百度小明", "BDUSS=b; STOKEN=s", 2), (result.login_name.as_str(), result.cookie.as_str(), result.cookie_count));
    // 用户信息拿不到、或拿到了但没有名字：默认名；容量接口报错：登录态无效。
    server.on("GET", "https://pan.baidu.com/rest/2.0/xpan/nas", json!({ "errno": 0, "baidu_name": "" }));
    assert_eq!("百度用户", server.run(provider_account_info(Provider::Baidu, "BDUSS=b")).await.unwrap().login_name);
    server.on("GET", "https://pan.baidu.com/rest/2.0/xpan/nas", json!({ "errno": -6 }));
    assert_eq!("百度用户", server.run(provider_account_info(Provider::Baidu, "BDUSS=b")).await.unwrap().login_name);
    server.on("GET", "https://pan.baidu.com/api/quota", json!({ "errno": -6 }));
    assert_eq!(("baidu_auth".to_string(), 1002), {
        let e = server.run(provider_account_info(Provider::Baidu, "BDUSS=b")).await.unwrap_err();
        (e.stage, e.code)
    });
    assert_eq!(1001, provider_account_info(Provider::Baidu, "").await.unwrap_err().code);
}

#[tokio::test]
async fn dispatchers_route_to_each_platform_and_reject_unknown() {
    let server = baidu_happy_server().await;
    let result = server.run(transfer_provider_share(Provider::Baidu, "BDUSS=u1", "https://pan.baidu.com/s/1abc", "/", "t")).await.unwrap();
    assert!(result.share_url.starts_with("https://pan.baidu.com/s/1NEWLINK"));
    let server = quark_happy_server().await;
    assert_eq!("https://pan.quark.cn/s/new123", server.run(transfer_provider_share(Provider::Quark, "c=1", "https://pan.quark.cn/s/abc", "0", "t")).await.unwrap().share_url);
    // 百度目录浏览只保留文件夹。
    let server = MockServer::start().await;
    server.on("GET", BAIDU_BDSTOKEN, json!({ "errno": 0, "result": { "bdstoken": "bd" } }));
    server.on("GET", BAIDU_LIST, json!({ "errno": 0, "list": [{ "isdir": 1, "path": "/a", "server_filename": "a" }, { "isdir": 0, "path": "/b.txt", "server_filename": "b.txt" }] }));
    let folders = server.run(list_provider_folders(Provider::Baidu, "BDUSS=b", "")).await.unwrap();
    assert_eq!(vec!["a"], folders.iter().map(|f| f.name.as_str()).collect::<Vec<_>>());
    assert_eq!(1001, list_provider_folders(Provider::Baidu, " ", "").await.unwrap_err().code);
    for error in [
        transfer_provider_share(Provider::Unknown, "", "", "", "").await.unwrap_err(),
        list_provider_folders(Provider::Unknown, "", "").await.unwrap_err(),
        provider_account_info(Provider::Unknown, "").await.unwrap_err(),
        list_entries(Provider::Unknown, "", "").await.unwrap_err(),
        inspect_share(Provider::Unknown, "", "").await.unwrap_err(),
        create_share(Provider::Unknown, "", &["1".to_string()], "").await.unwrap_err(),
    ] {
        assert_eq!("不支持的网盘平台", error.message);
    }
    assert_eq!(("未知", "unknown"), (crate::providers::provider_name(Provider::Unknown), crate::providers::provider_key(Provider::Unknown)));
}

#[tokio::test]
async fn platform_responses_missing_data_are_reported() {
    // 百度：wxlist 成功却没给数据。
    let server = baidu_happy_server().await;
    server.on("GET", BAIDU_WXLIST, json!({ "errno": 0 }));
    assert_eq!("百度未返回分享数据", server.run(transfer_baidu_share("BDUSS=u1", "https://pan.baidu.com/s/1abc", "/", "t")).await.unwrap_err().message);
    // 百度转存失败：有 err_msg 用 err_msg，什么都没有时给 errno。
    let server = baidu_happy_server().await;
    server.on("POST", BAIDU_TRANSFER, json!({ "errno": 4, "err_msg": "文件数量超限" }));
    assert_eq!("文件数量超限", server.run(transfer_baidu_share("BDUSS=u1", "https://pan.baidu.com/s/1abc", "/", "t")).await.unwrap_err().message);
    server.on("POST", BAIDU_TRANSFER, json!({ "errno": 4 }));
    assert_eq!("errno=4", server.run(transfer_baidu_share("BDUSS=u1", "https://pan.baidu.com/s/1abc", "/", "t")).await.unwrap_err().message);

    // 迅雷：列文件里出现文件夹时带上可继续浏览的目录引用；目录接口没给文件列表时报错。
    let server = MockServer::start().await;
    server.on_seq("GET", XUNLEI_FILES, vec![json!({ "files": [] }), json!({ "files": [{ "id": "d1", "name": "剧集", "kind": "drive#folder" }] })]);
    let entries = server.run(list_entries(Provider::Xunlei, &xunlei_credential(), "")).await.unwrap();
    assert_eq!(Some("xunlei:parent_id:d1".to_string()), entries[0].folder_ref);
    server.on_seq("GET", XUNLEI_FILES, vec![json!({ "files": [] }), json!({ "message": "目录不存在" })]);
    assert_eq!("目录不存在", server.run(list_xunlei_folders(&xunlei_credential(), "")).await.unwrap_err().message);
    // 只认带协议前缀的网址里的主机部分（http 与 https 都行）。
    assert!(server.requests_to("http://api-pan.xunlei.com/drive/v1/files").len() >= 2);
}

// ———— 夸克 / 百度每一步缺数据、出错时的处理 ————

#[tokio::test]
async fn quark_reports_each_missing_piece_of_the_flow() {
    use crate::providers::quark::quark_success;
    // 统一的响应校验：msg 字段、禁止分享但没有说明、没有任何说明、只有业务码。
    assert_eq!("请求过快", quark_success(json!({ "status": 400, "msg": "请求过快" }), "s").unwrap_err().message);
    let banned = quark_success(json!({ "status": 41029, "metadata": { "share_control": { "forbidden_to": "明天" } } }), "s").unwrap_err();
    assert_eq!("夸克账号暂时禁止分享，恢复时间：明天", banned.message);
    assert_eq!("夸克请求失败", quark_success(json!({ "status": 500 }), "s").unwrap_err().message);
    assert_eq!(32003, quark_success(json!({ "code": 32003, "message": "违规" }), "s").unwrap_err().code);

    // 每一步接口缺关键字段时报具体的错误。
    let cases: Vec<(&str, &str, serde_json::Value, &str)> = vec![
        ("POST", QUARK_TOKEN, quark_ok(json!({})), "夸克未返回 stoken"),
        ("GET", QUARK_DETAIL, json!({ "status": 403, "message": "分享已过期" }), "分享已过期"),
        ("GET", QUARK_DETAIL, json!({ "status": 200, "data": { "list": [{ "fid": "f1" }] }, "metadata": { "_total": 1 } }), "夸克分享文件标识不完整"),
        ("POST", QUARK_SAVE, quark_ok(json!({})), "夸克未返回保存任务 ID"),
        ("GET", QUARK_TASK, quark_ok(json!({ "status": 2, "save_as": {} })), "夸克未返回已保存文件 ID"),
        ("POST", QUARK_SHARE, quark_ok(json!({})), "夸克未返回分享任务 ID"),
        ("POST", QUARK_PASSWORD, quark_ok(json!({})), "夸克未返回新分享链接"),
    ];
    for (method, url, body, message) in cases {
        let server = quark_happy_server().await;
        server.on(method, url, body);
        let error = server.run(transfer_quark_share("c=1", "https://pan.quark.cn/s/abc", "0", "t")).await.unwrap_err();
        assert_eq!(message, error.message, "{url}");
    }
    // 建分享任务完成了却没给分享 ID。
    let server = quark_happy_server().await;
    server.on_seq("GET", QUARK_TASK, vec![quark_ok(json!({ "status": 2, "save_as": { "save_as_top_fids": ["n1"] } })), quark_ok(json!({ "status": 2 }))]);
    assert_eq!("夸克未返回分享 ID", server.run(transfer_quark_share("c=1", "https://pan.quark.cn/s/abc", "0", "t")).await.unwrap_err().message);
}

#[tokio::test]
async fn quark_tasks_are_polled_until_done_or_timed_out() {
    use crate::providers::quark::quark_poll_task;
    // 有的任务用布尔值表示完成。
    let server = MockServer::start().await;
    server.on_seq("GET", QUARK_TASK, vec![quark_ok(json!({ "status": 1 })), quark_ok(json!({ "status": true }))]);
    server.run(quark_poll_task("c=1", "t", "s")).await.unwrap();
    assert_eq!(2, server.requests_to(QUARK_TASK).len());
    // 一直没完成：超时报错（测试里轮询间隔是 1 毫秒）。
    server.on("GET", QUARK_TASK, quark_ok(json!({ "status": 0 })));
    assert_eq!("夸克任务超时", server.run(quark_poll_task("c=1", "t2", "s")).await.unwrap_err().message);
}

#[tokio::test]
async fn baidu_reports_each_missing_piece_of_the_flow() {
    use crate::providers::baidu::baidu_response_error_message;
    assert_eq!("兜底", baidu_response_error_message(&json!({}), "兜底"));
    assert_eq!("兜底，errno=-1", baidu_response_error_message(&json!({ "errno": -1 }), "兜底"));

    // bdstoken 没给。
    let server = baidu_happy_server().await;
    server.on("GET", BAIDU_BDSTOKEN, json!({ "errno": 0, "result": {} }));
    assert_eq!("百度未返回 bdstoken", server.run(transfer_baidu_share("BDUSS=nobd", "https://pan.baidu.com/s/1abc", "/", "t")).await.unwrap_err().message);
    // 提取码验证通过却没给 randsk。
    let server = baidu_happy_server().await;
    server.on("POST", BAIDU_VERIFY, json!({ "errno": 0 }));
    assert_eq!(1002, server.run(transfer_baidu_share("BDUSS=u1", "https://pan.baidu.com/s/1abc?pwd=abcd", "/", "t")).await.unwrap_err().code);
    // wxlist 失败后回退的 share/list 也失败。
    let server = baidu_happy_server().await;
    server.on("GET", BAIDU_WXLIST, json!({ "errno": 9019 }));
    server.on("GET", BAIDU_SHARE_LIST, json!({ "errno": 2, "show_msg": "分享已失效" }));
    assert_eq!("分享已失效", server.run(transfer_baidu_share("BDUSS=u1", "https://pan.baidu.com/s/1abc", "/", "t")).await.unwrap_err().message);
    // wxlist 其它错误（没有提取码时不回退）。
    let server = baidu_happy_server().await;
    server.on("GET", BAIDU_WXLIST, json!({ "errno": -9, "show_msg": "链接不存在" }));
    assert_eq!("链接不存在", server.run(transfer_baidu_share("BDUSS=u1", "https://pan.baidu.com/s/1abc", "/", "t")).await.unwrap_err().message);
    // 分享里的条目没有 fs_id；文件名只在 filename 字段里也能对上。
    let server = baidu_happy_server().await;
    server.on("GET", BAIDU_WXLIST, json!({ "errno": 0, "data": { "shareid": 1, "share_uk": "2", "list": [{ "server_filename": "a" }] } }));
    assert_eq!("百度分享文件标识不完整", server.run(transfer_baidu_share("BDUSS=u1", "https://pan.baidu.com/s/1abc", "/", "t")).await.unwrap_err().message);
    let server = baidu_happy_server().await;
    server.on("GET", BAIDU_WXLIST, json!({ "errno": 0, "data": { "shareid": 1, "share_uk": "2", "list": [{ "fs_id": 5, "filename": "合集" }] } }));
    assert_eq!(vec!["901".to_string()], server.run(transfer_baidu_share("BDUSS=u1", "https://pan.baidu.com/s/1abc", "/", "t")).await.unwrap().saved_fids);
    // 建分享成功却没给链接。
    let server = baidu_happy_server().await;
    server.on("POST", BAIDU_PSET, json!({ "errno": 0 }));
    assert_eq!("百度未返回新分享链接", server.run(transfer_baidu_share("BDUSS=u1", "https://pan.baidu.com/s/1abc", "/", "t")).await.unwrap_err().message);
    // 账号信息：用户信息接口连不上时仍用容量接口确认登录态。
    let server = MockServer::start().await;
    server.on_responses("GET", "https://pan.baidu.com/rest/2.0/xpan/nas", vec![MockResponse::text(500, "")]);
    server.on("GET", "https://pan.baidu.com/api/quota", json!({ "errno": 0 }));
    assert_eq!("百度用户", server.run(provider_account_info(Provider::Baidu, "BDUSS=b")).await.unwrap().login_name);
}

#[tokio::test]
async fn dispatchers_cover_quark_and_xunlei_too() {
    let server = MockServer::start().await;
    server.on("GET", QUARK_FILES, quark_ok(json!({ "list": [{ "fid": "d", "file_name": "d", "dir": true }] })));
    assert_eq!(1, server.run(list_provider_folders(Provider::Quark, "c=1", "")).await.unwrap().len());
    server.on("GET", XUNLEI_FILES, json!({ "files": [{ "id": "x", "name": "x", "kind": "drive#folder" }] }));
    assert_eq!(1, server.run(list_provider_folders(Provider::Xunlei, &xunlei_credential(), "")).await.unwrap().len());
    server.on("GET", "https://xluser-ssl.xunlei.com/v1/user/me", json!({ "name": "迅雷名" }));
    server.on("GET", "https://api-pan.xunlei.com/drive/v1/about", json!({}));
    assert_eq!("迅雷名", server.run(provider_account_info(Provider::Xunlei, &xunlei_credential())).await.unwrap().login_name);
    // 列文件：目录接口没返回文件列表时报错。
    server.on_seq("GET", XUNLEI_FILES, vec![json!({ "files": [] }), json!({ "message": "维护中" })]);
    assert_eq!("维护中", server.run(list_entries(Provider::Xunlei, &xunlei_credential(), "")).await.unwrap_err().message);
}

/// 把 `ad-9` 加进要分享的文件。
fn add_ad_file(fids: Vec<String>) -> std::pin::Pin<Box<dyn std::future::Future<Output = Result<Vec<String>, crate::error::BackendClientError>> + Send>> {
    Box::pin(async move {
        let mut fids = fids;
        fids.push("ad-9".to_string());
        Ok(fids)
    })
}

fn failing_pre_share(_fids: Vec<String>) -> std::pin::Pin<Box<dyn std::future::Future<Output = Result<Vec<String>, crate::error::BackendClientError>> + Send>> {
    Box::pin(async { Err(crate::error::backend_error("pre_share", -9, "钩子失败")) })
}

#[tokio::test]
async fn quark_pre_share_decides_which_files_are_shared() {
    let server = quark_happy_server().await;
    let pre: &PreShare = &add_ad_file;
    let result = server
        .run(crate::providers::quark::transfer_quark_share_with("c=1", "https://pan.quark.cn/s/abc", "0", "t", Some(pre)))
        .await
        .unwrap();
    assert_eq!(vec!["n1".to_string(), "n2".to_string(), "ad-9".to_string()], result.saved_fids);
    assert_eq!(json!(["n1", "n2", "ad-9"]), server.only(QUARK_SHARE).json()["fid_list"]);

    // 钩子报错：转存失败，不建分享。
    let server = quark_happy_server().await;
    let pre: &PreShare = &failing_pre_share;
    let error = server
        .run(crate::providers::quark::transfer_quark_share_with("c=1", "https://pan.quark.cn/s/abc", "0", "t", Some(pre)))
        .await
        .unwrap_err();
    assert_eq!("钩子失败", error.message);
    assert!(server.requests_to(QUARK_SHARE).is_empty());
}

#[tokio::test]
async fn baidu_pre_share_decides_which_files_are_shared() {
    let server = baidu_happy_server().await;
    let pre: &PreShare = &add_ad_file;
    let result = server
        .run(transfer_baidu_share_with("BDUSS=u1", "https://pan.baidu.com/s/1abcDEF?pwd=9x8y", "/", "合集", Some(pre)))
        .await
        .unwrap();
    assert_eq!(vec!["901".to_string(), "902".to_string(), "ad-9".to_string()], result.saved_fids);
    assert_eq!(Some(r#"["901","902","ad-9"]"#.to_string()), server.only(BAIDU_PSET).form("fid_list"));

    let server = baidu_happy_server().await;
    let pre: &PreShare = &failing_pre_share;
    let error = server
        .run(transfer_baidu_share_with("BDUSS=u1", "https://pan.baidu.com/s/1abcDEF?pwd=9x8y", "/", "合集", Some(pre)))
        .await
        .unwrap_err();
    assert_eq!("钩子失败", error.message);
    assert!(server.requests_to(BAIDU_PSET).is_empty());
}

// ———— 故障注入矩阵：每个网盘操作的每一步请求都注入各种故障 ————

async fn xunlei_happy_server() -> MockServer {
    let server = MockServer::start().await;
    server
        .on("GET", XUNLEI_SHARE, json!({ "share_status": "OK", "pass_code_token": "pct-1", "files": [{ "id": "src-a", "name": "a", "kind": "drive#file" }] }))
        .on("POST", "https://api-pan.xunlei.com/drive/v1/share/restore", json!({ "restore_task_id": "rt-1" }))
        .on(
            "GET",
            "https://api-pan.xunlei.com/drive/v1/tasks/rt-1",
            json!({ "phase": "PHASE_TYPE_COMPLETE", "params": { "trace_file_ids": r#"{"src-a":"new-a"}"# } }),
        )
        .on("POST", XUNLEI_SHARE, json!({ "share_url": "https://pan.xunlei.com/s/NEW1", "pass_code": "srv9" }))
        .on("GET", XUNLEI_FILES, json!({ "files": [{ "id": "a", "name": "一", "kind": "drive#folder" }] }));
    server
}

async fn listing_server(provider: Provider) -> MockServer {
    match provider {
        Provider::Quark => {
            let server = MockServer::start().await;
            server.on("GET", QUARK_FILES, quark_ok(json!({ "list": [{ "fid": "d1", "file_name": "剧集", "dir": true }] })));
            server
        }
        Provider::Baidu => {
            let server = baidu_happy_server().await;
            server.on("GET", BAIDU_LIST, json!({ "errno": 0, "list": [{ "fs_id": 1, "server_filename": "f", "isdir": 0, "path": "/d/f" }] }));
            server
        }
        _ => xunlei_happy_server().await,
    }
}

/// 百度建分享的提取码是随机的，比较时去掉。
fn without_passcode(url: String) -> String {
    url.split("?pwd=").next().unwrap_or_default().to_string()
}

macro_rules! op {
    ($body:expr) => {
        || async move { $body }
    };
}

#[tokio::test]
async fn every_drive_operation_survives_faults_at_every_step() {
    use crate::providers::files::list_entries;
    use crate::providers::xunlei::transfer_xunlei_share;
    let mut problems = Vec::new();
    problems.extend(fault_matrix("夸克转存", quark_happy_server, op!(transfer_quark_share("c=1", "https://pan.quark.cn/s/abc?pwd=1234", "0", "t").await.map(|r| format!("{} {:?}", r.share_url, r.saved_fids))), |_, _| false).await);
    problems.extend(fault_matrix("百度转存", baidu_happy_server, op!(transfer_baidu_share("BDUSS=u1", "https://pan.baidu.com/s/1abcDEF?pwd=9x8y", "baidu:path:/d", "合集").await.map(|r| format!("{} {:?}", r.share_url, r.saved_fids))), |_, _| false).await);
    problems.extend(fault_matrix("迅雷转存", xunlei_happy_server, op!(transfer_xunlei_share(&xunlei_credential(), "https://pan.xunlei.com/s/VOshare?pwd=ab12", "xunlei:parent_id:d", "t").await.map(|r| format!("{} {:?}", r.share_url, r.saved_fids))), |_, _| false).await);

    problems.extend(fault_matrix("夸克检测分享", quark_happy_server, op!(inspect_share(Provider::Quark, "c=1", "https://pan.quark.cn/s/abc").await.map(|r| format!("{} {}", r.title, r.entries.len()))), |_, _| false).await);
    problems.extend(fault_matrix("百度检测分享", baidu_happy_server, op!(inspect_share(Provider::Baidu, "BDUSS=u1", "https://pan.baidu.com/s/1abc?pwd=9x8y").await.map(|r| format!("{} {}", r.title, r.entries.len()))), |_, _| false).await);
    problems.extend(fault_matrix("迅雷检测分享", xunlei_happy_server, op!(inspect_share(Provider::Xunlei, &xunlei_credential(), "https://pan.xunlei.com/s/VOabc").await.map(|r| format!("{} {}", r.title, r.entries.len()))), |_, _| false).await);

    problems.extend(fault_matrix("夸克建分享", quark_happy_server_for_share, op!(create_share(Provider::Quark, "c=1", &["n1".to_string()], "t").await), |_, _| false).await);
    problems.extend(fault_matrix("百度建分享", baidu_happy_server, op!(create_share(Provider::Baidu, "BDUSS=u1", &["901".to_string()], "t").await.map(without_passcode)), |_, _| false).await);
    problems.extend(fault_matrix("迅雷建分享", xunlei_happy_server, op!(create_share(Provider::Xunlei, &xunlei_credential(), &["x1".to_string()], "t").await), |_, _| false).await);

    problems.extend(fault_matrix("夸克列目录", || listing_server(Provider::Quark), op!(list_entries(Provider::Quark, "c=1", "").await.map(|r| r.iter().map(|e| e.id.clone()).collect::<Vec<_>>().join(","))), |_, _| false).await);
    problems.extend(fault_matrix("百度列目录", || listing_server(Provider::Baidu), op!(list_entries(Provider::Baidu, "BDUSS=u1", "baidu:path:/d").await.map(|r| r.iter().map(|e| e.id.clone()).collect::<Vec<_>>().join(","))), |_, _| false).await);
    problems.extend(fault_matrix("迅雷列目录", || listing_server(Provider::Xunlei), op!(list_entries(Provider::Xunlei, &xunlei_credential(), "").await.map(|r| r.iter().map(|e| e.id.clone()).collect::<Vec<_>>().join(","))), |_, _| false).await);

    // 账号登录检测：不能把故障当成另一个账号。昵称接口失败时退回默认名是可接受的。
    let accounts = |provider: Provider| async move {
        let server = MockServer::start().await;
        match provider {
            Provider::Quark => {
                server.on("GET", QUARK_FILES, quark_ok(json!({ "list": [] })));
                server.on("GET", "https://drive-pc.quark.cn/1/clouddrive/member", quark_ok(json!({ "member_info": { "nickname": "小夸" } })));
            }
            _ => {
                server.on("GET", "https://pan.baidu.com/api/quota", json!({ "errno": 0, "total": 10, "used": 1 }));
                server.on("GET", BAIDU_BDSTOKEN, json!({ "errno": 0, "result": { "bdstoken": "bd", "username": "小百" } }));
            }
        }
        server
    };
    for (name, provider) in [("夸克账号检测", Provider::Quark), ("百度账号检测", Provider::Baidu)] {
        let op = move || async move {
            crate::providers::provider_account_info(provider, "BDUSS=u1; __pus=1").await.map(|_| "已登录".to_string())
        };
        problems.extend(fault_matrix(name, || accounts(provider), op, |_, _| false).await);
    }
    assert!(problems.is_empty(), "发现 {} 处问题：\n{}", problems.len(), problems.join("\n"));
}

/// 夸克单独建分享：任务接口第一次就返回建分享任务的结果。
async fn quark_happy_server_for_share() -> MockServer {
    let server = quark_happy_server().await;
    server.on("GET", QUARK_TASK, quark_ok(json!({ "status": 2, "share_id": "share-9" })));
    server
}

#[tokio::test]
async fn baidu_shares_that_are_really_empty_differ_from_broken_responses() {
    // 列表字段存在但为空：分享确实没有文件（链接检测据此判“空分享”）。
    let server = baidu_happy_server().await;
    server.on("GET", BAIDU_WXLIST, json!({ "errno": 0, "data": { "shareid": 1, "share_uk": "2", "list": [] } }));
    let empty = server.run(inspect_share(Provider::Baidu, "BDUSS=u1", "https://pan.baidu.com/s/1abc")).await.unwrap_err();
    assert_eq!("百度分享中没有可转存文件", empty.message);
    // 连列表字段都没有：响应异常，提示重试，不能当成空分享。
    server.on("GET", BAIDU_WXLIST, json!({ "errno": 0, "data": {} }));
    let broken = server.run(inspect_share(Provider::Baidu, "BDUSS=u1", "https://pan.baidu.com/s/1abc")).await.unwrap_err();
    assert!(broken.message.contains("未返回文件列表"), "{}", broken.message);
}
