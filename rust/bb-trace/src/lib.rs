// Existing style lints kept as-is to preserve byte-level behavior; gate runs clippy with -D warnings.
#![allow(
    clippy::for_kv_map,
    clippy::if_same_then_else,
    clippy::iter_cloned_collect,
    clippy::manual_clamp,
    clippy::manual_contains,
    clippy::manual_strip,
    clippy::map_clone,
    clippy::needless_lifetimes,
    clippy::neg_cmp_op_on_partial_ord,
    clippy::question_mark,
    clippy::redundant_locals,
    clippy::type_complexity
)]

//! `bb-trace`: Trace v3 export, offline analysis, diff, replay extraction and
//! the offline HTML viewer, independent of the daemon and the browser.
//!
//! The crate is pure: it reads and writes no files, starts no processes and
//! makes no network calls. The CLI layer supplies file contents, output sinks
//! and RPC results. Everything here mirrors the JavaScript trace modules the
//! CLI used before the port, down to the byte of the produced JSON, HTML and
//! text, so a trace recorded and exported by either implementation compares
//! equal.

pub mod budget;
pub mod cli;
pub mod diagnostic;
pub mod dryrun;
pub mod js;
pub mod parse;
pub mod record;
pub mod replay;
pub mod spans;
pub mod summary;
pub mod v3;
pub mod viewer;

pub use js::{
    byte_length, finite_number, floor_or, format_number, js_number, js_round, js_string,
    quote_string, round_to, to_compact, to_pretty, JsValue,
};
