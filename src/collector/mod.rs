//! Collectors produce standardized [`Snapshot`]s for the engine and UI.
//!
//! * [`local`] monitors the local machine through the platform backend
//!   (`linux` reads `/proc`, `macos` reads libproc/sysctl), which
//!   normalizes both into [`platform`] records.
//! * [`ssh`] monitors remote Linux hosts through the user's OpenSSH client and
//!   reuses the same engine (`payload` parses the remote `/proc`-style data).
//! * Windows has no local backend in 0.3.0; `platform::LOCAL_SUPPORTED` is
//!   false there and the CLI refuses local targets.
//!
//! Every snapshot carries the identity of the host, of the tmux server and of
//! the collection time, plus per-metric availability (`Option` fields) and
//! stable session/process identities — the fields a remote collector needs.

pub mod gpu;
#[cfg(target_os = "linux")]
pub mod linux;
pub mod local;
#[cfg(target_os = "macos")]
pub mod macos;
pub mod payload;
pub mod platform;
pub mod ssh;
pub mod ssh_persistent;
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
