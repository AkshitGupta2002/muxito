//! muxito — One terminal. All your sessions.
//!
//! Library crate behind the `muxito` binary. Exposed so integration tests
//! and the synthetic benchmark can reuse the collector, engine and app logic
//! without going through a terminal.
//!
//! Module overview:
//! * [`collector`]: tmux + `/proc` + NVML sampling (local host).
//! * [`engine`]: attribution, aggregation, activity classification, bounded
//!   history and event timeline (pure, no I/O).
//! * [`app`]: interactive state machine, worker threads and terminal lifecycle.
//! * [`ui`]: ratatui rendering of the three views.
//! * [`cli`], [`report`], [`format`], [`model`], [`sanitize`]: CLI parsing,
//!   one-shot reports, formatting helpers, the data model and terminal output
//!   sanitization.

pub mod app;
pub mod askpass;
pub mod cli;
pub mod collector;
pub mod engine;
pub mod format;
pub mod model;
pub mod report;
pub mod sanitize;
pub mod ui;
