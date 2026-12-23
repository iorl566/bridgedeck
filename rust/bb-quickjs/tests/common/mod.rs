//! Fake bridge RPC shared by the oracle and routing tests.
//!
//! Mirrors the fake page used by `tests/unit/exec-quickjs.test.mjs`/
//! `tests/unit/exec-page.test.mjs` (same read/wait/evaluate/actionable/click
//! behaviour) and is also mirrored by `rust/tools/gen-exec-cases.mjs`, so the
//! Node record and the Rust run exercise the same host routes.

#![allow(dead_code)]

use std::cell::RefCell;
use std::rc::Rc;
use std::thread;
use std::time::Duration;

use bb_quickjs::{BridgeHost, HostError};
use serde_json::{json, Value};

pub type CallLog = Rc<RefCell<Vec<(String, Value)>>>;

pub struct FakeHost {
    calls: CallLog,
}

/// Returns the shared call log and a host wired to it.
pub fn fake_host() -> (CallLog, FakeHost) {
    let calls: CallLog = Rc::new(RefCell::new(Vec::new()));
    (calls.clone(), FakeHost { calls })
}

impl BridgeHost for FakeHost {
    fn call(&mut self, method: &str, params: Value) -> Result<Value, HostError> {
        self.calls
            .borrow_mut()
            .push((method.to_string(), params.clone()));
        match method {
            "read" => Ok(fake_read(&params)),
            "wait-for-element" => {
                let state = params.get("state").and_then(Value::as_str).unwrap_or("");
                Ok(json!({"satisfied": state == "visible" || state == "attached"}))
            }
            "evaluate" => Ok(json!({"value": 3})),
            "actionable" => Ok(json!({"ok": true, "reason": ""})),
            "screenshot" => Ok(json!({
                "path": "a.png",
                "width": 10,
                "dataUrl": "data:image/png;base64,AAA"
            })),
            "click" if params.get("selector").and_then(Value::as_str) == Some("#missing") => {
                Err(HostError::with_data(
                    "E_NOT_FOUND",
                    "找不到元素：#missing",
                    json!({"selector": "#missing"}),
                ))
            }
            "wait-ms" => {
                let ms = params.get("ms").and_then(Value::as_f64).unwrap_or(0.0);
                if ms > 0.0 {
                    // The slow-host case deliberately sleeps longer than the
                    // script timeout; the Node sandbox also returns normally
                    // when a blocking host call outlives the deadline.
                    thread::sleep(Duration::from_millis(ms.min(2000.0) as u64));
                }
                Ok(json!({"ok": true}))
            }
            _ => Ok(json!({"ok": true})),
        }
    }
}

fn fake_read(params: &Value) -> Value {
    if params.get("selector").and_then(Value::as_str) == Some("#disabled") {
        return json!({"fields": [{"value": "d", "disabled": true}]});
    }
    if let Some(fields) = params.get("fields").and_then(Value::as_array) {
        if let Some(field) = fields.first() {
            if field.get("read").and_then(Value::as_str) == Some("attribute") {
                return json!({"fields": [{"value": "out"}]});
            }
            return json!({"fields": [{"text": "按钮文案"}]});
        }
    }
    json!({"fields": [{"value": "v1", "disabled": false}]})
}
