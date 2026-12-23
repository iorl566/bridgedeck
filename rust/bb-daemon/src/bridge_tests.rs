//! `bridge` 单测：归属判定与"无扩展/无会话"错误路径（不联网）。

use super::*;
use crate::state::DaemonState;
use serde_json::json;

fn state() -> DaemonState {
    let dir = std::env::temp_dir().join(format!("bb-bridge-{}", crate::random::random_token_hex()));
    std::fs::create_dir_all(&dir).expect("临时目录");
    DaemonState::with_token(1234, dir, "t".to_string())
}

#[test]
fn identifies_extension_methods() {
    assert!(is_extension_method("click"));
    assert!(is_extension_method("observe"));
    assert!(is_extension_method("tab.list"));
    assert!(!is_extension_method("status"));
    assert!(!is_extension_method("settings.get"));
    assert!(!is_extension_method("not.a.method"));
}

#[test]
fn required_param_is_checked_before_browser() {
    // navigate 的 schema 要求 url：缺 url 应先报 E_BAD_ARG，而不是 E_NO_BROWSER
    let response = forward(&state(), "navigate", &json!({}));
    assert_eq!(response.payload["error"]["code"], "E_BAD_ARG");
}

#[test]
fn session_method_without_session_reports_no_session() {
    let response = forward(&state(), "click", &json!({"ref": "@e1"}));
    assert_eq!(response.payload["error"]["code"], "E_NO_SESSION");
}

#[test]
fn session_method_with_unknown_session_reports_no_session() {
    let response = forward(
        &state(),
        "click",
        &json!({"ref": "@e1", "session": "s-unknown"}),
    );
    assert_eq!(response.payload["error"]["code"], "E_NO_SESSION");
}

#[test]
fn instance_method_without_extension_reports_no_browser() {
    let response = forward(&state(), "tab.list", &json!({}));
    assert_eq!(response.payload["error"]["code"], "E_NO_BROWSER");
}

#[test]
fn extension_error_codes_pass_through() {
    // 扩展返回的错误码应原样透传（含新码），不能被压平成 E_INTERNAL。
    let response = RpcResponse::error(200, "E_SOMETHING_NEW", "x");
    assert_eq!(response.payload["error"]["code"], "E_SOMETHING_NEW");
    let response = RpcResponse::error(200, "E_CURSOR_STALE", "x");
    assert_eq!(response.payload["error"]["code"], "E_CURSOR_STALE");
}

#[test]
fn handoff_removes_target_from_waiters_and_resets_lease() {
    let registry = crate::tab_control::ControlRegistry::new();
    registry.register(1, "a");
    registry.register(1, "b");
    registry
        .claim(1, "a", Some(60_000), None, false, None, 0, false)
        .expect("a 拿到控制权");
    let queued = registry
        .claim(1, "b", None, None, true, None, 0, false)
        .expect("b 排队");
    assert_eq!(
        queued["control"]["waiterCount"], 1,
        "b 应在等待队列：{queued}"
    );
    let handed = registry.handoff(1, "a", "b").expect("handoff 到 b");
    assert_eq!(handed["holder"], "b", "{handed}");
    let view = handed["control"].clone();
    let waiters = view["waiters"].as_array().cloned().unwrap_or_default();
    assert!(
        !waiters.iter().any(|waiter| waiter["session"] == "b"),
        "交接目标不应继续留在等待队列（I3）：{view}"
    );
    assert_eq!(view["leaseExpiresAt"], 0, "交接后不应继承旧租约：{view}");
}

#[test]
fn stop_session_detaches_tab_control_and_falls_back_to_remaining_session() {
    let state = state();
    let tab_id = 500_u64;
    let session_a = "sess-a";
    let session_b = "sess-b";
    state.put_session_record(
        session_a,
        json!({"sessionId": session_a, "tabId": tab_id, "state": "ready"}),
    );
    state.put_session_record(
        session_b,
        json!({"sessionId": session_b, "tabId": tab_id, "state": "ready"}),
    );
    // 两个会话都加入同 tab；A 先登记成为 primary，并拿到控制权。
    state.controls().register(tab_id, session_a);
    state.controls().register(tab_id, session_b);
    state
        .controls()
        .claim(tab_id, session_a, None, None, false, None, 0, false)
        .expect("A 应拿到控制权");

    let stopped = stop_session(&state, &json!({"session": session_a}), false);
    assert_eq!(stopped.payload["ok"], true, "{stopped:?}");
    assert_eq!(stopped.payload["result"]["borrowed"], false);
    assert_eq!(
        stopped.payload["result"]["handedOff"],
        serde_json::Value::Null
    );

    // 关键断言：stop 必须解绑 tab 控制权（修复前 detach 永不执行）。
    let status = state.controls().status(tab_id, session_b);
    assert_eq!(
        status["holder"], session_b,
        "A 退出后控制权应回落到剩余会话 B：{status}"
    );
    assert_eq!(status["primary"], session_b, "{status}");
    assert_eq!(
        status["sessionCount"], 1,
        "A 必须已从 tab 控制表解绑：{status}"
    );
}

#[test]
fn queue_bypass_methods_match_waits() {
    for method in [
        "operation.await",
        "operation.cancel",
        "record.await",
        "dialog.status",
        "dialog.accept",
        "dialog.dismiss",
        "cooperate.wait",
        "cooperate.handback",
        "cooperate.sync",
        "wait-for-navigation",
        "debug.fetch_probe",
        "request-help",
        "session.pause",
        "session.resume",
        "session.rebind",
    ] {
        assert!(super::bypasses_queue(method), "{method} 应旁路会话队列");
    }
    for method in ["click", "fill", "record.start", "record.status", "observe"] {
        assert!(!super::bypasses_queue(method), "{method} 应进入会话队列");
    }
}
