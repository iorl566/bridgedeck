//! target 策略下同文档观察的增量 VOM diff（对齐 外部 0.7.x）。
//! 完整观察基线存 `<BB_HOME>/vom-baseline.json`；同 URL/title 的连续观察输出
//! `@vom-diff 1` 紧凑差异，基线持续保存完整 VOM。

use serde_json::{json, Map, Value};
use std::fs;
use std::path::Path;
use std::time::{SystemTime, UNIX_EPOCH};

const BASELINE_FILE: &str = "vom-baseline.json";
const CONTEXT_LINES: usize = 3;
const MAX_REMOVED_RUN: usize = 12;

#[derive(Clone)]
enum Op {
    Eq(String),
    Del(String),
    Add(String),
}

fn read_sessions(home: &Path) -> Map<String, Value> {
    fs::read_to_string(home.join(BASELINE_FILE))
        .ok()
        .and_then(|text| serde_json::from_str::<Value>(&text).ok())
        .and_then(|value| value.get("sessions").and_then(Value::as_object).cloned())
        .unwrap_or_default()
}

fn write_sessions(home: &Path, sessions: &Map<String, Value>) {
    let _ = fs::create_dir_all(home);
    let data = json!({ "version": 1, "sessions": Value::Object(sessions.clone()) });
    let _ = fs::write(home.join(BASELINE_FILE), data.to_string() + "\n");
}

fn now_text() -> String {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|value| value.as_secs().to_string())
        .unwrap_or_default()
}

fn line_diff(a: &[String], b: &[String]) -> Vec<Op> {
    let mut prefix = 0usize;
    while prefix < a.len() && prefix < b.len() && a[prefix] == b[prefix] {
        prefix += 1;
    }
    let mut suffix = 0usize;
    while suffix < a.len().saturating_sub(prefix)
        && suffix < b.len().saturating_sub(prefix)
        && a[a.len() - 1 - suffix] == b[b.len() - 1 - suffix]
    {
        suffix += 1;
    }
    let mid_a = &a[prefix..a.len() - suffix];
    let mid_b = &b[prefix..b.len() - suffix];
    let mut ops = Vec::new();
    for line in &a[..prefix] {
        ops.push(Op::Eq(line.clone()));
    }
    let n = mid_a.len();
    let m = mid_b.len();
    if n * m > 4_000_000 {
        for line in mid_a {
            ops.push(Op::Del(line.clone()));
        }
        for line in mid_b {
            ops.push(Op::Add(line.clone()));
        }
    } else if n == 0 {
        for line in mid_b {
            ops.push(Op::Add(line.clone()));
        }
    } else if m == 0 {
        for line in mid_a {
            ops.push(Op::Del(line.clone()));
        }
    } else {
        let mut dp = vec![vec![0u32; m + 1]; n + 1];
        for i in (0..n).rev() {
            for j in (0..m).rev() {
                dp[i][j] = if mid_a[i] == mid_b[j] {
                    dp[i + 1][j + 1] + 1
                } else {
                    dp[i + 1][j].max(dp[i][j + 1])
                };
            }
        }
        let (mut i, mut j) = (0usize, 0usize);
        while i < n && j < m {
            if mid_a[i] == mid_b[j] {
                ops.push(Op::Eq(mid_a[i].clone()));
                i += 1;
                j += 1;
            } else if dp[i + 1][j] >= dp[i][j + 1] {
                ops.push(Op::Del(mid_a[i].clone()));
                i += 1;
            } else {
                ops.push(Op::Add(mid_b[j].clone()));
                j += 1;
            }
        }
        while i < n {
            ops.push(Op::Del(mid_a[i].clone()));
            i += 1;
        }
        while j < m {
            ops.push(Op::Add(mid_b[j].clone()));
            j += 1;
        }
    }
    for line in &a[a.len() - suffix..] {
        ops.push(Op::Eq(line.clone()));
    }
    ops
}

fn merge_ranges(ops: &[Op]) -> Vec<(usize, usize)> {
    let mut ranges: Vec<(usize, usize)> = Vec::new();
    for (index, op) in ops.iter().enumerate() {
        if matches!(op, Op::Eq(_)) {
            continue;
        }
        let start = index.saturating_sub(CONTEXT_LINES);
        let end = (index + CONTEXT_LINES).min(ops.len().saturating_sub(1));
        if let Some(last) = ranges.last_mut() {
            if start <= last.1 + 1 {
                last.1 = last.1.max(end);
                continue;
            }
        }
        ranges.push((start, end));
    }
    ranges
}

fn render_diff(
    ops: &[Op],
    ranges: &[(usize, usize)],
    stats: &(usize, usize),
    baseline_id: &str,
    current_id: &str,
    full_lines: usize,
) -> String {
    let (added, removed) = *stats;
    let mut lines = vec![
        "@vom-diff 1".to_string(),
        "strategy=incremental_diff".to_string(),
        format!("baseline={}", if baseline_id.is_empty() { "-" } else { baseline_id }),
        format!("current={}", if current_id.is_empty() { "-" } else { current_id }),
        format!(
            "@vom-diff-stats added={} removed={} context={} full_lines={}",
            added, removed, CONTEXT_LINES, full_lines
        ),
    ];
    let mut cursor = 0usize;
    for (start, end) in ranges {
        if *start > cursor {
            lines.push(format!(
                "… 省略 {} 行未变化（第 {}–{} 行）",
                start - cursor,
                cursor + 1,
                start
            ));
        }
        let mut index = (*start).max(cursor);
        while index <= *end {
            match &ops[index] {
                Op::Eq(line) => {
                    lines.push(format!(" {line}"));
                    index += 1;
                }
                Op::Add(line) => {
                    lines.push(format!("+{line}"));
                    index += 1;
                }
                Op::Del(_) => {
                    let mut run_end = index;
                    while run_end + 1 <= *end && matches!(ops[run_end + 1], Op::Del(_)) {
                        run_end += 1;
                    }
                    let run_length = run_end - index + 1;
                    if run_length > MAX_REMOVED_RUN {
                        for op in &ops[index..index + 3] {
                            if let Op::Del(line) = op {
                                lines.push(format!("-{line}"));
                            }
                        }
                        lines.push(format!("- …（省略 {} 行删除）", run_length - 4));
                        if let Op::Del(line) = &ops[run_end] {
                            lines.push(format!("-{line}"));
                        }
                    } else {
                        for op in &ops[index..=run_end] {
                            if let Op::Del(line) = op {
                                lines.push(format!("-{line}"));
                            }
                        }
                    }
                    index = run_end + 1;
                }
            }
        }
        cursor = *end + 1;
    }
    if cursor < ops.len() {
        lines.push(format!(
            "… 省略 {} 行未变化（第 {}–{} 行）",
            ops.len() - cursor,
            cursor + 1,
            ops.len()
        ));
    }
    lines.join("\n")
}

fn compute(previous: &str, next: &str, baseline_id: &str, current_id: &str) -> (String, Value) {
    let mut a: Vec<String> = previous.split('\n').map(str::to_string).collect();
    let mut b: Vec<String> = next.split('\n').map(str::to_string).collect();
    if a.last().is_some_and(String::is_empty) && b.last().is_some_and(String::is_empty) {
        a.pop();
        b.pop();
    }
    if a.len() == 1 && a[0].is_empty() {
        a.clear();
    }
    if b.len() == 1 && b[0].is_empty() {
        b.clear();
    }
    let ops = line_diff(&a, &b);
    let added = ops.iter().filter(|op| matches!(op, Op::Add(_))).count();
    let removed = ops.iter().filter(|op| matches!(op, Op::Del(_))).count();
    let ranges = merge_ranges(&ops);
    let text = render_diff(&ops, &ranges, &(added, removed), baseline_id, current_id, b.len());
    let stats = json!({
        "strategy": "incremental_diff",
        "baselineObservationId": if baseline_id.is_empty() { Value::Null } else { Value::String(baseline_id.to_string()) },
        "currentObservationId": if current_id.is_empty() { Value::Null } else { Value::String(current_id.to_string()) },
        "added": added,
        "removed": removed,
        "contextLines": CONTEXT_LINES,
        "unchangedLines": b.len().saturating_sub(added),
        "fullLines": b.len(),
        "fullBytes": next.len(),
        "diffBytes": text.len(),
    });
    (text, stats)
}

fn text_at(value: &Value, pointers: &[&str]) -> String {
    for pointer in pointers {
        if let Some(text) = value.pointer(pointer).and_then(Value::as_str) {
            if !text.is_empty() {
                return text.to_string();
            }
        }
    }
    String::new()
}

/// 在 `result` 上应用增量 diff；返回是否已替换为 diff。
pub fn apply(
    result: &mut Value,
    session: Option<&str>,
    policy: &str,
    blocked: bool,
    assume_same_doc: bool,
) -> bool {
    let full_text = text_at(result, &["/observation/text"]);
    if full_text.trim().is_empty() {
        return false;
    }
    let home = bb_client::discovery::resolve_home();
    let session_key = session
        .map(str::to_string)
        .or_else(|| result.get("sessionId").and_then(Value::as_str).map(str::to_string))
        .or_else(|| result.get("session_id").and_then(Value::as_str).map(str::to_string))
        .unwrap_or_else(|| "default".to_string());
    let url = text_at(result, &["/url", "/observation/url", "/pageUrl", "/state/url"]).trim().to_string();
    let title = text_at(result, &["/title", "/observation/title", "/state/title"]).trim().to_string();
    let current_id = text_at(
        result,
        &["/observation_id", "/observation/observation_id", "/observation/id"],
    );
    let mut sessions = read_sessions(&home);
    let previous = sessions.get(&session_key).cloned();
    let same_doc = if assume_same_doc && url.is_empty() {
        previous.is_some()
    } else {
        previous.as_ref().is_some_and(|prev| {
            let prev_url = text_at(prev, &["/url"]).trim().to_string();
            if !url.is_empty() {
                // step 回执只有 url 没有 title：title 为空时只按 url 判定同文档。
                prev_url == url && (title.is_empty() || text_at(prev, &["/title"]).trim() == title)
            } else {
                assume_same_doc
            }
        })
    };
    let mut applied = false;
    if !blocked && policy != "strict" && same_doc {
        if let Some(prev) = previous.as_ref() {
            let previous_text = text_at(prev, &["/text"]);
            let baseline_id = text_at(prev, &["/observationId"]);
            let (text, stats) = compute(&previous_text, &full_text, &baseline_id, &current_id);
            if let Some(observation) = result.get_mut("observation").and_then(Value::as_object_mut) {
                observation.insert("text".to_string(), Value::String(text.clone()));
                observation.insert("strategy".to_string(), Value::String("incremental_diff".to_string()));
                observation.insert(
                    "baseline_observation_id".to_string(),
                    if baseline_id.is_empty() { Value::Null } else { Value::String(baseline_id.clone()) },
                );
                observation.insert(
                    "current_observation_id".to_string(),
                    if current_id.is_empty() { Value::Null } else { Value::String(current_id.clone()) },
                );
                observation.insert("vom_diff".to_string(), stats.clone());
            }
            if let Some(object) = result.as_object_mut() {
                object.insert("vom_diff".to_string(), stats);
            }
            let stored_url = if url.is_empty() { text_at(prev, &["/url"]) } else { url.clone() };
            let stored_title = if title.is_empty() { text_at(prev, &["/title"]) } else { title.clone() };
            sessions.insert(
                session_key.clone(),
                json!({
                    "url": stored_url,
                    "title": stored_title,
                    "text": full_text,
                    "observationId": if current_id.is_empty() { Value::Null } else { Value::String(current_id.clone()) },
                    "updatedAt": now_text(),
                }),
            );
            applied = true;
        }
    } else if !url.is_empty() {
        sessions.insert(
            session_key.clone(),
            json!({
                "url": url,
                "title": title,
                "text": full_text,
                "observationId": if current_id.is_empty() { Value::Null } else { Value::String(current_id.clone()) },
                "updatedAt": now_text(),
            }),
        );
    } else if assume_same_doc {
        if let Some(prev) = previous.as_ref() {
            sessions.insert(
                session_key.clone(),
                json!({
                    "url": text_at(prev, &["/url"]),
                    "title": text_at(prev, &["/title"]),
                    "text": full_text,
                    "observationId": if current_id.is_empty() { Value::Null } else { Value::String(current_id.clone()) },
                    "updatedAt": now_text(),
                }),
            );
        } else {
            sessions.remove(&session_key);
        }
    } else {
        sessions.remove(&session_key);
    }
    if sessions.len() > 32 {
        let mut keys: Vec<String> = sessions.keys().cloned().collect();
        keys.sort_by(|x, y| {
            text_at(&sessions[x], &["/updatedAt"]).cmp(&text_at(&sessions[y], &["/updatedAt"]))
        });
        for key in keys.into_iter().take(sessions.len().saturating_sub(32)) {
            sessions.remove(&key);
        }
    }
    write_sessions(&home, &sessions);
    applied
}

/// step/plan 回执补充短别名 obs/ctx。
pub fn add_short_aliases(result: &mut Value) {
    let obs = text_at(result, &["/observation_id", "/observation/observation_id"]);
    if let Some(object) = result.as_object_mut() {
        if !obs.is_empty() && !object.contains_key("obs") {
            object.insert("obs".to_string(), Value::String(obs));
        }
        if let Some(ctx) = object.get("context_id").cloned() {
            if !object.contains_key("ctx") {
                object.insert("ctx".to_string(), ctx);
            }
        }
    }
}
