//! JavaScript 数值语义的小工具。
//!
//! 输出时间线要逐 tick 匹配 Node 侧的实现：`Math.round` 对半值向 +∞ 取整
//! （Rust `f64::round` 是远离零），并需要按 JS 的数字字符串口径拼错误消息/描述。
//! 这些函数只在媒体时间线实现中使用。

/// `Math.round(x)`：半值向正无穷取整。
pub fn js_round(value: f64) -> f64 {
    (value + 0.5).floor()
}

/// `Math.round(value / multiple) * multiple`（`roundToMultiple`）。
pub fn js_round_to_multiple(value: f64, multiple: f64) -> f64 {
    js_round(value / multiple) * multiple
}

/// JS `Number#toString` 的常用子集：整数不带 `.0`，其余用最短往返表示。
pub fn js_number(value: f64) -> String {
    if !value.is_finite() {
        return if value.is_nan() {
            "NaN".to_string()
        } else if value > 0.0 {
            "Infinity".to_string()
        } else {
            "-Infinity".to_string()
        };
    }
    if value == 0.0 {
        return "0".to_string();
    }
    if value.fract() == 0.0 && value.abs() < 1e21 {
        return format!("{}", value as i64);
    }
    format!("{value}")
}
