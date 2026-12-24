//! Lift unit for the bridge app.
//!
//! The front door routes every command here; the port functions call the crates that answer
//! them (the CLI and the MCP stdio server), so the lifted binary has one library behind it.

#![forbid(unsafe_code)]

pub mod port;
