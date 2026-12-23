//! JavaScript `JSON.stringify` semantics over `serde_json::Value`.
//!
//! The tree is a `serde_json::Value` with the `preserve_order` feature, so an
//! object keeps the insertion order of its keys. [`stringify`] rewrites that
//! order the way JavaScript property order works: integer-index keys first in
//! ascending numeric order, then every other key in insertion order. Numbers,
//! strings and JSON quoting use the JavaScript rules:
//!
//! * a number is written with ECMAScript `Number::toString` (`1`, not `1.0`;
//!   `1e+21`, not `1000000000000000000000`; `1e20` with all its digits; `-0`
//!   as `0`);
//! * `NaN` and the infinities become `null`;
//! * strings are quoted with [`bb_jsstr`]'s JSON escaping, including `\udxxx`
//!   for lone surrogates and no escaping of U+2028 or U+2029.
//!
//! Values that JSON cannot carry are represented by the one-key marker objects
//! the bridge uses. A marker is recognized only when it is the sole key of an
//! object:
//!
//! | marker | JavaScript value | JSON text |
//! | --- | --- | --- |
//! | `$undefined` | `undefined` | omitted in an object, `null` in an array |
//! | `$num` | `NaN`, `Infinity`, `-Infinity` or `-0` | `null`, `null`, `null`, `0` |
//! | `$utf16` | a string from UTF-16 units | quoted string |
//! | `$bigint` | a bigint | `TypeError` |
//! | `$date` | a date, as `toISOString()` or `"Invalid"` | quoted ISO text, `null` when invalid |
//! | `$regexp`, `$map`, `$set` | a regular expression, map or set | `{}` |
//! | `$bytes` | a `Uint8Array` | numeric-key object |
//! | `$buffer` | a Node `Buffer` | `{"type":"Buffer","data":[...]}` (its `toJSON`) |
//! | `$object` | an ordinary object hidden behind the marker | its keys and values |
//!
//! `$object` removes only the wrapper: the inner object is serialized as a
//! plain object, but each of its property values is still read as a JavaScript
//! value, so a value such as `{"$num": "NaN"}` under it still becomes `null`.
//! That is how a plain object shaped like a marker is kept distinct from the
//! marker itself.
//!
//! `$bytes` (`Uint8Array`) is written as a numeric-key object
//! (`{"0":1,"1":2}`); `$buffer` (Node `Buffer`) is written through its own
//! `toJSON` as `{"type":"Buffer","data":[1,2]}`.
//! method; the byte-container contract is deliberate here and is stated in the
//! marker table.
//!
//! `$date` is expected to hold the exact text of `Date.prototype.toISOString`
//! or `"Invalid"`. That text is validated and written unchanged; any other text
//! is treated as an invalid date and written as `null`.
//!
//! A value-shaped marker whose value does not have the expected shape (for
//! example `{"$bytes": [1, "x"]}`) is serialized as an ordinary object, so
//! malformed input never silently changes type. `$undefined` and `$bigint` are
//! recognized by their key alone, as the bridge's decoder does.
//!
//! # Cycles
//!
//! A `serde_json::Value` is a tree and cannot contain a cycle, so [`stringify`]
//! has no circular case. [`stringify_graph`] accepts a small node/reference
//! graph and reports the `TypeError` text `JSON.stringify` produces, including
//! the path from the repeated node to the closing edge. The generated corpus
//! uses that entry point for its circular cases.

#![forbid(unsafe_code)]

use std::fmt;

use bb_jsstr::{quote_units, to_json_string};
use serde_json::{Map, Value};

/// The largest integer that is an array index in JavaScript property order:
/// 2^32 - 2. The key `"4294967295"` is an ordinary string key.
const MAX_ARRAY_INDEX: u64 = 4_294_967_294;

/// The largest time value a JavaScript `Date` accepts, in milliseconds.
const MAX_DATE_MS: f64 = 8_640_000_000_000_000.0;

/// A failure from [`stringify`] or [`stringify_graph`].
///
/// [`JsonError::BigInt`] and [`JsonError::Circular`] are the `TypeError`s
/// `JSON.stringify` throws. [`JsonError::Undefined`] is not an exception in
/// JavaScript: `JSON.stringify(undefined)` returns `undefined` rather than
/// text, and this API signals that case with a distinct error so a caller can
/// reproduce the return value. [`JsonError::InvalidGraph`] is a malformed
/// [`Graph`] reference, not a JavaScript error.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum JsonError {
    /// The top-level value was `undefined`; there is no JSON text.
    Undefined,
    /// A `$bigint` marker; JavaScript throws `TypeError`.
    BigInt,
    /// A cycle; the payload is the full `TypeError` message, path included.
    Circular(String),
    /// A [`Graph`] reference that points past the node list.
    InvalidGraph(String),
}

impl JsonError {
    /// The error class name: `"TypeError"` for the two JavaScript errors.
    ///
    /// `Undefined` reports `"Undefined"` and `InvalidGraph` reports `"Error"`;
    /// neither is a JavaScript exception.
    pub fn name(&self) -> &'static str {
        match self {
            Self::BigInt | Self::Circular(_) => "TypeError",
            Self::Undefined => "Undefined",
            Self::InvalidGraph(_) => "Error",
        }
    }

    /// The message without the class-name prefix.
    pub fn message(&self) -> String {
        match self {
            Self::Undefined => "JSON.stringify returned undefined".to_owned(),
            Self::BigInt => "Do not know how to serialize a BigInt".to_owned(),
            Self::Circular(message) | Self::InvalidGraph(message) => message.clone(),
        }
    }

    /// Whether this is one of the `TypeError`s `JSON.stringify` throws.
    pub fn is_type_error(&self) -> bool {
        matches!(self, Self::BigInt | Self::Circular(_))
    }

    /// Whether this is the `JSON.stringify(undefined)` result.
    pub fn returns_undefined(&self) -> bool {
        matches!(self, Self::Undefined)
    }
}

impl fmt::Display for JsonError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        if self.returns_undefined() {
            return formatter.write_str("undefined");
        }
        write!(formatter, "{}: {}", self.name(), self.message())
    }
}

impl std::error::Error for JsonError {}

/// ECMAScript `Number::toString`, including `NaN`, the infinities, `-0` and
/// the `1e21` / `1e-7` exponent thresholds.
///
/// This is `String(value)`, not JSON's number rule: `format_number(f64::NAN)`
/// is `"NaN"` and `format_number(-0.0)` is `"0"`. [`stringify`] writes the
/// non-finite values as `null` before calling it.
pub fn format_number(value: f64) -> String {
    let mut buffer = ryu_js::Buffer::new();
    buffer.format(value).to_owned()
}

/// The JSON string literal of raw UTF-16 code units.
///
/// This is `JSON.stringify`'s quoting applied to the units. A well-formed
/// surrogate pair is written as the character it encodes; an unpaired
/// surrogate becomes `\udxxx`. The result includes the surrounding quotes.
pub fn json_quote_units(units: &[u16]) -> String {
    quote_units(units)
}

/// A JSON value that may contain marker objects, written as `JSON.stringify`
/// would write the value the markers stand for.
///
/// The top-level `$undefined` marker has no text form and returns
/// [`JsonError::Undefined`]. A `$bigint` marker anywhere the serializer visits
/// returns [`JsonError::BigInt`]; one hidden under `$regexp`, `$map` or `$set`
/// is not visited and therefore does not throw, just as `JSON.stringify` does
/// not inspect a `RegExp`'s, `Map`'s or `Set`'s entries. See the module
/// documentation for the marker table, key ordering and `$buffer` handling.
pub fn stringify(value: &Value) -> Result<String, JsonError> {
    if is_undefined_marker(value) {
        return Err(JsonError::Undefined);
    }
    let mut out = String::new();
    write_value(value, &mut out)?;
    Ok(out)
}

/// A value in a possibly cyclic object graph for [`stringify_graph`].
///
/// Graph nodes are plain JavaScript objects and arrays; everything else is an
/// ordinary marker-encoded [`GraphValue::Value`].
#[derive(Clone, Debug, PartialEq)]
pub enum GraphNode {
    /// A plain object: property names in insertion order and their values.
    Object(Vec<(String, GraphValue)>),
    /// An array: element values in index order.
    Array(Vec<GraphValue>),
}

/// A child in a [`Graph`] node.
#[derive(Clone, Debug, PartialEq)]
pub enum GraphValue {
    /// A reference to `Graph::nodes[index]`. A reference that reaches a node
    /// already on the current path closes a cycle.
    Ref(usize),
    /// A tree value, marker-encoded as in [`stringify`].
    Value(Value),
}

/// A possibly cyclic JavaScript value graph for [`stringify_graph`].
///
/// For a self-referencing object `o.self = o`:
///
/// ```text
/// let graph = Graph {
///     root: GraphValue::Ref(0),
///     nodes: vec![GraphNode::Object(vec![(
///         "self".to_owned(),
///         GraphValue::Ref(0),
///     )])],
/// };
/// let error = bb_json::stringify_graph(&graph).unwrap_err();
/// assert!(error.to_string().starts_with("TypeError: Converting circular structure to JSON"));
/// ```
#[derive(Clone, Debug, PartialEq)]
pub struct Graph {
    /// Where serialization starts. A [`GraphValue::Ref`] must point into
    /// `nodes`; a [`GraphValue::Value`] is written as an ordinary value.
    pub root: GraphValue,
    /// The nodes referenced by [`GraphValue::Ref`].
    pub nodes: Vec<GraphNode>,
}

/// Write a possibly cyclic graph as `JSON.stringify` would, reporting a cycle
/// as the same `TypeError` text.
///
/// The message has the same shape as the runtime's:
///
/// ```text
/// Converting circular structure to JSON
///     --> starting at object with constructor 'Object'
///     |     property 'b' -> object with constructor 'Object'
///     --- property 'a' closes the circle
/// ```
///
/// Objects and arrays are reported as `'Object'` and `'Array'`; an object
/// property is labeled `property '<name>'` and an array element `index <n>`.
/// The starting node is the repeated node, and the listed path runs from that
/// node around the cycle to the closing edge. Objects visit integer-index keys
/// first in ascending order and then the remaining keys in insertion order, so
/// the first cycle found matches `JSON.stringify`'s traversal.
///
/// A `$bigint` leaf throws when it is reached, before any later cycle. A
/// reference outside `nodes` reports [`JsonError::InvalidGraph`]. A root or
/// property whose leaf value is `$undefined` follows the ordinary omission
/// rules: omitted from an object, `null` in an array, and
/// [`JsonError::Undefined`] for a top-level value.
pub fn stringify_graph(graph: &Graph) -> Result<String, JsonError> {
    let mut writer = GraphWriter {
        graph,
        out: String::new(),
        stack: Vec::new(),
        path: Vec::new(),
    };
    match &graph.root {
        GraphValue::Value(value) => {
            if is_undefined_marker(value) {
                return Err(JsonError::Undefined);
            }
            write_value(value, &mut writer.out)?;
        }
        GraphValue::Ref(index) => {
            let index = *index;
            if index >= graph.nodes.len() {
                return Err(JsonError::InvalidGraph(format!(
                    "root reference {index} is out of range"
                )));
            }
            writer.stack.push(index);
            writer.write_node(index)?;
        }
    }
    Ok(writer.out)
}

// --- value serialization ---------------------------------------------------

fn is_undefined_marker(value: &Value) -> bool {
    value
        .as_object()
        .is_some_and(|map| map.len() == 1 && map.contains_key("$undefined"))
}

/// Write a value that is known not to be a top-level `undefined`. Objects and
/// arrays decide for themselves whether a child is omitted or written as
/// `null`; a child value is only passed here when it has JSON text.
fn write_value(value: &Value, out: &mut String) -> Result<(), JsonError> {
    if is_undefined_marker(value) {
        return Err(JsonError::Undefined);
    }
    match value {
        Value::Null => out.push_str("null"),
        Value::Bool(true) => out.push_str("true"),
        Value::Bool(false) => out.push_str("false"),
        Value::Number(number) => {
            write_json_number(number.as_f64().unwrap_or(f64::NAN), out);
        }
        Value::String(text) => out.push_str(&to_json_string(text)),
        Value::Array(items) => {
            out.push('[');
            for (index, item) in items.iter().enumerate() {
                if index > 0 {
                    out.push(',');
                }
                if is_undefined_marker(item) {
                    out.push_str("null");
                } else {
                    write_value(item, out)?;
                }
            }
            out.push(']');
        }
        Value::Object(map) => write_object(map, out)?,
    }
    Ok(())
}

/// Write an object, first applying marker semantics when the object is a
/// one-key marker with a valid value shape; otherwise write a plain object.
fn write_object(map: &Map<String, Value>, out: &mut String) -> Result<(), JsonError> {
    if map.len() == 1 {
        if let Some((key, raw)) = map.iter().next() {
            match key.as_str() {
                "$undefined" => return Err(JsonError::Undefined),
                "$bigint" => return Err(JsonError::BigInt),
                "$num" => {
                    write_json_number(marker_number(raw), out);
                    return Ok(());
                }
                "$utf16" => {
                    if let Some(units) = utf16_units(raw) {
                        out.push_str(&quote_units(&units));
                        return Ok(());
                    }
                }
                "$date" => {
                    if let Some(text) = raw.as_str() {
                        write_date_marker(text, out);
                        return Ok(());
                    }
                }
                "$regexp" => {
                    if raw.is_object() {
                        out.push_str("{}");
                        return Ok(());
                    }
                }
                "$map" | "$set" => {
                    if raw.is_array() {
                        out.push_str("{}");
                        return Ok(());
                    }
                }
                "$bytes" => {
                    if let Some(items) = raw.as_array() {
                        if write_bytes_object(items, out) {
                            return Ok(());
                        }
                    }
                }
                "$buffer" => {
                    if let Some(items) = raw.as_array() {
                        out.push_str("{\"type\":\"Buffer\",\"data\":[");
                        for (index, item) in items.iter().enumerate() {
                            if index > 0 {
                                out.push(',');
                            }
                            out.push_str(&format_number(item.as_f64().unwrap_or(f64::NAN)));
                        }
                        out.push_str("]}");
                        return Ok(());
                    }
                }
                "$object" => {
                    if let Some(inner) = raw.as_object() {
                        write_plain_object(inner, out)?;
                        return Ok(());
                    }
                }
                _ => {}
            }
        }
    }
    write_plain_object(map, out)
}

/// Write an object with JavaScript property order. A property whose value is
/// the `$undefined` marker is omitted; every other value is written normally.
fn write_plain_object(map: &Map<String, Value>, out: &mut String) -> Result<(), JsonError> {
    out.push('{');
    let mut first = true;
    for key in ordered_keys(map) {
        let Some(value) = map.get(key) else {
            continue;
        };
        if is_undefined_marker(value) {
            continue;
        }
        if !first {
            out.push(',');
        }
        first = false;
        out.push_str(&to_json_string(key));
        out.push(':');
        write_value(value, out)?;
    }
    out.push('}');
    Ok(())
}

/// The `$num` marker's value as a JavaScript number.
///
/// The canonical marker strings are handled directly; any other string is
/// parsed as a decimal float, and an unparseable value becomes `NaN` (and so
/// `null` in JSON), which is what `Number(...)` followed by `JSON.stringify`
/// produces. Numbers are used directly; booleans and `null` follow
/// `Number(...)`.
fn marker_number(raw: &Value) -> f64 {
    match raw {
        Value::String(text) => match text.as_str() {
            "NaN" => f64::NAN,
            "Infinity" => f64::INFINITY,
            "-Infinity" => f64::NEG_INFINITY,
            "-0" => -0.0,
            other => other.parse::<f64>().unwrap_or(f64::NAN),
        },
        Value::Number(number) => number.as_f64().unwrap_or(f64::NAN),
        Value::Bool(true) => 1.0,
        Value::Bool(false) | Value::Null => 0.0,
        _ => f64::NAN,
    }
}

/// Write a JavaScript number in JSON: non-finite values become `null`, every
/// finite value uses ECMAScript `Number::toString`.
fn write_json_number(value: f64, out: &mut String) {
    if value.is_finite() {
        out.push_str(&format_number(value));
    } else {
        out.push_str("null");
    }
}

/// The units of a valid `$utf16` marker, or `None` when the shape is wrong
/// (not an array, or an element outside `0..=0xFFFF`).
fn utf16_units(value: &Value) -> Option<Vec<u16>> {
    value
        .as_array()?
        .iter()
        .map(|unit| {
            let number = unit.as_u64()?;
            u16::try_from(number).ok()
        })
        .collect()
}

/// Write a `$bytes` / `$buffer` array as a numeric-key object. The shape is
/// validated before anything is written so a malformed marker can fall back to
/// ordinary object serialization without leaving partial output.
fn write_bytes_object(items: &[Value], out: &mut String) -> bool {
    let mut numbers = Vec::with_capacity(items.len());
    for item in items {
        let Some(number) = item.as_f64() else {
            return false;
        };
        numbers.push(number);
    }
    out.push('{');
    for (index, number) in numbers.iter().enumerate() {
        if index > 0 {
            out.push(',');
        }
        out.push('"');
        out.push_str(&index.to_string());
        out.push_str("\":");
        write_json_number(*number, out);
    }
    out.push('}');
    true
}

/// Write a `$date` marker. The canonical `toISOString()` text is written
/// unchanged; `"Invalid"` and text that is not a canonical ISO string become
/// `null`.
fn write_date_marker(text: &str, out: &mut String) {
    if text == "Invalid" || parse_iso_date(text).is_none() {
        out.push_str("null");
    } else {
        out.push_str(&to_json_string(text));
    }
}

// --- JavaScript property order --------------------------------------------

/// The array index of a property key, or `None` for an ordinary string key.
///
/// A JavaScript array index is the canonical decimal spelling of an integer in
/// `0..=2^32-2`: no sign, no leading zero, no fraction, no exponent, and not
/// `4294967295` (which is the array `length` limit and therefore a string key).
fn array_index(key: &str) -> Option<u32> {
    let bytes = key.as_bytes();
    if bytes.is_empty() || bytes.len() > 10 {
        return None;
    }
    if bytes.len() > 1 && bytes[0] == b'0' {
        return None;
    }
    if !bytes.iter().all(|byte| byte.is_ascii_digit()) {
        return None;
    }
    let value: u64 = key.parse().ok()?;
    if value > MAX_ARRAY_INDEX {
        return None;
    }
    u32::try_from(value).ok()
}

/// Keys in JavaScript property order: array indices ascending, then the other
/// keys in insertion order.
fn ordered_keys(map: &Map<String, Value>) -> Vec<&str> {
    let mut indexed: Vec<(u32, &str)> = map
        .keys()
        .filter_map(|key| array_index(key.as_str()).map(|index| (index, key.as_str())))
        .collect();
    indexed.sort_unstable_by_key(|(index, _)| *index);
    let mut order: Vec<&str> = indexed.into_iter().map(|(_, key)| key).collect();
    order.extend(
        map.keys()
            .filter(|key| array_index(key.as_str()).is_none())
            .map(String::as_str),
    );
    order
}

/// Positions into a graph node's entry list, in JavaScript property order.
fn ordered_graph_entries(entries: &[(String, GraphValue)]) -> Vec<usize> {
    let mut indexed: Vec<(u32, usize)> = entries
        .iter()
        .enumerate()
        .filter_map(|(position, (key, _))| array_index(key).map(|index| (index, position)))
        .collect();
    indexed.sort_unstable_by_key(|(index, _)| *index);
    let mut order: Vec<usize> = indexed.into_iter().map(|(_, position)| position).collect();
    order.extend(
        entries
            .iter()
            .enumerate()
            .filter(|(_, (key, _))| array_index(key).is_none())
            .map(|(position, _)| position),
    );
    order
}

// --- graph serialization ---------------------------------------------------

struct GraphWriter<'a> {
    graph: &'a Graph,
    out: String,
    /// Node indices currently being written, outermost first.
    stack: Vec<usize>,
    /// Edge labels from `stack[0]` to `stack[1]`, and so on.
    path: Vec<String>,
}

impl GraphWriter<'_> {
    fn write_child(&mut self, child: &GraphValue, edge: &str) -> Result<(), JsonError> {
        match child {
            GraphValue::Value(value) => write_value(value, &mut self.out),
            GraphValue::Ref(index) => {
                if let Some(position) = self.stack.iter().position(|node| node == index) {
                    return Err(self.circular_error(position, edge));
                }
                self.path.push(edge.to_owned());
                self.stack.push(*index);
                self.write_node(*index)?;
                self.stack.pop();
                self.path.pop();
                Ok(())
            }
        }
    }

    fn write_node(&mut self, index: usize) -> Result<(), JsonError> {
        let graph = self.graph;
        let Some(node) = graph.nodes.get(index) else {
            return Err(JsonError::InvalidGraph(format!(
                "node reference {index} is out of range"
            )));
        };
        match node {
            GraphNode::Array(items) => {
                self.out.push('[');
                for (item_index, child) in items.iter().enumerate() {
                    if item_index > 0 {
                        self.out.push(',');
                    }
                    if is_undefined_child(child) {
                        self.out.push_str("null");
                    } else {
                        let edge = format!("index {item_index}");
                        self.write_child(child, &edge)?;
                    }
                }
                self.out.push(']');
            }
            GraphNode::Object(entries) => {
                self.out.push('{');
                let mut first = true;
                for entry_index in ordered_graph_entries(entries) {
                    let (key, child) = &entries[entry_index];
                    if is_undefined_child(child) {
                        continue;
                    }
                    if !first {
                        self.out.push(',');
                    }
                    first = false;
                    self.out.push_str(&to_json_string(key));
                    self.out.push(':');
                    let edge = format!("property '{key}'");
                    self.write_child(child, &edge)?;
                }
                self.out.push('}');
            }
        }
        Ok(())
    }

    /// Build the runtime's circular-structure message. `position` is where the
    /// repeated node sits on the stack and `closing` labels the edge that
    /// reaches it again.
    fn circular_error(&self, position: usize, closing: &str) -> JsonError {
        let start = self.stack[position];
        let mut message = String::from("Converting circular structure to JSON");
        message.push_str("\n    --> starting at object with constructor '");
        message.push_str(self.constructor(start));
        message.push('\'');
        for path_index in position..self.stack.len().saturating_sub(1) {
            message.push_str("\n    |     ");
            message.push_str(&self.path[path_index]);
            message.push_str(" -> object with constructor '");
            message.push_str(self.constructor(self.stack[path_index + 1]));
            message.push('\'');
        }
        message.push_str("\n    --- ");
        message.push_str(closing);
        message.push_str(" closes the circle");
        JsonError::Circular(message)
    }

    fn constructor(&self, index: usize) -> &'static str {
        match self.graph.nodes.get(index) {
            Some(GraphNode::Array(_)) => "Array",
            _ => "Object",
        }
    }
}

/// A graph child that is a `$undefined` leaf; it is omitted from an object and
/// written as `null` in an array before `write_child` is called.
fn is_undefined_child(child: &GraphValue) -> bool {
    matches!(child, GraphValue::Value(value) if is_undefined_marker(value))
}

// --- date text -------------------------------------------------------------

/// `Date.prototype.toISOString` of a time value, or `None` where JavaScript
/// would throw for an invalid date. The time value is clipped as `new Date(t)`
/// clips it.
fn iso_date(millis: f64) -> Option<String> {
    if millis.is_nan() || millis.abs() > MAX_DATE_MS {
        return None;
    }
    let millis = millis.trunc() as i64;
    let (days, in_day) = (millis.div_euclid(86_400_000), millis.rem_euclid(86_400_000));
    let (year, month, day) = civil_from_days(days);
    let year = if (0..=9999).contains(&year) {
        format!("{year:04}")
    } else if year < 0 {
        format!("-{:06}", -year)
    } else {
        format!("+{year:06}")
    };
    Some(format!(
        "{year}-{month:02}-{day:02}T{:02}:{:02}:{:02}.{:03}Z",
        in_day / 3_600_000,
        in_day / 60_000 % 60,
        in_day / 1000 % 60,
        in_day % 1000
    ))
}

/// The time value whose `toISOString()` is exactly `text`, or `None` when the
/// text is not a canonical ISO string.
///
/// The marker contract carries `toISOString()` output, so this checks the
/// round trip rather than implementing the general `Date.parse` grammar: a
/// six-digit expanded year, the milliseconds field, the `Z` suffix and a real
/// calendar day all have to reconstruct the same text.
fn parse_iso_date(text: &str) -> Option<f64> {
    let bytes = text.as_bytes();
    let (year, rest) = match bytes.first()? {
        b'+' => (digits(bytes.get(1..7)?)?, bytes.get(7..)?),
        b'-' => (-digits(bytes.get(1..7)?)?, bytes.get(7..)?),
        _ => (digits(bytes.get(..4)?)?, bytes.get(4..)?),
    };
    let field = |at: usize, len: usize| rest.get(at..at + len).and_then(digits);
    let days = days_from_civil(year, field(1, 2)?, field(4, 2)?);
    let millis = days
        .checked_mul(86_400_000)?
        .checked_add(field(7, 2)? * 3_600_000)?
        .checked_add(field(10, 2)? * 60_000)?
        .checked_add(field(13, 2)? * 1000)?
        .checked_add(field(16, 3)?)?;
    let value = millis as f64;
    (iso_date(value).as_deref() == Some(text)).then_some(value)
}

fn digits(bytes: &[u8]) -> Option<i64> {
    bytes.iter().try_fold(0i64, |value, &byte| {
        byte.is_ascii_digit()
            .then(|| value * 10 + i64::from(byte - b'0'))
    })
}

/// Days since 1970-01-01 of a proleptic Gregorian date (month 1 to 12).
fn days_from_civil(year: i64, month: i64, day: i64) -> i64 {
    let year = if month <= 2 { year - 1 } else { year };
    let era = year.div_euclid(400);
    let year_of_era = year.rem_euclid(400);
    let day_of_year = (153 * (month + if month > 2 { -3 } else { 9 }) + 2) / 5 + day - 1;
    let day_of_era = year_of_era * 365 + year_of_era / 4 - year_of_era / 100 + day_of_year;
    era * 146_097 + day_of_era - 719_468
}

/// The proleptic Gregorian date of a day since 1970-01-01.
fn civil_from_days(days: i64) -> (i64, i64, i64) {
    let shifted = days + 719_468;
    let era = shifted.div_euclid(146_097);
    let day_of_era = shifted.rem_euclid(146_097);
    let year_of_era =
        (day_of_era - day_of_era / 1460 + day_of_era / 36_524 - day_of_era / 146_096) / 365;
    let day_of_year = day_of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
    let month_term = (5 * day_of_year + 2) / 153;
    let day = day_of_year - (153 * month_term + 2) / 5 + 1;
    let month = if month_term < 10 {
        month_term + 3
    } else {
        month_term - 9
    };
    let year = year_of_era + era * 400 + i64::from(month <= 2);
    (year, month, day)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn parse(text: &str) -> Value {
        serde_json::from_str(text).expect("test input parses")
    }

    #[test]
    fn formats_numbers_like_javascript() {
        for (value, expected) in [
            (0.0, "0"),
            (-0.0, "0"),
            (1.0, "1"),
            (-1.0, "-1"),
            (0.1, "0.1"),
            (0.30000000000000004, "0.30000000000000004"),
            (1e20, "100000000000000000000"),
            (1e21, "1e+21"),
            (1e-6, "0.000001"),
            (1e-7, "1e-7"),
            (5e-324, "5e-324"),
            (1.7976931348623157e308, "1.7976931348623157e+308"),
            (9007199254740992.0, "9007199254740992"),
            (f64::NAN, "NaN"),
            (f64::INFINITY, "Infinity"),
            (f64::NEG_INFINITY, "-Infinity"),
        ] {
            assert_eq!(format_number(value), expected, "{value:?}");
        }
    }

    #[test]
    fn json_numbers_use_null_for_non_finite() {
        assert_eq!(stringify(&json!({"n": f64::NAN})).unwrap(), r#"{"n":null}"#);
        assert_eq!(stringify(&json!(f64::INFINITY)).unwrap(), "null");
        assert_eq!(stringify(&json!(-0.0)).unwrap(), "0");
        // The $num marker is the only way NaN reaches a tree.
        assert_eq!(stringify(&parse(r#"{"$num":"NaN"}"#)).unwrap(), "null");
        assert_eq!(stringify(&parse(r#"{"$num":"-0"}"#)).unwrap(), "0");
        assert_eq!(stringify(&parse(r#"{"$num":"Infinity"}"#)).unwrap(), "null");
        assert_eq!(
            stringify(&parse(r#"{"$num":"-Infinity"}"#)).unwrap(),
            "null"
        );
    }

    #[test]
    fn quotes_units_and_lone_surrogates() {
        assert_eq!(json_quote_units(&[0xD83D, 0xDE00]), "\"😀\"");
        assert_eq!(json_quote_units(&[0xD800]), "\"\\ud800\"");
        assert_eq!(
            json_quote_units(&[0x00, 0x08, 0x09, 0x0A, 0x0C, 0x0D, 0x22, 0x5C]),
            "\"\\u0000\\b\\t\\n\\f\\r\\\"\\\\\""
        );
        assert_eq!(json_quote_units(&[0x2028, 0x2029]), "\"\u{2028}\u{2029}\"");
    }

    #[test]
    fn orders_keys_by_javascript_property_order() {
        let value = parse(r#"{"b":1,"2":2,"a":3,"1":4,"4294967295":5,"4294967294":6}"#);
        assert_eq!(
            stringify(&value).unwrap(),
            r#"{"1":4,"2":2,"4294967294":6,"b":1,"a":3,"4294967295":5}"#
        );
        let value = parse(r#"{"z":1,"10":2,"2":3,"a":{"y":1,"2":2,"1":3,"b":4}}"#);
        assert_eq!(
            stringify(&value).unwrap(),
            r#"{"2":3,"10":2,"z":1,"a":{"1":3,"2":2,"y":1,"b":4}}"#
        );
    }

    #[test]
    fn marker_semantics_and_errors() {
        assert_eq!(
            stringify(&parse(r#"{"a":{"$undefined":true},"b":1}"#)).unwrap(),
            r#"{"b":1}"#
        );
        assert_eq!(
            stringify(&parse(r#"[{"$undefined":true},1]"#)).unwrap(),
            "[null,1]"
        );
        assert_eq!(
            stringify(&parse(r#"{"$undefined":true}"#)).unwrap_err(),
            JsonError::Undefined
        );
        assert_eq!(
            stringify(&parse(r#"{"$bigint":"1"}"#)).unwrap_err(),
            JsonError::BigInt
        );
        assert_eq!(
            stringify(&parse(r#"{"a":[1,{"$bigint":"2"}]}"#)).unwrap_err(),
            JsonError::BigInt
        );
        assert_eq!(
            stringify(&parse(r#"{"$bigint":"1"}"#))
                .unwrap_err()
                .to_string(),
            "TypeError: Do not know how to serialize a BigInt"
        );
        assert_eq!(
            stringify(&parse(r#"{"$regexp":{"source":"a","flags":"g"}}"#)).unwrap(),
            "{}"
        );
        assert_eq!(stringify(&parse(r#"{"$map":[["a",1]]}"#)).unwrap(), "{}");
        assert_eq!(stringify(&parse(r#"{"$set":[1,2]}"#)).unwrap(), "{}");
        assert_eq!(
            stringify(&parse(r#"{"$bytes":[1,2,255]}"#)).unwrap(),
            r#"{"0":1,"1":2,"2":255}"#
        );
        assert_eq!(
            stringify(&parse(r#"{"$buffer":[0,255]}"#)).unwrap(),
            r#"{"type":"Buffer","data":[0,255]}"#
        );
        assert_eq!(
            stringify(&parse(r#"{"$utf16":[55357,56832]}"#)).unwrap(),
            "\"😀\""
        );
        assert_eq!(
            stringify(&parse(r#"{"$utf16":[55296]}"#)).unwrap(),
            "\"\\ud800\""
        );
        assert_eq!(
            stringify(&parse(r#"{"$date":"1970-01-01T00:00:00.000Z"}"#)).unwrap(),
            "\"1970-01-01T00:00:00.000Z\""
        );
        assert_eq!(stringify(&parse(r#"{"$date":"Invalid"}"#)).unwrap(), "null");
        // A malformed marker shape is an ordinary object.
        assert_eq!(
            stringify(&parse(r#"{"$bytes":[1,"x"]}"#)).unwrap(),
            r#"{"$bytes":[1,"x"]}"#
        );
        assert_eq!(
            stringify(&parse(r#"{"$object":{"$num":"NaN"}}"#)).unwrap(),
            r#"{"$num":"NaN"}"#
        );
        assert_eq!(
            stringify(&parse(
                r#"{"$object":{"a":{"$num":"NaN"},"b":{"$undefined":true}}}"#
            ))
            .unwrap(),
            r#"{"a":null}"#
        );
    }

    #[test]
    fn graph_reports_the_runtime_circular_message() {
        let graph = Graph {
            root: GraphValue::Ref(0),
            nodes: vec![GraphNode::Object(vec![(
                "self".to_owned(),
                GraphValue::Ref(0),
            )])],
        };
        let error = stringify_graph(&graph).unwrap_err();
        assert_eq!(error.name(), "TypeError");
        assert_eq!(
            error.to_string(),
            "TypeError: Converting circular structure to JSON\n    --> starting at object with constructor 'Object'\n    --- property 'self' closes the circle"
        );
        assert_eq!(
            stringify_graph(&Graph {
                root: GraphValue::Ref(0),
                nodes: vec![GraphNode::Array(vec![GraphValue::Ref(0)])],
            })
            .unwrap_err()
            .to_string(),
            "TypeError: Converting circular structure to JSON\n    --> starting at object with constructor 'Array'\n    --- index 0 closes the circle"
        );
    }

    #[test]
    fn graph_handles_shared_references_and_bad_links() {
        let shared = GraphNode::Object(vec![("x".to_owned(), GraphValue::Value(json!(1)))]);
        let graph = Graph {
            root: GraphValue::Ref(0),
            nodes: vec![
                GraphNode::Object(vec![
                    ("a".to_owned(), GraphValue::Ref(1)),
                    ("b".to_owned(), GraphValue::Ref(1)),
                ]),
                shared,
            ],
        };
        assert_eq!(
            stringify_graph(&graph).unwrap(),
            r#"{"a":{"x":1},"b":{"x":1}}"#
        );

        let bad = Graph {
            root: GraphValue::Ref(2),
            nodes: Vec::new(),
        };
        let error = stringify_graph(&bad).unwrap_err();
        assert_eq!(error.name(), "Error");
        assert!(
            error.message().contains("out of range"),
            "{}",
            error.message()
        );
        assert!(!error.is_type_error());
    }
}
