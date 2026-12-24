//! Collectors produce standardized [`Snapshot`]s for the engine and UI.
//!
//! The MVP ships [`local::LocalCollector`] only. A remote collector over SSH
//! is an explicit future requirement; it can implement [`Collector`] without
//! any UI changes (see `docs/roadmap.md`).
//!
//! Every snapshot carries the identity of the host, of the tmux server and of
//! the collection time, plus per-metric availability (`Option` fields) and
//! stable session/process identities — the fields a remote collector needs.

pub mod gpu;
pub mod local;
pub mod payload;
pub mod procfs;
pub mod ssh;
pub mod tmux;

use crate::model::Snapshot;

/// A host collector.
pub trait Collector {
    /// Take one sample. Must not block indefinitely and must tolerate missing
    /// hardware, binaries and permissions by degrading gracefully.
    fn sample(&mut self) -> Snapshot;
}

pub use local::CollectorConfig;
pub use ssh::{SshCollector, SshCollectorConfig, SshTarget};
