//! The JavaScript-visible `page` / `locator` / `console` surface.
//!
//! The method list mirrors `lib/exec-page.mjs` and `cli/exec-quickjs.mjs`; the
//! Rust dispatch in [`crate::page`] owns the RPC mapping. Keeping the names here
//! and the mapping there makes drift visible: a method added to the prelude
//! without a dispatch arm fails with `未知 page 方法` instead of silently doing
//! nothing.

/// Methods exposed directly on `page` (same order as the Node sandbox).
pub const PAGE_METHODS: &[&str] = &[
    "goto",
    "navigate",
    "observe",
    "click",
    "fill",
    "press",
    "read",
    "evaluate",
    "wait",
    "waitFor",
    "screenshot",
];

/// Methods exposed on the object returned by `page.locator(target)`.
pub const LOCATOR_METHODS: &[&str] = &[
    "click",
    "hover",
    "focus",
    "scrollIntoView",
    "fill",
    "press",
    "selectOption",
    "read",
    "inputValue",
    "textContent",
    "getAttribute",
    "isVisible",
    "isHidden",
    "isAttached",
    "isEnabled",
    "actionable",
    "count",
    "screenshot",
    "waitFor",
    "waitForVisible",
    "waitForHidden",
    "waitForAttached",
    "waitForDetached",
];

const CONSOLE_HELPERS: &str =
    r#"a.map((v) => typeof v === "string" ? v : JSON.stringify(v)).join(" ")"#;

/// Builds the prelude evaluated before the user script.
///
/// Mirrors `buildPrelude()` in `cli/exec-quickjs.mjs`; the only addition is
/// `console.info` (mapped to the `log` level like the `vm` sandbox), because
/// the Node QuickJS prelude currently exposes only log/warn/error.
pub fn build_prelude() -> String {
    let mut lines: Vec<String> = Vec::new();
    lines.push("const call = (name, args) => {".to_string());
    lines.push("  const raw = JSON.parse(__bbPage(name, JSON.stringify(args)));".to_string());
    lines.push("  if (raw && raw.ok === false) {".to_string());
    lines.push("    const info = raw.error || {};".to_string());
    lines.push("    const err = new Error(info.message || \"bridge 调用失败\");".to_string());
    lines.push("    err.code = info.code || \"E_EXEC_FAILED\";".to_string());
    lines.push(
        "    if (info.data !== null && info.data !== undefined) err.data = info.data;".to_string(),
    );
    lines.push("    throw err;".to_string());
    lines.push("  }".to_string());
    lines.push(
        "  return raw && raw.ok === true && Object.prototype.hasOwnProperty.call(raw, \"value\") ? raw.value : null;"
            .to_string(),
    );
    lines.push("};".to_string());
    lines.push("const page = {".to_string());
    for name in PAGE_METHODS {
        lines.push(format!("  {name}: (...a) => call({}, a),", quote(name)));
    }
    lines.push("  locator: (target) => {".to_string());
    lines.push(
        "    const op = (name) => (...a) => call(\"locator.\" + name, [target, a]);".to_string(),
    );
    lines.push("    return {".to_string());
    for name in LOCATOR_METHODS {
        lines.push(format!("      {name}: op({}),", quote(name)));
    }
    lines.push("    };".to_string());
    lines.push("  },".to_string());
    lines.push(
        "  webmcp: { list: () => call(\"webmcp.list\", []), call: (name, input) => call(\"webmcp.call\", [name, input || {}]) },"
            .to_string(),
    );
    lines.push("};".to_string());
    lines.push("const console = {".to_string());
    lines.push(format!(
        "  log: (...a) => __bbLog(\"log\", {CONSOLE_HELPERS}),"
    ));
    lines.push(format!(
        "  info: (...a) => __bbLog(\"log\", {CONSOLE_HELPERS}),"
    ));
    lines.push(format!(
        "  warn: (...a) => __bbLog(\"warn\", {CONSOLE_HELPERS}),"
    ));
    lines.push(format!(
        "  error: (...a) => __bbLog(\"error\", {CONSOLE_HELPERS}),"
    ));
    lines.push("};".to_string());
    lines.join("\n")
}

fn quote(value: &str) -> String {
    serde_json::to_string(value).unwrap_or_else(|_| "\"\"".to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn prelude_covers_every_surface_method() {
        let prelude = build_prelude();
        for name in PAGE_METHODS {
            assert!(
                prelude.contains(&format!("  {name}: (...a) => call(")),
                "page method missing from prelude: {name}"
            );
        }
        for name in LOCATOR_METHODS {
            assert!(
                prelude.contains(&format!("      {name}: op(")),
                "locator method missing from prelude: {name}"
            );
        }
    }

    #[test]
    fn prelude_has_the_same_method_names_as_exec_page() {
        assert_eq!(
            PAGE_METHODS,
            &[
                "goto",
                "navigate",
                "observe",
                "click",
                "fill",
                "press",
                "read",
                "evaluate",
                "wait",
                "waitFor",
                "screenshot",
            ]
        );
        assert_eq!(LOCATOR_METHODS.len(), 23);
    }
}
