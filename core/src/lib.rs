//! md-editor-core: the headless engine — vault, index, search, SQLite state, PDF reader. No UI.

#![forbid(unsafe_code)]
#![warn(missing_debug_implementations, clippy::unwrap_used)]

pub mod attachments;
pub mod citations;
pub mod config;
pub mod daily;
pub mod file_index;
pub mod history;
pub mod math_eval;
pub mod pdf;
pub mod references;
pub mod sqlite_eval;
pub mod state;
pub mod tags;
pub mod tracker;
pub mod types;
pub mod vault;

pub use state::AppState;

#[cfg(test)]
mod massive_tests;
