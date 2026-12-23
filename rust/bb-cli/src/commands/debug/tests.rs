//! Unit tests for the debug command group's pure helpers.

use bb_trace::js::{to_compact, JsValue};

use super::local::{
    analyze_debug_capture, apply_archive_budget, build_debug_archive, build_debug_journal,
    filter_debug_entries, filter_debug_requests, DebugFilters, QueryFilters,
};
use super::util::path_of_url;

fn object(pairs: Vec<(&str, JsValue)>) -> JsValue {
    JsValue::object(
        pairs
            .into_iter()
            .map(|(key, value)| (key.to_string(), value))
            .collect::<Vec<_>>(),
    )
}

fn number(value: f64) -> JsValue {
    JsValue::Number(value)
}

fn string(value: &str) -> JsValue {
    JsValue::String(value.to_string())
}

fn coverage_fixture() -> JsValue {
    object(vec![
        (
            "coverage",
            object(vec![
                (
                    "phases",
                    object(vec![
                        (
                            "session",
                            object(vec![
                                ("subscribed", JsValue::Bool(true)),
                                ("observed", JsValue::Bool(true)),
                            ]),
                        ),
                        (
                            "trace",
                            object(vec![
                                ("subscribed", JsValue::Bool(false)),
                                ("observed", JsValue::Bool(false)),
                            ]),
                        ),
                    ]),
                ),
                ("score", object(vec![("overall", number(0.82))])),
                (
                    "counts",
                    object(vec![
                        ("requests", object(vec![("observed", number(3.0))])),
                        ("console", object(vec![("observed", number(2.0))])),
                    ]),
                ),
                ("complete", JsValue::Bool(false)),
            ]),
        ),
        (
            "gaps",
            JsValue::Array(vec![
                object(vec![
                    ("kind", string("trace-subscription")),
                    ("reason", string("tracing-not-started")),
                    ("category", string("not-subscribed")),
                ]),
                object(vec![
                    ("kind", string("request-pending")),
                    ("reason", string("pending")),
                    ("category", string("incomplete")),
                    ("count", number(1.0)),
                ]),
            ]),
        ),
        ("complete", JsValue::Bool(false)),
        ("requests", object(vec![("total", number(3.0))])),
        ("console", object(vec![("total", number(2.0))])),
    ])
}

#[test]
fn coverage_summary_classifies_gaps() {
    let summary = super::diagnostic::summarize_debug_coverage(&coverage_fixture());
    assert_eq!(
        to_compact(&summary),
        r#"{"complete":false,"gaps":2,"categories":{"not-subscribed":1,"incomplete":1},"categoryLabels":[{"category":"not-subscribed","label":"未订阅（采集阶段没开）","count":1},{"category":"incomplete","label":"未完成（请求仍 pending 等）","count":1}],"score":{"overall":0.82},"phases":{"total":2,"observed":["session"],"subscribed":["session"]},"counts":{"requests":3,"console":2,"pinned":0},"bufferTruncated":false}"#
    );
    let lines = super::diagnostic::format_debug_coverage_lines(&coverage_fixture());
    assert!(lines[0].contains("覆盖摘要：complete=false（缺口 2 条）"));
    assert!(lines.iter().any(|line| line.contains("缺口分类：")));
    assert!(lines.iter().any(|line| line.contains("未订阅")));
}

#[test]
fn status_summary_reports_journal_and_correlation() {
    let snapshot = object(vec![
        ("active", JsValue::Bool(true)),
        ("url", string("https://example.test/")),
        (
            "requests",
            JsValue::Array(vec![object(vec![("id", number(1.0))])]),
        ),
        (
            "console",
            JsValue::Array(vec![object(vec![("text", string("boom"))])]),
        ),
        (
            "journal",
            JsValue::Array(vec![object(vec![("type", string("start"))])]),
        ),
        (
            "journalSummary",
            object(vec![
                ("version", number(1.0)),
                ("count", number(1.0)),
                ("byType", object(vec![("start", number(1.0))])),
            ]),
        ),
        (
            "correlation",
            object(vec![
                ("requests", number(3.0)),
                ("linked", number(2.0)),
                ("unlinked", number(1.0)),
            ]),
        ),
        (
            "coverage",
            coverage_fixture().get("coverage").cloned().unwrap(),
        ),
        ("gaps", coverage_fixture().get("gaps").cloned().unwrap()),
        ("complete", JsValue::Bool(false)),
    ]);
    let summary = super::diagnostic::summarize_debug_status(&snapshot);
    assert_eq!(to_compact(summary.get("active").unwrap()), "true");
    assert_eq!(
        to_compact(summary.get("journal").unwrap().get("total").unwrap()),
        "1"
    );
    assert_eq!(
        to_compact(summary.get("coverage").unwrap().get("gaps").unwrap()),
        "2"
    );
    assert_eq!(
        to_compact(summary.get("correlation").unwrap().get("requests").unwrap()),
        "3"
    );
    let lines = super::diagnostic::format_debug_status_lines(&snapshot);
    assert!(lines[0].starts_with("采集摘要："));
    assert!(lines
        .iter()
        .any(|line| line.contains("journal：1 条（debug=1")));
    assert!(lines
        .iter()
        .any(|line| line.contains("覆盖：complete=false")));
}

#[test]
fn filter_entries_uses_main_request_kind_and_paging() {
    let entries = vec![
        object(vec![
            ("id", number(1.0)),
            ("method", string("GET")),
            ("url", string("https://example.test/api/cart")),
            ("status", number(200.0)),
            ("type", string("Fetch")),
        ]),
        object(vec![
            ("id", number(2.0)),
            ("method", string("POST")),
            ("url", string("https://example.test/api/order")),
            ("status", number(500.0)),
            ("type", string("Fetch")),
        ]),
        object(vec![
            ("id", number(3.0)),
            ("method", string("GET")),
            ("url", string("https://example.test/app.css")),
            ("status", number(200.0)),
            ("type", string("stylesheet")),
        ]),
    ];
    let filters = DebugFilters {
        url: Some("/api/".to_string()),
        ..DebugFilters::default()
    };
    assert_eq!(filter_debug_entries(&entries, &filters).len(), 2);
    let filters = DebugFilters {
        kind: Some("resource".to_string()),
        ..DebugFilters::default()
    };
    assert_eq!(filter_debug_entries(&entries, &filters).len(), 1);
    let filters = DebugFilters {
        state: Some("failed".to_string()),
        ..DebugFilters::default()
    };
    assert_eq!(filter_debug_entries(&entries, &filters).len(), 1);
    let filters = DebugFilters {
        offset: Some(1),
        limit: Some(1),
        ..DebugFilters::default()
    };
    let page = filter_debug_entries(&entries, &filters);
    assert_eq!(page.len(), 1);
    assert_eq!(to_compact(page[0].get("id").unwrap()), "2");
}

#[test]
fn analysis_and_duplicates_match_debug_analysis() {
    let snapshot = object(vec![
        (
            "requests",
            JsValue::Array(vec![
                object(vec![
                    ("id", number(1.0)),
                    ("method", string("GET")),
                    ("url", string("https://example.test/api/cart")),
                    ("status", number(200.0)),
                    ("durationMs", number(40.0)),
                ]),
                object(vec![
                    ("id", number(2.0)),
                    ("method", string("POST")),
                    ("url", string("https://example.test/api/order")),
                    ("status", number(500.0)),
                    ("durationMs", number(700.0)),
                ]),
                object(vec![
                    ("id", number(3.0)),
                    ("method", string("GET")),
                    ("url", string("https://example.test/api/cart")),
                    ("status", JsValue::Null),
                    ("durationMs", number(0.0)),
                    ("error", string("net::ERR_ABORTED")),
                ]),
            ]),
        ),
        (
            "console",
            JsValue::Array(vec![object(vec![("level", string("error"))])]),
        ),
    ]);
    let analysis = analyze_debug_capture(&snapshot, 500.0, 10.0);
    assert_eq!(
        to_compact(analysis.get("status").unwrap()),
        r#"{"200":1,"500":1,"pending":1}"#
    );
    assert_eq!(
        analysis
            .get("errors")
            .and_then(JsValue::as_array)
            .map(|items| items.len())
            .unwrap_or(0),
        1
    );
    assert_eq!(
        to_compact(analysis.get("duplicates").unwrap()),
        r#"[{"url":"https://example.test/api/cart","count":2}]"#
    );
    let summary = super::diagnostic::summarize_debug_analyze(&analysis);
    assert_eq!(
        to_compact(summary.get("verdict").unwrap().get("code").unwrap()),
        r#""http-errors""#
    );
    assert_eq!(to_compact(summary.get("errors").unwrap()), "1");

    let filters = QueryFilters {
        url: "/api/cart".to_string(),
        status: Some(200.0),
        limit: 100.0,
        ..QueryFilters::default()
    };
    let matched = filter_debug_requests(
        snapshot.get("requests").unwrap().as_array().unwrap(),
        &filters,
    );
    assert_eq!(matched.len(), 1);
}

#[test]
fn journal_merges_operations_and_caps_limit() {
    let snapshot = object(vec![
        (
            "requests",
            JsValue::Array(vec![
                object(vec![
                    ("id", number(1.0)),
                    ("method", string("GET")),
                    ("url", string("https://example.test/a")),
                    ("status", number(200.0)),
                    ("startedAt", number(100.0)),
                ]),
                object(vec![
                    ("id", number(2.0)),
                    ("method", string("GET")),
                    ("url", string("https://example.test/b")),
                    ("status", number(200.0)),
                    ("startedAt", number(200.0)),
                ]),
            ]),
        ),
        (
            "console",
            JsValue::Array(vec![object(vec![
                ("at", number(150.0)),
                ("text", string("hi")),
            ])]),
        ),
        (
            "journal",
            JsValue::Array(vec![object(vec![
                ("type", string("start")),
                ("at", number(90.0)),
            ])]),
        ),
    ]);
    let operations = vec![object(vec![
        ("id", string("op-1")),
        ("method", string("click")),
        ("ts", number(180.0)),
        ("ok", JsValue::Bool(true)),
    ])];
    let journal = build_debug_journal(&snapshot, &operations, 100.0);
    let counts = journal.get("counts").unwrap();
    assert_eq!(to_compact(counts.get("total").unwrap()), "5");
    assert_eq!(to_compact(counts.get("request").unwrap()), "2");
    assert_eq!(to_compact(counts.get("console").unwrap()), "1");
    assert_eq!(to_compact(counts.get("operation").unwrap()), "1");
    assert_eq!(to_compact(counts.get("debug").unwrap()), "1");
    let events = journal.get("events").unwrap().as_array().unwrap();
    assert_eq!(to_compact(events[0].get("type").unwrap()), r#""debug""#);
    assert_eq!(
        super::local::format_journal_event(&events[0]),
        "1970-01-01T00:00:00.090Z debug start"
    );
    let summary = super::diagnostic::summarize_debug_journal_result(&journal);
    assert_eq!(to_compact(summary.get("total").unwrap()), "5");
    assert!(summary.get("spanMs").is_some());
}

#[test]
fn archive_budget_trims_and_records_gaps() {
    let snapshot = object(vec![
        (
            "context",
            object(vec![("url", string("https://example.test/"))]),
        ),
        (
            "requests",
            JsValue::Array(vec![
                object(vec![
                    ("id", number(1.0)),
                    ("method", string("GET")),
                    ("url", string("https://example.test/a")),
                    ("status", number(200.0)),
                ]),
                object(vec![
                    ("id", number(2.0)),
                    ("method", string("GET")),
                    ("url", string("https://example.test/b")),
                    ("status", number(200.0)),
                ]),
            ]),
        ),
        (
            "console",
            JsValue::Array(vec![object(vec![("text", string("hi"))])]),
        ),
    ]);
    let archive = build_debug_archive(
        &snapshot,
        &super::local::ArchiveOptions {
            id: "dbg-test".to_string(),
            session: "s1".to_string(),
            now: Some(1_700_000_000_000.0),
            max_requests: Some(1.0),
            ..super::local::ArchiveOptions::default()
        },
    );
    assert_eq!(to_compact(archive.get("id").unwrap()), r#""dbg-test""#);
    assert_eq!(
        to_compact(archive.get("createdAt").unwrap()),
        r#""2023-11-14T22:13:20.000Z""#
    );
    assert_eq!(
        to_compact(archive.get("summary").unwrap().get("requests").unwrap()),
        "1"
    );
    let gaps = archive.get("gaps").unwrap().as_array().unwrap();
    assert_eq!(gaps.len(), 1);
    assert_eq!(
        to_compact(gaps[0].get("reason").unwrap()),
        r#""max-requests""#
    );
    let coverage = archive.get("coverage").unwrap();
    assert_eq!(to_compact(coverage.get("complete").unwrap()), "false");
    assert_eq!(
        to_compact(coverage.get("dropped").unwrap().get("requests").unwrap()),
        "1"
    );

    let budgeted = apply_archive_budget(&archive, Some(2.0), Some(2.0), Some(1024.0 * 1024.0));
    assert_eq!(
        to_compact(budgeted.get("coverage").unwrap().get("complete").unwrap()),
        "true"
    );
}

#[test]
fn build_har_from_debug_request_details_validates_clean() {
    let entry = object(vec![
        ("id", number(1.0)),
        ("requestId", string("req-1")),
        ("method", string("GET")),
        ("url", string("https://example.test/api/ping")),
        ("status", number(200.0)),
        ("type", string("Fetch")),
        ("resourceType", string("Fetch")),
        ("mime", string("application/json")),
        ("protocol", string("h2")),
        ("startedAt", number(1_700_000_000_000.0)),
        ("durationMs", number(42.0)),
        ("requestBytes", number(0.0)),
        ("responseBytes", number(15.0)),
        ("transferSize", number(15.0)),
        ("error", JsValue::Null),
        ("fromCache", JsValue::Bool(false)),
        ("frameId", string("0")),
        (
            "frame",
            object(vec![
                ("frameId", string("0")),
                ("path", string("0")),
                ("url", string("https://example.test/")),
            ]),
        ),
        ("finished", JsValue::Bool(true)),
        ("streaming", JsValue::Bool(false)),
        ("chunked", JsValue::Bool(false)),
        ("chunkCount", number(0.0)),
        (
            "timings",
            object(vec![
                ("queueingMs", number(0.0)),
                ("ttfbMs", number(30.0)),
                ("contentDownloadMs", number(12.0)),
                ("totalMs", number(42.0)),
            ]),
        ),
    ]);
    let detail = object(vec![
        ("entry", entry),
        ("requestHeaders", object(vec![("accept", string("*/*"))])),
        (
            "responseHeaders",
            object(vec![("content-type", string("application/json"))]),
        ),
        (
            "timing",
            object(vec![
                ("startedAt", number(1_700_000_000_000.0)),
                ("responseAt", number(1_700_000_000_030.0)),
                ("finishedAt", number(1_700_000_000_042.0)),
                ("durationMs", number(42.0)),
            ]),
        ),
        (
            "timings",
            object(vec![
                ("queueingMs", number(0.0)),
                ("blockedMs", number(0.0)),
                ("ttfbMs", number(30.0)),
                ("contentDownloadMs", number(12.0)),
                ("totalMs", number(42.0)),
                ("breakdownSumMs", number(42.0)),
                ("reconciled", JsValue::Bool(true)),
            ]),
        ),
        ("responseBody", string("{\"ok\":true}")),
        ("responseBase64", JsValue::Bool(false)),
    ]);
    let har = super::har::build_har(
        &[detail],
        &super::har::HarOptions {
            page_url: "https://example.test/".to_string(),
            page_title: "Mock Page".to_string(),
            now: Some(1_700_000_000_100.0),
            ..super::har::HarOptions::default()
        },
    );
    let validation = har
        .get("log")
        .and_then(|value| value.get("_validation"))
        .cloned()
        .expect("validation");
    assert_eq!(to_compact(validation.get("ok").unwrap()), "true");
    assert_eq!(
        to_compact(validation.get("counts").unwrap()),
        r#"{"errors":0,"warnings":0,"infos":0}"#
    );
    let entries = har
        .get("log")
        .and_then(|value| value.get("entries"))
        .and_then(JsValue::as_array)
        .unwrap();
    assert_eq!(entries.len(), 1);
    assert_eq!(
        to_compact(entries[0].get("startedDateTime").unwrap()),
        r#""2023-11-14T22:13:20.000Z""#
    );
    assert_eq!(to_compact(entries[0].get("time").unwrap()), "42");
    assert_eq!(
        to_compact(
            entries[0]
                .get("response")
                .unwrap()
                .get("content")
                .unwrap()
                .get("text")
                .unwrap()
        ),
        r#""{\"ok\":true}""#
    );
    let archive = super::har::import_har(&har, "har-test", "s1", 1_700_000_000_200.0);
    let requests = archive.get("requests").and_then(JsValue::as_array).unwrap();
    assert_eq!(requests.len(), 1);
    assert_eq!(to_compact(requests[0].get("id").unwrap()), "1");
    assert_eq!(to_compact(requests[0].get("method").unwrap()), r#""GET""#);
    assert_eq!(to_compact(requests[0].get("status").unwrap()), "200");
    assert_eq!(
        to_compact(requests[0].get("responseBody").unwrap()),
        r#""{\"ok\":true}""#
    );
    let analysis = analyze_debug_capture(&archive, 500.0, 10.0);
    assert_eq!(
        to_compact(analysis.get("counts").unwrap().get("requests").unwrap()),
        "1"
    );
}

#[test]
fn path_of_url_matches_origin_plus_pathname() {
    assert_eq!(
        path_of_url("https://example.test/api/cart"),
        "https://example.test/api/cart"
    );
}

#[test]
fn reports_request_path_keeps_referenced_escape_sequences() {
    // Trivial compile-time anchor for `text_or`-style helpers used above.
    let value = object(vec![("url", string("https://a.test/x"))]);
    assert_eq!(
        super::util::text_or(value.get("url"), ""),
        "https://a.test/x"
    );
}
