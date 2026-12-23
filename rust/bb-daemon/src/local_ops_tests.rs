//! `local_ops` 单测：错误码与 payload 形状（不联网、不写用户目录）。

use super::*;
use crate::state::DaemonState;
use serde_json::json;

fn state() -> DaemonState {
    let dir = std::env::temp_dir().join(format!(
        "bb-local-ops-{}",
        crate::random::random_token_hex()
    ));
    std::fs::create_dir_all(&dir).expect("临时目录");
    DaemonState::with_token(1234, dir, "t".to_string())
}

#[test]
fn browsers_is_empty_without_extension() {
    let response = dispatch(&state(), "browsers", &json!({})).expect("应处理 browsers");
    assert_eq!(response.payload["ok"], true);
    assert_eq!(response.payload["result"]["browsers"], json!([]));
}

#[test]
fn session_start_is_handled_by_bridge_not_local_ops() {
    // session.start 现在由 bridge 转发给扩展；local_ops 不再认领它
    assert!(dispatch(&state(), "session.start", &json!({})).is_none());
    // 无扩展时 bridge 的对外表现仍是 E_NO_BROWSER（与 Node 一致，见 bridge_tests）
}

#[test]
fn session_stop_reports_no_session() {
    let response = dispatch(&state(), "session.stop", &json!({})).expect("应处理 session.stop");
    assert_eq!(response.payload["error"]["code"], "E_NO_SESSION");
}

#[test]
fn session_stop_all_is_ok_with_zero_count() {
    let response =
        dispatch(&state(), "session.stop_all", &json!({})).expect("应处理 session.stop_all");
    assert_eq!(response.payload["result"]["count"], 0);
}

#[test]
fn pair_create_returns_link_and_expiry() {
    let response = dispatch(&state(), "pair.create", &json!({})).expect("应处理 pair.create");
    let result = &response.payload["result"];
    assert!(result["code"].as_str().unwrap_or("").len() >= 6);
    // 与 Node `pairing.mjs` 同形：link = url + '#' + token
    let link = result["link"].as_str().unwrap_or("");
    assert!(
        link.starts_with("ws://127.0.0.1:"),
        "link 应是 ws url 前缀：{link}"
    );
    assert!(link.contains('#'), "link 应带 #token：{link}");
    assert!(
        result["url"].as_str().unwrap_or("").starts_with("ws://"),
        "url 字段"
    );
    assert!(result["expiresAt"].as_i64().unwrap_or(0) > 0);
}

#[test]
fn pair_redeem_invalid_code() {
    let response = dispatch(&state(), "pair.redeem", &json!({})).expect("应处理 pair.redeem");
    assert!(
        response.payload["error"]["code"].is_string(),
        "redeem 无效码要有错误信封"
    );
}

#[test]
fn unknown_method_is_not_claimed() {
    assert!(dispatch(&state(), "not.a.method", &json!({})).is_none());
}

#[test]
fn audit_list_reads_home_dir() {
    let state = state();
    std::fs::create_dir_all(state.home().join("audit")).expect("审计目录");
    std::fs::write(
        state.home().join("audit").join("2026-12-01.jsonl"),
        "{\"ts\":1,\"id\":\"a\"}\n{\"ts\":2,\"id\":\"b\"}\n",
    )
    .expect("写审计");
    let response = dispatch(&state, "audit.list", &json!({})).expect("应处理 audit.list");
    assert_eq!(response.payload["result"]["total"], 2);
}

#[test]
fn transfer_begin_chunk_finish_read_release_via_dispatch() {
    let state = state();
    let begun = dispatch(
        &state,
        "transfer.begin",
        &json!({"name": "a.bin", "byteSize": 3, "session": "s1"}),
    )
    .expect("transfer.begin");
    let id = begun.payload["result"]["transferId"]
        .as_str()
        .expect("transferId")
        .to_string();

    let chunk = dispatch(
        &state,
        "transfer.chunk",
        &json!({"transferId": id, "offset": 0, "dataBase64": "YWJj"}),
    )
    .expect("transfer.chunk");
    assert_eq!(chunk.payload["result"]["nextOffset"], json!(3));

    let read = dispatch(
        &state,
        "transfer.read",
        &json!({"transferId": id, "offset": 0}),
    )
    .expect("transfer.read");
    assert_eq!(read.payload["result"]["dataBase64"], json!("YWJj"));

    let finished =
        dispatch(&state, "transfer.finish", &json!({"transferId": id})).expect("transfer.finish");
    assert_eq!(finished.payload["result"]["byteSize"], json!(3));

    let released =
        dispatch(&state, "transfer.release", &json!({"transferId": id})).expect("transfer.release");
    assert_eq!(released.payload["result"]["released"], json!(true));
}

#[test]
fn session_request_prepare_status_claim_cancel_via_dispatch() {
    let state = state();
    let token = format!(
        "{}:{}",
        crate::state::now_ms() + 60_000,
        "abcdEFGH_12345678"
    );
    let prepared = dispatch(
        &state,
        "session.request_prepare",
        &json!({"requestId": token, "noFocus": true}),
    )
    .expect("prepare");
    assert_eq!(
        prepared.payload["result"]["entry"]["state"],
        json!("prepared")
    );

    let status = dispatch(
        &state,
        "session.request_status",
        &json!({"requestId": token}),
    )
    .expect("status");
    assert_eq!(
        status.payload["result"]["entry"]["state"],
        json!("prepared")
    );

    // 未 ready 认领 → E_START_NOT_READY
    let claim = dispatch(
        &state,
        "session.request_claim",
        &json!({"requestId": token}),
    )
    .expect("claim");
    assert_eq!(claim.payload["error"]["code"], "E_START_NOT_READY");

    let cancelled = dispatch(
        &state,
        "session.request_cancel",
        &json!({"requestId": token}),
    )
    .expect("cancel");
    assert_eq!(
        cancelled.payload["result"]["entry"]["state"],
        json!("cancelled")
    );
}

#[test]
fn operations_get_reads_audit_entry_by_id() {
    let state = state();
    std::fs::create_dir_all(state.home().join("audit")).expect("审计目录");
    std::fs::write(
        state.home().join("audit").join("2026-12-01.jsonl"),
        "{\"id\":\"op_1\",\"ts\":10,\"method\":\"navigate\"}\n{\"id\":\"op_2\",\"ts\":11}\n",
    )
    .expect("写审计");
    let found = dispatch(&state, "operations.get", &json!({"id": "op_1"})).expect("operations.get");
    assert_eq!(
        found.payload["result"]["entry"]["method"],
        json!("navigate")
    );
    let missing =
        dispatch(&state, "operations.get", &json!({"id": "nope"})).expect("operations.get missing");
    assert_eq!(missing.payload["error"]["code"], "E_NOT_FOUND");
    let missing_arg = dispatch(&state, "operations.get", &json!({})).expect("缺 id");
    assert_eq!(missing_arg.payload["error"]["code"], "E_BAD_ARG");
}
