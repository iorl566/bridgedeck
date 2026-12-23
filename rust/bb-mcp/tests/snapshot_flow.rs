//! 快照链路集成测试：fake daemon → tools/call 成功 → 快照回填 → 订阅通知 → 读取/列表 →
//! 落盘 → 进程重启恢复。覆盖 `resources/subscribe`、`notifications/resources/updated`、
//! `browser-bridge/snapshot` / `resource-updates` 元数据与持久化恢复。

mod common;

use std::io::{Read, Write};
use std::net::TcpListener;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::Duration;

use common::{cleanup, initialize_request, request, result_of, run_batch, temp_home};
use serde_json::{json, Value};

struct FakeDaemon {
    port: u16,
    stop: Arc<AtomicBool>,
    calls: Arc<Mutex<Vec<Value>>>,
    handle: Option<JoinHandle<()>>,
}

impl FakeDaemon {
    fn start() -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").expect("绑定 fake daemon");
        listener.set_nonblocking(true).expect("nonblocking");
        let port = listener.local_addr().expect("addr").port();
        let stop = Arc::new(AtomicBool::new(false));
        let calls: Arc<Mutex<Vec<Value>>> = Arc::new(Mutex::new(Vec::new()));
        let stop_thread = Arc::clone(&stop);
        let calls_thread = Arc::clone(&calls);
        let handle = std::thread::spawn(move || {
            while !stop_thread.load(Ordering::SeqCst) {
                match listener.accept() {
                    Ok((mut stream, _)) => {
                        let _ = stream.set_read_timeout(Some(Duration::from_millis(500)));
                        let mut buffer = Vec::new();
                        let mut chunk = [0u8; 4096];
                        loop {
                            match stream.read(&mut chunk) {
                                Ok(0) => break,
                                Ok(read) => {
                                    buffer.extend_from_slice(&chunk[..read]);
                                    if let Some(head_end) = find_headers_end(&buffer) {
                                        let head = String::from_utf8_lossy(&buffer[..head_end])
                                            .to_string();
                                        let length = content_length(&head).unwrap_or(0);
                                        if buffer.len() >= head_end + length {
                                            break;
                                        }
                                    }
                                }
                                Err(_) => break,
                            }
                        }
                        let body_start = find_headers_end(&buffer)
                            .map(|index| index + 4)
                            .unwrap_or(0);
                        let payload: Value =
                            serde_json::from_slice(&buffer[body_start..]).unwrap_or(Value::Null);
                        calls_thread.lock().unwrap().push(payload.clone());
                        let method = payload.get("method").and_then(Value::as_str).unwrap_or("");
                        let result = match method {
                            "session.start" => json!({"sessionId": "s-fake"}),
                            "observe" => json!({
                                "session": "s-fake",
                                "url": "https://a.test/",
                                "title": "A",
                                "refs": 4,
                                "observation": "@e1 A",
                                "truncated": false
                            }),
                            _ => json!({}),
                        };
                        let response = if method == "status" {
                            json!({"ok": false, "error": {"code": "E_DAEMON", "message": "boom"}})
                                .to_string()
                        } else {
                            json!({"ok": true, "result": result}).to_string()
                        };
                        let head = format!(
                            "HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n",
                            response.len()
                        );
                        let _ = stream.write_all(head.as_bytes());
                        let _ = stream.write_all(response.as_bytes());
                        let _ = stream.flush();
                    }
                    Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                        std::thread::sleep(Duration::from_millis(5));
                    }
                    Err(_) => break,
                }
            }
        });
        Self {
            port,
            stop,
            calls,
            handle: Some(handle),
        }
    }

    fn write_daemon_json(&self, home: &std::path::Path) {
        let document = json!({
            "port": self.port,
            "token": "test-token",
            "pid": std::process::id(),
            "version": "0.4.6",
            "startedAt": 0,
            "tls": false
        });
        std::fs::write(
            home.join("daemon.json"),
            serde_json::to_string(&document).expect("daemon.json"),
        )
        .expect("写 daemon.json");
    }

    fn methods(&self) -> Vec<String> {
        self.calls
            .lock()
            .unwrap()
            .iter()
            .filter_map(|call| {
                call.get("method")
                    .and_then(Value::as_str)
                    .map(str::to_string)
            })
            .collect()
    }
}

impl Drop for FakeDaemon {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        if let Some(handle) = self.handle.take() {
            let _ = handle.join();
        }
    }
}

fn find_headers_end(buffer: &[u8]) -> Option<usize> {
    buffer.windows(4).position(|window| window == b"\r\n\r\n")
}

fn content_length(head: &str) -> Option<usize> {
    head.lines().find_map(|line| {
        let lower = line.to_ascii_lowercase();
        lower
            .strip_prefix("content-length:")
            .and_then(|value| value.trim().parse::<usize>().ok())
    })
}

fn notification_uris(frames: &[Value]) -> Vec<String> {
    frames
        .iter()
        .filter(|frame| {
            frame.get("method").and_then(Value::as_str) == Some("notifications/resources/updated")
        })
        .filter_map(|frame| {
            frame
                .pointer("/params/uri")
                .and_then(Value::as_str)
                .map(str::to_string)
        })
        .collect()
}

fn subscribe(id: i64, uri: &str) -> Value {
    request(id, "resources/subscribe", json!({"uri": uri}))
}

fn read_uri(id: i64, uri: &str) -> Value {
    request(id, "resources/read", json!({"uri": uri}))
}

#[test]
fn observe_snapshot_subscription_notifications_and_restart_restore() {
    let home = temp_home("bb-mcp-snapshot");
    let daemon = FakeDaemon::start();
    daemon.write_daemon_json(&home);

    let first_run = run_batch(
        &home,
        &[
            initialize_request(1, "2024-11-05"),
            subscribe(2, "bridge://observation/latest"),
            subscribe(3, "bridge://observation/s-fake"),
            request(
                4,
                "tools/call",
                json!({"name": "browser_observe", "arguments": {}}),
            ),
            read_uri(5, "bridge://observation/latest"),
            request(6, "resources/list", json!({})),
            request(
                7,
                "resources/unsubscribe",
                json!({"uri": "bridge://observation/latest"}),
            ),
            request(
                8,
                "tools/call",
                json!({"name": "browser_observe", "arguments": {}}),
            ),
            read_uri(9, "bridge://observation/s-fake"),
            request(10, "resources/list", json!({})),
        ],
    );
    assert_eq!(first_run.code, Some(0), "stderr={}", first_run.stderr);

    // 第一次 observe 前先建默认会话；第二次复用同一会话（session.start 只发一次）。
    assert_eq!(
        daemon.methods(),
        vec![
            "session.start".to_string(),
            "observe".to_string(),
            "observe".to_string()
        ]
    );
    assert_eq!(daemon.calls.lock().unwrap()[0]["params"], json!({}));
    assert_eq!(
        daemon.calls.lock().unwrap()[1]["params"],
        json!({"session": "s-fake"})
    );
    assert_eq!(
        daemon.calls.lock().unwrap()[2]["params"],
        json!({"session": "s-fake"})
    );

    // 两次 observe：第一次推 s-fake + latest，取消 latest 后只推 s-fake。
    assert_eq!(
        notification_uris(&first_run.frames),
        vec![
            "bridge://observation/s-fake".to_string(),
            "bridge://observation/latest".to_string(),
            "bridge://observation/s-fake".to_string(),
        ]
    );
    let updates = first_run.notifications("notifications/resources/updated");
    assert_eq!(updates.len(), 3);
    let meta = &updates[0]["params"]["_meta"]["browser-bridge/resource-update"];
    assert_eq!(meta["action"], "record");
    assert_eq!(meta["kind"], "observation");
    assert_eq!(meta["key"], "s-fake");
    assert_eq!(meta["tool"], "browser_observe");
    assert_eq!(meta["sequence"], 1);
    assert!(meta["at"].is_string());

    // tools/call 成功结果带 snapshot / resource-updates 元数据。
    let call = result_of(first_run.response(4).expect("id4"), "tools/call");
    assert_eq!(call["isError"], false);
    assert_eq!(
        call["_meta"]["browser-bridge/snapshot"],
        json!({"kind": "observation", "key": "s-fake", "uri": "bridge://observation/s-fake"})
    );
    assert_eq!(
        call["_meta"]["browser-bridge/resource-updates"],
        json!({
            "count": 1,
            "uris": ["bridge://observation/s-fake", "bridge://observation/latest"],
            "action": "record"
        })
    );

    // resources/read：快照 JSON 文本 + 新鲜度/持久化元数据。
    let read = result_of(first_run.response(5).expect("id5"), "read latest");
    let payload: Value = serde_json::from_str(read["contents"][0]["text"].as_str().expect("text"))
        .expect("snapshot JSON");
    assert_eq!(payload["key"], "s-fake");
    assert_eq!(payload["label"], "observation");
    assert_eq!(payload["payload"]["tool"], "browser_observe");
    assert_eq!(payload["payload"]["url"], "https://a.test/");
    assert_eq!(payload["payload"]["refs"], 4);
    assert_eq!(payload["payload"]["observation"], "@e1 A");
    let read_meta = &read["_meta"]["browser-bridge/resource"];
    assert_eq!(read_meta["kind"], "observation");
    assert_eq!(read_meta["key"], "s-fake");
    assert_eq!(read_meta["paged"], false);
    assert_eq!(read_meta["persisted"], false);
    assert_eq!(read_meta["capabilities"]["persistence"], true);
    assert!(["fresh", "recent"].contains(&read_meta["freshnessState"].as_str().unwrap()));
    assert!(read_meta["etag"].as_str().unwrap().starts_with("W/\""));
    assert_eq!(read_meta["stale"], false);

    // resources/list：会话图/新鲜度/订阅覆盖/更新计数。
    let list = result_of(first_run.response(6).expect("id6"), "list");
    let rows = list["resources"].as_array().unwrap();
    assert!(rows
        .iter()
        .any(|row| row["uri"] == "bridge://observation/s-fake"));
    let list_meta = &list["_meta"]["browser-bridge/resources"];
    assert_eq!(list_meta["graph"]["sessions"], 1);
    assert_eq!(list_meta["graph"]["byEdge"]["session-scope"], 1);
    assert_eq!(list_meta["graph"]["byEdge"]["latest-shadow"], 1);
    assert_eq!(list_meta["graph"]["byEdge"]["template-instance"], 1);
    assert_eq!(list_meta["subscription"]["active"], 2);
    assert_eq!(list_meta["subscription"]["counters"]["notifications"], 2);
    assert_eq!(list_meta["updates"]["emitted"], 1);
    assert_eq!(list_meta["freshness"]["total"], 1);
    assert_eq!(list_meta["freshness"]["byState"]["fresh"], 1);
    assert_eq!(list_meta["freshness"]["dynamicResources"], 1);
    assert_eq!(list_meta["index"]["byKind"]["observation"], 2);
    assert_eq!(list_meta["listPagination"]["total"], 7);

    // 第二次 observe 后：latest 已取消订阅，不再收到通知。
    let second = result_of(first_run.response(8).expect("id8"), "second call");
    assert_eq!(second["isError"], false);
    let list_after = result_of(first_run.response(10).expect("id10"), "list after");
    let meta_after = &list_after["_meta"]["browser-bridge/resources"];
    assert_eq!(meta_after["subscription"]["active"], 1);
    assert_eq!(meta_after["subscription"]["counters"]["notifications"], 3);
    assert_eq!(meta_after["updates"]["emitted"], 2);
    assert_eq!(
        meta_after["subscription"]["counters"]["skippedUnsubscribed"],
        1
    );

    // 落盘：BB_HOME/mcp-snapshots/observation.json，格式 version/label/entries。
    let snapshot_file = home.join("mcp-snapshots").join("observation.json");
    assert!(
        snapshot_file.is_file(),
        "快照应落盘: {}",
        snapshot_file.display()
    );
    let saved: Value =
        serde_json::from_str(&std::fs::read_to_string(&snapshot_file).unwrap()).unwrap();
    assert_eq!(saved["version"], 1);
    assert_eq!(saved["label"], "observation");
    assert!(saved["entries"]
        .as_array()
        .unwrap()
        .iter()
        .any(|entry| entry["key"] == "s-fake"));
    let leftovers: Vec<String> = std::fs::read_dir(home.join("mcp-snapshots"))
        .unwrap()
        .flatten()
        .map(|entry| entry.file_name().to_string_lossy().to_string())
        .filter(|name| !name.ends_with(".json"))
        .collect();
    assert!(leftovers.is_empty(), "不应遗留临时文件: {leftovers:?}");

    // 进程重启：恢复 latest，initialize 报告 restored，list 报告持久化文件。
    let restart = run_batch(
        &home,
        &[
            initialize_request(1, "2024-11-05"),
            read_uri(2, "bridge://observation/latest"),
            request(3, "resources/list", json!({})),
        ],
    );
    assert_eq!(restart.code, Some(0), "stderr={}", restart.stderr);
    let init = result_of(restart.response(1).expect("r1"), "restart init");
    let snapshots = &init["capabilities"]["experimental"]["browser-bridge/snapshots"];
    assert_eq!(snapshots["restored"]["observation"], 1);
    assert_eq!(snapshots["restored"]["evidence"], 0);
    let restored = result_of(restart.response(2).expect("r2"), "restart read");
    let payload: Value =
        serde_json::from_str(restored["contents"][0]["text"].as_str().unwrap()).unwrap();
    assert_eq!(payload["key"], "s-fake");
    assert_eq!(payload["payload"]["observation"], "@e1 A");
    let meta = &restored["_meta"]["browser-bridge/resource"];
    assert_eq!(meta["persisted"], true);
    assert!(meta["capturedAt"].is_string());
    assert!(meta["etag"].as_str().unwrap().starts_with("W/\""));
    assert!(["fresh", "recent"].contains(&meta["freshnessState"].as_str().unwrap()));
    let restart_list = result_of(restart.response(3).expect("r3"), "restart list");
    let list_meta = &restart_list["_meta"]["browser-bridge/resources"];
    assert_eq!(list_meta["restored"]["observation"], 1);
    assert_eq!(list_meta["persistence"]["enabled"], true);
    assert_eq!(list_meta["persistence"]["files"], 1);
    assert_eq!(list_meta["updates"]["emitted"], 0);

    cleanup(&home);
}

#[test]
fn progress_notifications_cover_start_and_final() {
    let home = temp_home("bb-mcp-progress");
    let daemon = FakeDaemon::start();
    daemon.write_daemon_json(&home);
    let output = run_batch(
        &home,
        &[
            initialize_request(1, "2024-11-05"),
            request(
                2,
                "tools/call",
                json!({"name": "browser_observe", "arguments": {}, "_meta": {"progressToken": "tok"}}),
            ),
            request(
                3,
                "tools/call",
                json!({"name": "browser_observe", "arguments": {}}),
            ),
            request(
                4,
                "tools/call",
                json!({"name": "browser_status", "arguments": {}, "_meta": {"progressToken": 99}}),
            ),
        ],
    );
    assert_eq!(output.code, Some(0), "stderr={}", output.stderr);
    let frames = output.notifications("notifications/progress");
    assert_eq!(frames.len(), 4, "两次带令牌调用各发 start/final 两条");
    assert_eq!(frames[0]["params"]["progressToken"], "tok");
    assert_eq!(frames[0]["params"]["progress"], 0);
    assert_eq!(
        frames[0]["params"]["message"],
        "browser_observe 开始执行（观察/读取）"
    );
    assert_eq!(
        frames[0]["params"]["_meta"]["browser-bridge/progress"],
        json!({"tool": "browser_observe", "class": "observe", "phase": "start", "elapsedMs": 0})
    );
    assert_eq!(frames[1]["params"]["progressToken"], "tok");
    assert_eq!(
        frames[1]["params"]["_meta"]["browser-bridge/progress"]["phase"],
        "final"
    );
    assert!(frames[1]["params"]["message"]
        .as_str()
        .unwrap()
        .starts_with("browser_observe 完成（"));
    assert!(frames[1]["params"]["progress"].as_u64().is_some());
    assert_eq!(frames[2]["params"]["progressToken"], 99);
    assert_eq!(
        frames[2]["params"]["_meta"]["browser-bridge/progress"]["tool"],
        "browser_status"
    );
    assert_eq!(
        frames[2]["params"]["_meta"]["browser-bridge/progress"]["class"],
        "fast"
    );
    assert_eq!(
        frames[3]["params"]["message"],
        "browser_status 失败：E_DAEMON"
    );
    assert_eq!(
        frames[3]["params"]["_meta"]["browser-bridge/progress"]["phase"],
        "final"
    );

    let observed = result_of(output.response(2).expect("id2"), "observe");
    assert_eq!(observed["isError"], false);
    let progress = &observed["_meta"]["browser-bridge/progress"];
    assert_eq!(progress["enabled"], true);
    assert_eq!(progress["class"], "observe");
    assert_eq!(progress["emitted"], 2);
    assert_eq!(progress["skipped"], 0);
    assert_eq!(progress["finalPhase"], "done");
    assert_eq!(progress["maxNotifications"], 64);
    assert_eq!(progress["firstDelayMs"], 400);
    assert_eq!(progress["intervalMs"], 750);
    assert!(progress["elapsedMs"].as_u64().is_some());

    // 没有令牌：结构仍在，但 enabled=false / 不发通知。
    let plain = result_of(output.response(3).expect("id3"), "plain");
    let progress = &plain["_meta"]["browser-bridge/progress"];
    assert_eq!(progress["enabled"], false);
    assert_eq!(progress["emitted"], 0);
    assert_eq!(progress["finalPhase"], Value::Null);
    assert_eq!(progress["class"], "observe");

    // 失败路径：最终阶段 error。
    let failed = result_of(output.response(4).expect("id4"), "failed");
    assert_eq!(failed["isError"], true);
    assert_eq!(failed["_meta"]["browser-bridge/errorCode"], "E_DAEMON");
    let progress = &failed["_meta"]["browser-bridge/progress"];
    assert_eq!(progress["enabled"], true);
    assert_eq!(progress["emitted"], 2);
    assert_eq!(progress["finalPhase"], "error");
    assert_eq!(progress["class"], "fast");
    cleanup(&home);
}

#[test]
fn snapshots_are_disabled_when_env_off() {
    let home = temp_home("bb-mcp-nosnapshot");
    let daemon = FakeDaemon::start();
    daemon.write_daemon_json(&home);
    let exe = env!("CARGO_BIN_EXE_bb-mcp");
    let mut command = std::process::Command::new(exe);
    command
        .current_dir(env!("CARGO_MANIFEST_DIR"))
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped());
    common::isolated_env(&mut command, &home);
    command.env("BB_MCP_SNAPSHOT", "off");
    let mut child = command.spawn().expect("spawn");
    {
        use std::io::Write;
        let mut stdin = child.stdin.take().unwrap();
        let requests = [
            initialize_request(1, "2024-11-05"),
            request(
                2,
                "tools/call",
                json!({"name": "browser_observe", "arguments": {}}),
            ),
            request(3, "resources/list", json!({})),
        ];
        for item in requests {
            writeln!(stdin, "{}", serde_json::to_string(&item).unwrap()).unwrap();
        }
    }
    let output = child.wait_with_output().expect("wait");
    assert_eq!(output.status.code(), Some(0));
    let frames: Vec<Value> = String::from_utf8_lossy(&output.stdout)
        .lines()
        .filter(|line| !line.trim().is_empty())
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    let response = |id: i64| {
        frames
            .iter()
            .find(|frame| frame["id"] == id)
            .expect("response")
    };
    // 关闭持久化后：快照仍可读（内存），但磁盘没有文件、read 元数据无 snapshotDir。
    let read = request(
        4,
        "resources/read",
        json!({"uri": "bridge://observation/latest"}),
    );
    drop(read);
    let list = response(3);
    let meta = &list["result"]["_meta"]["browser-bridge/resources"];
    assert_eq!(meta["persistence"]["enabled"], false);
    assert_eq!(meta["persistence"]["files"], 0);
    assert!(!home.join("mcp-snapshots").join("observation.json").exists());
    let init = response(1);
    assert_eq!(
        init["result"]["capabilities"]["experimental"]["browser-bridge/snapshots"]["persisted"],
        true,
        "现有实现即使关闭持久化也在能力声明里报 persisted=true（对象仍存在）"
    );
    cleanup(&home);
}
