//! 本地副作用单测：上传读文件、截图/PDF/下载/trace 落盘与结果裁剪、HAR 重放、
//! browser_brief 合并、CLI 计划参数。

use std::sync::Mutex;

use serde_json::json;

use super::*;
use crate::approval::ApprovalSettings;
use crate::config::Runtime;
use crate::tools::contract;
use crate::transport::RpcTransport;

/// 按方法回固定结果的假传输，记录调用。
struct ScriptedTransport {
    calls: Mutex<Vec<(String, Value)>>,
}

impl ScriptedTransport {
    fn new() -> Self {
        Self {
            calls: Mutex::new(Vec::new()),
        }
    }

    fn calls(&self) -> Vec<(String, Value)> {
        self.calls
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .clone()
    }
}

impl RpcTransport for ScriptedTransport {
    fn call(&self, method: &str, params: &Value, _timeout_ms: u64) -> Result<Value, Failure> {
        self.calls
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .push((method.to_string(), params.clone()));
        Ok(match method {
            "session.start" => json!({"sessionId": "s-tool"}),
            "download" => json!({
                "filename": "C:/fake/dl.txt",
                "transferId": "tr_1",
                "transferBytes": 3,
                "effectState": "committed"
            }),
            "transfer.read" => json!({"dataBase64": "YWJj", "eof": true, "nextOffset": 3}),
            "transfer.release" => json!({"released": true}),
            "observe" => json!({
                "session": "s-tool",
                "url": "https://x/",
                "title": "T",
                "refs": 2,
                "observation": "@e1 X",
                "truncated": false
            }),
            "dialog.status" => json!({"pending": false, "armed": false}),
            _ => json!({}),
        })
    }
}

fn server(transport: &ScriptedTransport) -> Server<'_> {
    Server::with_runtime(
        contract(),
        transport,
        ApprovalSettings { enforced: false },
        Runtime::for_tests("target-test-local-effects"),
    )
}

fn temp_dir(prefix: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("{prefix}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("temp dir");
    dir
}

fn plan_for<'a>(
    server: &Server<'_>,
    transport: &ScriptedTransport,
    tool_name: &str,
    args: &Value,
) -> LocalPlan {
    let tool = contract().tool(tool_name).expect("tool");
    let plan = server
        .plan_local_tool(tool, args)
        .unwrap_or_else(|| panic!("{tool_name} 应走本地计划"))
        .unwrap_or_else(|failure| {
            panic!("{tool_name} 计划失败：{} {}", failure.code, failure.message)
        });
    let _ = transport;
    plan
}

#[test]
fn upload_reads_files_and_maps_target() {
    let dir = temp_dir("bb-mcp-upload");
    let file = dir.join("upload.txt");
    std::fs::write(&file, b"bridge-upload").expect("write upload");
    let transport = ScriptedTransport::new();
    let srv = server(&transport);
    let plan = plan_for(
        &srv,
        &transport,
        "browser_upload",
        &json!({"target": "#hidden-file", "files": [file.to_string_lossy()]}),
    );
    let LocalPlan { kind, effect } = plan;
    let LocalPlanKind::Rpc { method, params, .. } = kind else {
        panic!("upload 应走 RPC");
    };
    assert_eq!(method, "upload");
    assert!(matches!(effect, LocalEffect::None));
    assert_eq!(params["selector"], "#hidden-file");
    assert_eq!(params["session"], "s-tool");
    assert_eq!(params["files"][0]["name"], "upload.txt");
    assert_eq!(params["files"][0]["mime"], "text/plain");
    assert_eq!(params["files"][0]["base64"], b64::encode(b"bridge-upload"));
    assert_eq!(params["paths"][0], file.to_string_lossy().as_ref());
    assert!(params.get("ref").is_none());
    // 先建默认会话，再调 upload。
    let calls = transport.calls();
    assert_eq!(calls[0].0, "session.start");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn upload_ref_target_uses_ref_and_missing_file_fails() {
    let transport = ScriptedTransport::new();
    let srv = server(&transport);
    let dir = temp_dir("bb-mcp-upload-ref");
    let file = dir.join("a.json");
    std::fs::write(&file, b"{}").expect("write");
    let tool = contract().tool("browser_upload").unwrap();
    let plan = srv
        .plan_local_tool(
            tool,
            &json!({"target": "@e7", "files": [file.to_string_lossy()], "session": "s-explicit"}),
        )
        .unwrap()
        .unwrap();
    let LocalPlan { kind, .. } = plan;
    let LocalPlanKind::Rpc { params, .. } = kind else {
        panic!("upload 应走 RPC");
    };
    assert_eq!(params["ref"], "@e7");
    assert!(params.get("selector").is_none());
    assert_eq!(params["files"][0]["mime"], "application/json");
    // session 显式给出：不再 session.start。
    assert!(transport.calls().is_empty());

    let failure = srv
        .plan_local_tool(
            tool,
            &json!({"target": "#x", "files": [dir.join("nope.txt").to_string_lossy()]}),
        )
        .unwrap()
        .unwrap_err();
    assert_eq!(failure.code, "E_BAD_ARG");
    assert!(failure.message.contains("读取文件失败"));
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn screenshot_plan_and_out_effect() {
    let dir = temp_dir("bb-mcp-shot");
    let out = dir.join("nested").join("shot.png");
    let transport = ScriptedTransport::new();
    let srv = server(&transport);
    let plan = plan_for(
        &srv,
        &transport,
        "browser_screenshot",
        &json!({
            "out": out.to_string_lossy(),
            "full_page": true,
            "tile_size": 512,
            "stale_attempts": 2,
            "session": "s-explicit"
        }),
    );
    let LocalPlan { kind, effect } = plan;
    let LocalPlanKind::Rpc { method, params, .. } = kind else {
        panic!("screenshot 应走 RPC");
    };
    assert_eq!(method, "screenshot");
    assert_eq!(params["fullPage"], true);
    assert_eq!(params["tileSize"], 512);
    assert_eq!(params["staleAttempts"], 2);
    assert_eq!(params["session"], "s-explicit");
    assert!(params.get("out").is_none());

    let bytes = b"\x89PNG\r\n\x1a\nfake-image-data";
    let payload = json!({
        "dataUrl": format!("data:image/png;base64,{}", b64::encode(bytes)),
        "width": 10,
        "height": 20,
        "tiles": 2,
        "complete": true
    });
    let result = srv
        .apply_local_effect(effect, payload)
        .expect("screenshot out");
    assert_eq!(std::fs::read(&out).expect("shot file"), bytes);
    assert_eq!(result["ok"], true);
    assert_eq!(
        result["tile_size"], 512,
        "daemon 未给 tile_size 时用请求值兜底"
    );
    assert_eq!(result["bytes"], bytes.len());
    assert_eq!(result["path"], out.to_string_lossy().as_ref());
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn pdf_plan_maps_pages_and_out_effect() {
    let dir = temp_dir("bb-mcp-pdf");
    let out = dir.join("doc.pdf");
    let transport = ScriptedTransport::new();
    let srv = server(&transport);
    let plan = plan_for(
        &srv,
        &transport,
        "browser_pdf",
        &json!({
            "out": out.to_string_lossy(),
            "page_ranges": "1",
            "margins": {"top": 0.5, "bottom": 0.5, "left": 0.5, "right": 0.5},
            "scale": 1,
            "session": "s-explicit"
        }),
    );
    let LocalPlan { kind, effect } = plan;
    let LocalPlanKind::Rpc { method, params, .. } = kind else {
        panic!("pdf 应走 RPC");
    };
    assert_eq!(method, "pdf");
    assert_eq!(params["pages"], "1");
    assert_eq!(params["printBackground"], true);
    assert_eq!(params["landscape"], false);
    assert_eq!(params["margins"]["top"], 0.5);
    assert_eq!(params["scale"], 1);

    let bytes = b"%PDF-1.4 fake";
    let result = srv
        .apply_local_effect(effect, json!({"base64": b64::encode(bytes), "bytes": 3}))
        .expect("pdf out");
    assert_eq!(std::fs::read(&out).expect("pdf file"), bytes);
    assert_eq!(result["ok"], true);
    assert_eq!(result["bytes"], bytes.len());
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn download_plan_reads_transfer_and_releases_staging() {
    let dir = temp_dir("bb-mcp-download");
    let out = dir.join("dl.txt");
    let transport = ScriptedTransport::new();
    let srv = server(&transport);
    let plan = plan_for(
        &srv,
        &transport,
        "browser_download",
        &json!({"target": "#dl", "out": out.to_string_lossy(), "session": "s-explicit"}),
    );
    let LocalPlan { kind, effect } = plan;
    let LocalPlanKind::Rpc { method, params, .. } = kind else {
        panic!("download 应走 RPC");
    };
    assert_eq!(method, "download");
    assert_eq!(params["selector"], "#dl");
    assert_eq!(params["session"], "s-explicit");
    assert!(params.get("out").is_none(), "out 只用于本地落盘");

    let result = srv
        .apply_local_effect(
            effect,
            json!({
                "filename": "C:/fake/dl.txt",
                "transferId": "tr_1",
                "transferBytes": 3,
                "effectState": "committed"
            }),
        )
        .expect("download out");
    assert_eq!(std::fs::read(&out).expect("download file"), b"abc");
    assert_eq!(result["transferReleased"], true);
    assert_eq!(result["browserPath"], "C:/fake/dl.txt");
    assert_eq!(result["path"], out.to_string_lossy().as_ref());
    assert_eq!(result["effectState"], "committed");
    let calls = transport.calls();
    let methods: Vec<&str> = calls.iter().map(|(method, _)| method.as_str()).collect();
    assert_eq!(methods, vec!["transfer.read", "transfer.release"]);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn download_requires_target_or_url_and_refuses_existing_out() {
    let dir = temp_dir("bb-mcp-download-bad");
    let out = dir.join("exists.txt");
    std::fs::write(&out, b"old").expect("write");
    let transport = ScriptedTransport::new();
    let srv = server(&transport);
    let tool = contract().tool("browser_download").unwrap();
    let failure = srv
        .plan_local_tool(tool, &json!({"out": out.to_string_lossy()}))
        .unwrap()
        .unwrap_err();
    assert_eq!(failure.code, "E_BAD_ARG");
    assert!(failure.message.contains("target 或 url"));
    let failure = srv
        .plan_local_tool(
            tool,
            &json!({"target": "#dl", "out": out.to_string_lossy()}),
        )
        .unwrap()
        .unwrap_err();
    assert_eq!(failure.code, "E_EXISTS");
    assert!(transport.calls().is_empty(), "预检失败不触达 daemon");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn trace_stop_strips_trace_and_writes_output() {
    let dir = temp_dir("bb-mcp-trace");
    let out = dir.join("trace.json");
    let transport = ScriptedTransport::new();
    let srv = server(&transport);
    let plan = plan_for(
        &srv,
        &transport,
        "browser_trace_stop",
        &json!({"session": "s-explicit", "output": out.to_string_lossy()}),
    );
    let LocalPlan { kind, effect } = plan;
    let LocalPlanKind::Rpc { method, params, .. } = kind else {
        panic!("trace.stop 应走 RPC");
    };
    assert_eq!(method, "trace.stop");
    assert_eq!(params["session"], "s-explicit");
    let result = srv
        .apply_local_effect(effect, json!({"trace": "[1,2]", "summary": {"events": 1}}))
        .expect("trace out");
    assert!(result.get("trace").is_none(), "trace 不应进结果文本");
    assert_eq!(result["summary"]["events"], 1);
    assert_eq!(result["path"], out.to_string_lossy().as_ref());
    assert_eq!(result["bytes"], 5);
    assert_eq!(std::fs::read_to_string(&out).unwrap(), "[1,2]");

    // 未指定 output：仍去掉 trace。
    let effect = LocalEffect::TraceOut { output: None };
    let result = srv
        .apply_local_effect(effect, json!({"trace": "x", "ok": true}))
        .expect("strip trace");
    assert!(result.get("trace").is_none());
    assert_eq!(result["ok"], true);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn brief_plan_merges_observe_and_dialog() {
    let transport = ScriptedTransport::new();
    let srv = server(&transport);
    let plan = plan_for(&srv, &transport, "browser_brief", &json!({}));
    let LocalPlan { kind, effect } = plan;
    assert!(matches!(effect, LocalEffect::None));
    let LocalPlanKind::Value(value) = kind else {
        panic!("brief 应直接给结果");
    };
    assert_eq!(value["session"], "s-tool");
    assert_eq!(value["page"]["url"], "https://x/");
    assert_eq!(value["page"]["title"], "T");
    assert_eq!(value["observation"]["text"], "@e1 X");
    assert_eq!(value["observation"]["refs"], 2);
    assert_eq!(value["observation"]["truncated"], false);
    assert_eq!(value["dialog"]["pending"], false);
    assert_eq!(value["dialog"]["armed"], false);
    assert!(value["dialog"]["type"].is_null());
    assert_eq!(value["next"][0], "click @eN");
    let calls = transport.calls();
    let methods: Vec<&str> = calls.iter().map(|(method, _)| method.as_str()).collect();
    assert_eq!(methods, vec!["session.start", "observe", "dialog.status"]);
    let observe_params = &calls[1].1;
    assert_eq!(observe_params["maxTokens"], 1200);
    assert_eq!(observe_params["probeHover"], false);
    assert_eq!(observe_params["session"], "s-tool");
}

#[test]
fn network_replay_har_reads_file_and_builds_request() {
    let dir = temp_dir("bb-mcp-har");
    let har_path = dir.join("debug.har");
    let har = json!({
        "log": {
            "version": "1.2",
            "entries": [
                {
                    "request": {
                        "method": "post",
                        "url": "https://example.test/api/ping",
                        "headers": [
                            {"name": "content-type", "value": "application/json"},
                            {"name": "x-test", "value": "1"}
                        ],
                        "postData": {"text": "{\"a\":1}"}
                    }
                }
            ]
        }
    });
    std::fs::write(&har_path, serde_json::to_string(&har).unwrap()).expect("write har");
    let transport = ScriptedTransport::new();
    let srv = server(&transport);
    let plan = plan_for(
        &srv,
        &transport,
        "browser_network_replay_har",
        &json!({"file": har_path.to_string_lossy(), "entry": 0, "session": "s-explicit"}),
    );
    let LocalPlan { kind, effect } = plan;
    assert!(matches!(effect, LocalEffect::None));
    let LocalPlanKind::Rpc { method, params, .. } = kind else {
        panic!("network.replay 应走 RPC");
    };
    assert_eq!(method, "network.replay");
    assert_eq!(params["id"], 0);
    assert_eq!(params["session"], "s-explicit");
    assert_eq!(params["request"]["url"], "https://example.test/api/ping");
    assert_eq!(params["request"]["method"], "POST");
    assert_eq!(
        params["request"]["headers"]["content-type"],
        "application/json"
    );
    assert_eq!(params["request"]["headers"]["x-test"], "1");
    assert_eq!(params["request"]["body"], "{\"a\":1}");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn longshot_recover_plan_and_effect() {
    let dir = temp_dir("bb-mcp-longshot");
    let out = dir.join("long.png");
    let transport = ScriptedTransport::new();
    let srv = server(&transport);
    let plan = plan_for(
        &srv,
        &transport,
        "browser_longshot_recover",
        &json!({"longshot_id": "ls-1", "out": out.to_string_lossy(), "session": "s-explicit"}),
    );
    let LocalPlan { kind, effect } = plan;
    let LocalPlanKind::Rpc { method, params, .. } = kind else {
        panic!("longshot.recover 应走 RPC");
    };
    assert_eq!(method, "longshot.recover");
    assert_eq!(params["longshotId"], "ls-1");
    assert_eq!(params["session"], "s-explicit");
    let bytes = b"\x89PNG\r\n\x1a\nlong";
    let result = srv
        .apply_local_effect(
            effect,
            json!({"dataUrl": format!("data:image/png;base64,{}", b64::encode(bytes)), "width": 5, "height": 6, "tiles": 3, "complete": true}),
        )
        .expect("longshot out");
    assert_eq!(std::fs::read(&out).expect("longshot file"), bytes);
    assert_eq!(result["ok"], true);
    assert_eq!(result["width"], 5);
    assert_eq!(result["tiles"], 3);
    assert_eq!(result["bytes"], bytes.len());
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn debug_har_plan_uses_session_and_cli() {
    let transport = ScriptedTransport::new();
    let srv = server(&transport);
    let dir = temp_dir("bb-mcp-debug-har");
    let out = dir.join("debug.har");
    let plan = plan_for(
        &srv,
        &transport,
        "browser_debug_har",
        &json!({"out": out.to_string_lossy(), "session": "s-explicit"}),
    );
    let LocalPlan { kind, .. } = plan;
    let LocalPlanKind::Cli { args } = kind else {
        panic!("debug har 应走 CLI");
    };
    assert_eq!(
        args,
        vec![
            "debug",
            "har",
            "--output",
            out.to_string_lossy().as_ref(),
            "--session",
            "s-explicit"
        ]
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn cli_backed_tools_build_cli_arguments() {
    let transport = ScriptedTransport::new();
    let srv = server(&transport);
    let plan = plan_for(
        &srv,
        &transport,
        "browser_video_info",
        &json!({"input": "clip.mp4"}),
    );
    let LocalPlan { kind, .. } = plan;
    let LocalPlanKind::Cli { args } = kind else {
        panic!("video info 应走 CLI");
    };
    assert_eq!(args, vec!["video", "info", "clip.mp4"]);

    let plan = plan_for(
        &srv,
        &transport,
        "browser_video_trim",
        &json!({"input": "in.mp4", "out": "out.mp4", "start": "0s", "end": "1s"}),
    );
    let LocalPlan { kind, .. } = plan;
    let LocalPlanKind::Cli { args } = kind else {
        panic!("video trim 应走 CLI");
    };
    assert_eq!(
        args,
        vec!["video", "trim", "in.mp4", "--out", "out.mp4", "--start", "0s", "--end", "1s"]
    );

    let plan = plan_for(
        &srv,
        &transport,
        "browser_video_split",
        &json!({"input": "in.mp4", "out_dir": "parts", "parts": 2}),
    );
    let LocalPlan { kind, .. } = plan;
    let LocalPlanKind::Cli { args } = kind else {
        panic!("video split 应走 CLI");
    };
    assert_eq!(
        args,
        vec![
            "video",
            "split",
            "in.mp4",
            "--out-dir",
            "parts",
            "--parts",
            "2"
        ]
    );

    let plan = plan_for(
        &srv,
        &transport,
        "browser_video_merge",
        &json!({"inputs": ["a.mp4", "b.mp4"], "out": "m.mp4"}),
    );
    let LocalPlan { kind, .. } = plan;
    let LocalPlanKind::Cli { args } = kind else {
        panic!("video merge 应走 CLI");
    };
    assert_eq!(
        args,
        vec!["video", "merge", "a.mp4", "b.mp4", "--out", "m.mp4"]
    );

    let plan = plan_for(
        &srv,
        &transport,
        "browser_debug_har_import",
        &json!({"file": "in.har", "out": "archive.json", "name": "demo"}),
    );
    let LocalPlan { kind, .. } = plan;
    let LocalPlanKind::Cli { args } = kind else {
        panic!("har-import 应走 CLI");
    };
    assert_eq!(
        args,
        vec![
            "debug",
            "har-import",
            "in.har",
            "--output",
            "archive.json",
            "--name",
            "demo"
        ]
    );
    assert!(transport.calls().is_empty(), "CLI 计划阶段不触达 daemon");
}

#[test]
fn cli_json_parser_accepts_envelope_or_last_line() {
    assert_eq!(
        parse_cli_json("{\"ok\":true,\"result\":{\"a\":1}}").unwrap()["result"]["a"],
        1
    );
    assert_eq!(
        parse_cli_json("log line\n{\"ok\":true,\"result\":{\"b\":2}}\n").unwrap()["result"]["b"],
        2
    );
    assert!(parse_cli_json("not json").is_none());
    assert!(parse_cli_json("").is_none());
}
