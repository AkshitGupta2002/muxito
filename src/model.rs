//! Core data model shared by collectors, engine, CLI reports and UI.
//!
//! All timestamps are milliseconds since the Unix epoch (UTC) so that host
//! snapshots stay transportable. Metric fields are `Option` where a value can
//! be genuinely unavailable: `None` means "unknown / not supported", never 0.

use std::time::{SystemTime, UNIX_EPOCH};

/// Milliseconds since the Unix epoch (UTC).
pub fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

/// Deterministic, explainable activity classification of a session or pane.
/// The rules live in [`crate::engine::activity`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Activity {
    Active,
    Quiet,
    IdleCandidate,
    PossibleError,
    ResourcePressure,
    SilentResourceHolder,
    #[default]
    Unavailable,
}

impl Activity {
    /// Short label used in tables and cards.
    pub fn label(self) -> &'static str {
        match self {
            Activity::Active => "ACTIVE",
            Activity::Quiet => "QUIET",
            Activity::IdleCandidate => "IDLE?",
            Activity::PossibleError => "POSS.ERROR",
            Activity::ResourcePressure => "PRESSURE",
            Activity::SilentResourceHolder => "SILENT HOLDER",
            Activity::Unavailable => "N/A",
        }
    }

    /// Human readable statement of the heuristic behind this label.
    pub fn explain(self) -> &'static str {
        match self {
            Activity::Active => "recent CPU activity or observed terminal output change",
            Activity::Quiet => "low CPU activity, not quiet long enough to be an idle candidate",
            Activity::IdleCandidate => {
                "low CPU and no observed terminal output change for a while (not proof of being stuck)"
            }
            Activity::PossibleError => {
                "an error-like pattern was observed in captured terminal output (heuristic)"
            }
            Activity::ResourcePressure => {
                "CPU or summed RSS above the configured pressure threshold"
            }
            Activity::SilentResourceHolder => {
                "high memory footprint with low CPU activity (heuristic)"
            }
            Activity::Unavailable => "no usable metrics for this pane or session",
        }
    }
}

/// Static identity of the monitored host (and tmux server).
#[derive(Debug, Clone, Default)]
pub struct HostInfo {
    pub hostname: String,
    pub kernel: String,
    pub os: String,
    pub cpu_count: usize,
    pub tmux_version: Option<String>,
    /// Human readable tmux server identity ("default" or the socket path);
    /// for remote hosts this holds the SSH destination ("user@host[:port]").
    pub tmux_socket: String,
}

/// One monitored host inside a (possibly merged) snapshot.
#[derive(Debug, Clone, Default)]
pub struct HostEntry {
    /// Stable internal key / id tag: `local` or an SSH destination tag.
    pub key: String,
    /// Short display label (hostname reported by the host, or the destination).
    pub label: String,
    /// SSH destination (`user@host[:port]`) for remote hosts.
    pub destination: Option<String>,
    /// Last connection/collection error for this host, if any.
    pub error: Option<String>,
    /// Timestamp of the last successful sample of this host.
    pub sample_ts_ms: u64,
    pub is_remote: bool,
}

/// Separator between a host tag and a tmux id in remote identifiers.
pub const ID_SEP: char = '|';

/// Build a globally unique id for a remote object: `<host_tag>|<tmux id>`.
/// Local objects keep their native tmux ids.
pub fn prefixed_id(host_tag: &str, raw_id: &str) -> String {
    if raw_id.contains(ID_SEP) {
        raw_id.to_string()
    } else {
        format!("{host_tag}{ID_SEP}{raw_id}")
    }
}

/// The tmux-native part of an id (strips a `<host_tag>|` prefix if present).
pub fn display_id(id: &str) -> &str {
    match id.rsplit_once(ID_SEP) {
        Some((tag, raw))
            if !tag.is_empty()
                && (raw.starts_with('$') || raw.starts_with('%') || raw.starts_with('@')) =>
        {
            raw
        }
        _ => id,
    }
}

/// Host-wide resource metrics sampled from `/proc`.
#[derive(Debug, Clone, Default)]
pub struct HostMetrics {
    pub ts_ms: u64,
    /// CPU utilization in percent summed over all logical cores.
    /// `None` until two samples are available.
    pub cpu_pct: Option<f32>,
    pub cpu_per_core: Vec<f32>,
    pub load1: f32,
    pub load5: f32,
    pub load15: f32,
    pub mem_total_kb: u64,
    pub mem_available_kb: u64,
    pub mem_used_kb: u64,
    pub swap_total_kb: u64,
    pub swap_used_kb: u64,
}

/// One NVIDIA GPU as reported by NVML.
#[derive(Debug, Clone, Default)]
pub struct GpuDevice {
    pub index: u32,
    pub name: String,
    /// Device-wide GPU utilization percentage. Never a per-process value.
    pub util_pct: Option<u32>,
    pub mem_used_bytes: Option<u64>,
    pub mem_total_bytes: Option<u64>,
    pub temp_c: Option<u32>,
    pub power_w: Option<f64>,
}

/// GPU memory attributed to one host process (summed over devices).
#[derive(Debug, Clone, Default)]
pub struct GpuProcess {
    pub pid: u32,
    pub mem_bytes: u64,
}

/// Availability and payload of GPU monitoring.
///
/// Without the `gpu` feature `Ready` is never constructed by muxito itself,
/// but the variant stays part of the model (it is produced by the NVML
/// sampler and by test fixtures).
#[cfg_attr(not(feature = "gpu"), allow(dead_code))]
#[derive(Debug, Clone, Default)]
pub enum GpuState {
    /// GPU sampling is disabled by configuration.
    #[default]
    Disabled,
    /// GPU sampling was requested but is not possible on this host.
    Unavailable(String),
    /// GPU data available (possibly an empty device list).
    Ready {
        ts_ms: u64,
        devices: Vec<GpuDevice>,
        processes: Vec<GpuProcess>,
    },
}

impl GpuState {
    pub fn is_ready(&self) -> bool {
        matches!(self, GpuState::Ready { .. })
    }
}

/// One tmux session as reported by `tmux list-sessions`.
#[derive(Debug, Clone, Default)]
pub struct TmuxSession {
    pub id: String,
    pub name: String,
    /// Creation time (seconds since the Unix epoch) as reported by tmux.
    pub created: i64,
    pub attached: bool,
}

/// A window *link*: tmux windows belong to sessions, and the same window can
/// be linked into several sessions ("shared window" / grouped sessions).
#[derive(Debug, Clone, Default)]
pub struct TmuxWindow {
    pub id: String,
    pub session_id: String,
    pub index: u32,
    pub name: String,
    pub active: bool,
    pub pane_count: usize,
}

/// One tmux pane.
#[derive(Debug, Clone, Default)]
pub struct TmuxPane {
    pub id: String,
    /// Session the pane listing reported this pane under (informational).
    pub session_id: String,
    pub window_id: String,
    pub index: u32,
    /// Root PID of the pane's command as reported by tmux.
    pub pid: Option<u32>,
    pub command: String,
    pub path: String,
    pub active: bool,
    pub width: u16,
    pub height: u16,
    pub in_mode: bool,
    pub dead: bool,
    pub title: String,
}

/// Result of a tmux topology discovery round.
#[derive(Debug, Clone, Default)]
pub struct Topology {
    pub ts_ms: u64,
    pub sessions: Vec<TmuxSession>,
    pub windows: Vec<TmuxWindow>,
    pub panes: Vec<TmuxPane>,
}

impl Topology {
    /// Sessions that display a given pane, via its window link.
    pub fn sessions_of_pane(&self, pane_id: &str) -> Vec<String> {
        let Some(pane) = self.panes.iter().find(|p| p.id == pane_id) else {
            return Vec::new();
        };
        let mut out: Vec<String> = self
            .windows
            .iter()
            .filter(|w| w.id == pane.window_id)
            .map(|w| w.session_id.clone())
            .collect();
        out.sort();
        out.dedup();
        out
    }
}

/// Accounting note attached to a session or the combined total.
pub const NOTE_SHARED_WINDOW: &str = "includes panes of a window shared with another session";
/// Accounting note: summed RSS is an estimate (shared pages counted more than once).
pub const NOTE_RSS_ESTIMATE: &str =
    "summed RSS is an estimate; shared pages may be counted multiple times";

/// One attributed process, used for per-pane hierarchies.
#[derive(Debug, Clone, Default)]
pub struct ProcStats {
    pub pid: u32,
    pub ppid: u32,
    pub name: String,
    /// CPU in percent of one logical core (100% == one fully utilized core).
    pub cpu_pct: Option<f32>,
    pub rss_bytes: u64,
    pub threads: u32,
    pub vram_bytes: Option<u64>,
    /// Depth below the pane root process (0 == pane root).
    pub depth: u8,
}

/// Metrics and topology for one pane.
#[derive(Debug, Clone, Default)]
pub struct PaneStats {
    pub id: String,
    /// Key of the host this pane belongs to (`local` or a remote tag).
    pub host_key: String,
    /// Short display label of that host.
    pub host_label: String,
    pub window_id: String,
    /// All sessions that display the pane's window (len > 1 => shared).
    pub session_ids: Vec<String>,
    pub index: u32,
    pub pid: Option<u32>,
    pub command: String,
    pub title: String,
    pub path: String,
    pub active: bool,
    pub dead: bool,
    pub in_mode: bool,
    pub width: u16,
    pub height: u16,
    pub cpu_pct: Option<f32>,
    pub rss_bytes: Option<u64>,
    pub vram_bytes: Option<u64>,
    pub process_count: usize,
    pub thread_count: u32,
    /// True when the pane's window is linked into more than one session.
    pub shared: bool,
    /// Bounded list of attributed processes (sorted by CPU, then RSS).
    pub processes: Vec<ProcStats>,
    pub activity: Activity,
}

/// Aggregated metrics for one tmux session.
#[derive(Debug, Clone, Default)]
pub struct SessionStats {
    pub id: String,
    /// Key of the host this session belongs to (`local` or a remote tag).
    pub host_key: String,
    /// Short display label of that host.
    pub host_label: String,
    pub name: String,
    pub created: i64,
    pub attached: bool,
    pub window_count: usize,
    pub pane_count: usize,
    pub cpu_pct: Option<f32>,
    pub rss_bytes: Option<u64>,
    pub vram_bytes: Option<u64>,
    pub process_count: usize,
    pub thread_count: u32,
    /// Panes of this session whose window is shared with another session.
    pub shared_panes: usize,
    /// Pane id of the active pane in the active window, when known.
    pub active_pane: Option<String>,
    pub activity: Activity,
}

/// Combined tmux workload consumption. PIDs are deduplicated.
#[derive(Debug, Clone, Default)]
pub struct CombinedStats {
    pub cpu_pct: f32,
    pub rss_bytes: u64,
    pub vram_bytes: u64,
    pub process_count: usize,
    pub thread_count: u32,
    pub pane_count: usize,
    pub session_count: usize,
}

/// One coherent monitoring sample.
#[derive(Debug, Clone, Default)]
pub struct Snapshot {
    /// Stable key of the host this snapshot describes (`local`, `multi`, or a
    /// remote destination tag).
    pub host_key: String,
    /// Short display label of the host (hostname, or `N hosts` when merged).
    pub host_label: String,
    /// True when this snapshot came from (or includes) a remote host.
    pub is_remote: bool,
    /// Per-host entries: one for a collector snapshot, one per host when
    /// several snapshots were merged for rendering.
    pub hosts: Vec<HostEntry>,
    pub host: HostInfo,
    pub host_metrics: HostMetrics,
    pub gpu: GpuState,
    pub sample_ts_ms: u64,
    pub topology_ts_ms: u64,
    pub sessions: Vec<SessionStats>,
    pub panes: Vec<PaneStats>,
    pub windows: Vec<TmuxWindow>,
    pub combined: CombinedStats,
    /// Number of processes in the shared process snapshot of this cycle.
    pub process_snapshot_count: usize,
    /// Processes that belong to muxito itself and were excluded.
    pub excluded_processes: usize,
    /// Processes that could not be attributed to any pane.
    pub unattributed_processes: usize,
    /// Non-fatal problems observed while collecting (missing tmux, ...).
    pub warnings: Vec<String>,
}

impl Snapshot {
    pub fn session(&self, id: &str) -> Option<&SessionStats> {
        self.sessions.iter().find(|s| s.id == id)
    }

    pub fn session_mut(&mut self, id: &str) -> Option<&mut SessionStats> {
        self.sessions.iter_mut().find(|s| s.id == id)
    }

    pub fn pane(&self, id: &str) -> Option<&PaneStats> {
        self.panes.iter().find(|p| p.id == id)
    }

    /// Panes of a session ordered by window index, then pane index.
    pub fn panes_of_session(&self, session_id: &str) -> Vec<&PaneStats> {
        let mut order: Vec<(u32, u32, &PaneStats)> = Vec::new();
        for w in self.windows.iter().filter(|w| w.session_id == session_id) {
            for p in self.panes.iter().filter(|p| p.window_id == w.id) {
                if !order.iter().any(|(_, _, q)| q.id == p.id) {
                    order.push((w.index, p.index, p));
                }
            }
        }
        order.sort_by_key(|(w, p, _)| (*w, *p));
        order.into_iter().map(|(_, _, p)| p).collect()
    }

    /// Window links of a session ordered by window index.
    pub fn windows_of_session(&self, session_id: &str) -> Vec<&TmuxWindow> {
        let mut v: Vec<&TmuxWindow> = self
            .windows
            .iter()
            .filter(|w| w.session_id == session_id)
            .collect();
        v.sort_by_key(|w| w.index);
        v
    }

    /// Best guess for the pane a session is currently showing.
    pub fn active_pane_of_session(&self, session_id: &str) -> Option<&PaneStats> {
        if let Some(s) = self.session(session_id) {
            if let Some(id) = &s.active_pane {
                if let Some(p) = self.pane(id) {
                    return Some(p);
                }
            }
        }
        let panes = self.panes_of_session(session_id);
        panes
            .iter()
            .find(|p| p.active)
            .copied()
            .or_else(|| panes.first().copied())
    }

    /// Entry of a host by key, if known.
    pub fn host_entry(&self, key: &str) -> Option<&HostEntry> {
        self.hosts.iter().find(|h| h.key == key)
    }

    /// True when this snapshot covers more than one host.
    pub fn is_multi_host(&self) -> bool {
        self.hosts.len() > 1
    }

    /// Last known error for a host key.
    pub fn host_error(&self, key: &str) -> Option<&str> {
        self.host_entry(key).and_then(|h| h.error.as_deref())
    }
}

/// Merge per-host snapshots into one snapshot for rendering and reporting.
///
/// * One snapshot (or none) is returned unchanged / as `None`.
/// * For several hosts, sessions, panes and windows are concatenated (their
///   identifiers are already unique per host), combined totals and host
///   capacity are summed, GPU devices are concatenated with a host prefix,
///   the newest sample timestamp is kept and `hosts` lists every host with
///   its error state. Per-host warnings are concatenated.
pub fn merge_snapshots(snaps: &[Snapshot]) -> Option<Snapshot> {
    match snaps.len() {
        0 => return None,
        1 => return Some(snaps[0].clone()),
        _ => {}
    }
    let mut out = Snapshot {
        host_key: "multi".to_string(),
        host_label: format!("{} hosts", snaps.len()),
        is_remote: snaps.iter().any(|s| s.is_remote),
        ..Snapshot::default()
    };
    let mut devices: Vec<GpuDevice> = Vec::new();
    let mut any_gpu_ready = false;
    let mut first_unavailable: Option<String> = None;
    let mut gpu_ts = 0u64;
    let mut tmux_versions: Vec<Option<String>> = Vec::new();
    for s in snaps {
        if s.hosts.is_empty() {
            out.hosts.push(HostEntry {
                key: s.host_key.clone(),
                label: s.host_label.clone(),
                destination: None,
                error: None,
                sample_ts_ms: s.sample_ts_ms,
                is_remote: s.is_remote,
            });
        } else {
            out.hosts.extend(s.hosts.iter().cloned());
        }
        out.sessions.extend(s.sessions.iter().cloned());
        out.panes.extend(s.panes.iter().cloned());
        out.windows.extend(s.windows.iter().cloned());
        out.warnings.extend(s.warnings.iter().cloned());

        out.combined.cpu_pct += s.combined.cpu_pct;
        out.combined.rss_bytes = out.combined.rss_bytes.saturating_add(s.combined.rss_bytes);
        out.combined.vram_bytes = out
            .combined
            .vram_bytes
            .saturating_add(s.combined.vram_bytes);
        out.combined.process_count += s.combined.process_count;
        out.combined.thread_count = out
            .combined
            .thread_count
            .saturating_add(s.combined.thread_count);
        out.combined.pane_count += s.combined.pane_count;
        out.combined.session_count += s.combined.session_count;

        out.sample_ts_ms = out.sample_ts_ms.max(s.sample_ts_ms);
        out.topology_ts_ms = out.topology_ts_ms.max(s.topology_ts_ms);
        out.process_snapshot_count += s.process_snapshot_count;
        out.excluded_processes += s.excluded_processes;
        out.unattributed_processes += s.unattributed_processes;

        let h = &s.host_metrics;
        out.host_metrics.ts_ms = out.host_metrics.ts_ms.max(h.ts_ms);
        out.host_metrics.cpu_pct = match (out.host_metrics.cpu_pct, h.cpu_pct) {
            (None, v) => v,
            (Some(a), Some(b)) => Some(a + b),
            (a, None) => a,
        };
        out.host_metrics.load1 += h.load1;
        out.host_metrics.load5 += h.load5;
        out.host_metrics.load15 += h.load15;
        out.host_metrics.mem_total_kb =
            out.host_metrics.mem_total_kb.saturating_add(h.mem_total_kb);
        out.host_metrics.mem_available_kb = out
            .host_metrics
            .mem_available_kb
            .saturating_add(h.mem_available_kb);
        out.host_metrics.mem_used_kb = out.host_metrics.mem_used_kb.saturating_add(h.mem_used_kb);
        out.host_metrics.swap_total_kb = out
            .host_metrics
            .swap_total_kb
            .saturating_add(h.swap_total_kb);
        out.host_metrics.swap_used_kb =
            out.host_metrics.swap_used_kb.saturating_add(h.swap_used_kb);
        out.host.cpu_count += s.host.cpu_count;
        tmux_versions.push(s.host.tmux_version.clone());

        match &s.gpu {
            GpuState::Ready {
                ts_ms, devices: d, ..
            } => {
                any_gpu_ready = true;
                gpu_ts = gpu_ts.max(*ts_ms);
                let label = s
                    .hosts
                    .first()
                    .map(|e| e.label.clone())
                    .unwrap_or_else(|| s.host_label.clone());
                for dev in d {
                    let mut dd = dev.clone();
                    dd.index = devices.len() as u32;
                    dd.name = format!("{label}: {}", dev.name);
                    devices.push(dd);
                }
            }
            GpuState::Unavailable(reason) => {
                if first_unavailable.is_none() {
                    first_unavailable = Some(reason.clone());
                }
            }
            GpuState::Disabled => {}
        }
    }
    out.host.hostname = out.host_label.clone();
    out.host.tmux_socket = "multi".to_string();
    out.host.tmux_version = {
        let first = tmux_versions.first().cloned().flatten();
        if tmux_versions.iter().all(|v| *v == first) {
            first
        } else {
            None
        }
    };
    out.gpu = if any_gpu_ready {
        GpuState::Ready {
            ts_ms: gpu_ts,
            devices,
            processes: Vec::new(),
        }
    } else if let Some(reason) = first_unavailable {
        GpuState::Unavailable(reason)
    } else {
        GpuState::Disabled
    };
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn id_prefixing_round_trips() {
        assert_eq!(prefixed_id("hpc", "$0"), "hpc|$0");
        assert_eq!(prefixed_id("hpc", "hpc|$0"), "hpc|$0");
        assert_eq!(display_id("hpc|$0"), "$0");
        assert_eq!(display_id("user@host:22|%3"), "%3");
        assert_eq!(display_id("$0"), "$0");
        assert_eq!(display_id("plain"), "plain");
    }

    fn host_snapshot(
        key: &str,
        label: &str,
        remote: bool,
        sid: &str,
        cpu: f32,
        rss: u64,
    ) -> Snapshot {
        let mut s = Snapshot {
            host_key: key.to_string(),
            host_label: label.to_string(),
            is_remote: remote,
            sample_ts_ms: 1000,
            ..Snapshot::default()
        };
        s.hosts.push(HostEntry {
            key: key.to_string(),
            label: label.to_string(),
            destination: remote.then(|| format!("{label}:22")),
            error: None,
            sample_ts_ms: 1000,
            is_remote: remote,
        });
        s.host.hostname = label.to_string();
        s.host.cpu_count = 4;
        s.host_metrics.cpu_pct = Some(cpu);
        s.host_metrics.mem_total_kb = 1000;
        s.host_metrics.mem_used_kb = 400;
        s.sessions.push(SessionStats {
            id: sid.to_string(),
            host_key: key.to_string(),
            host_label: label.to_string(),
            name: format!("s-{sid}"),
            cpu_pct: Some(cpu),
            rss_bytes: Some(rss),
            ..SessionStats::default()
        });
        s.combined.cpu_pct = cpu;
        s.combined.rss_bytes = rss;
        s.combined.session_count = 1;
        s.combined.pane_count = 1;
        s
    }

    #[test]
    fn merging_a_single_snapshot_is_the_identity() {
        let one = host_snapshot("local", "laptop", false, "$0", 10.0, 100);
        let merged = merge_snapshots(std::slice::from_ref(&one)).unwrap();
        assert_eq!(merged.hosts.len(), 1);
        assert_eq!(merged.sessions.len(), 1);
        assert_eq!(merged.combined.cpu_pct, 10.0);
        assert!(merge_snapshots(&[]).is_none());
    }

    #[test]
    fn merging_two_hosts_concatenates_and_sums() {
        let laptop = host_snapshot("local", "laptop", false, "$0", 10.0, 100);
        let hpc = host_snapshot("hpc", "hpc-node", true, "hpc|$0", 50.0, 300);
        let merged = merge_snapshots(&[laptop, hpc]).unwrap();
        assert!(merged.is_multi_host());
        assert_eq!(merged.hosts.len(), 2);
        assert_eq!(merged.hosts[1].destination.as_deref(), Some("hpc-node:22"));
        assert_eq!(merged.sessions.len(), 2);
        assert!(merged.session("$0").is_some());
        assert!(merged.session("hpc|$0").is_some());
        assert_eq!(merged.combined.cpu_pct, 60.0);
        assert_eq!(merged.combined.rss_bytes, 400);
        assert_eq!(merged.combined.session_count, 2);
        assert_eq!(merged.host.cpu_count, 8);
        assert_eq!(merged.host_metrics.cpu_pct, Some(60.0));
        assert_eq!(merged.host_metrics.mem_total_kb, 2000);
        assert_eq!(merged.host_metrics.mem_used_kb, 800);
        assert_eq!(merged.sample_ts_ms, 1000);
        assert!(merged.is_remote);
    }

    #[test]
    fn merged_gpu_devices_are_prefixed_with_the_host_label() {
        let mut laptop = host_snapshot("local", "laptop", false, "$0", 1.0, 1);
        laptop.gpu = GpuState::Ready {
            ts_ms: 1,
            devices: vec![GpuDevice {
                index: 0,
                name: "RTX 4090".into(),
                util_pct: Some(10),
                ..GpuDevice::default()
            }],
            processes: Vec::new(),
        };
        let mut hpc = host_snapshot("hpc", "hpc-node", true, "hpc|$0", 1.0, 1);
        hpc.gpu = GpuState::Ready {
            ts_ms: 2,
            devices: vec![GpuDevice {
                index: 0,
                name: "A100".into(),
                util_pct: Some(90),
                ..GpuDevice::default()
            }],
            processes: Vec::new(),
        };
        let merged = merge_snapshots(&[laptop, hpc]).unwrap();
        let devs = match &merged.gpu {
            GpuState::Ready { devices, .. } => devices.clone(),
            other => panic!("expected ready GPU state, got {other:?}"),
        };
        assert_eq!(devs.len(), 2);
        assert_eq!(devs[0].name, "laptop: RTX 4090");
        assert_eq!(devs[1].name, "hpc-node: A100");
        assert_eq!(devs[1].index, 1);
        assert_eq!(devs[1].util_pct, Some(90));

        // Unavailable GPU state is preserved when nothing is ready.
        let mut a = host_snapshot("local", "laptop", false, "$0", 1.0, 1);
        a.gpu = GpuState::Unavailable("no nvml".into());
        let b = host_snapshot("hpc", "hpc-node", true, "hpc|$0", 1.0, 1);
        let merged = merge_snapshots(&[a, b]).unwrap();
        assert!(matches!(merged.gpu, GpuState::Unavailable(_)));
    }

    #[test]
    fn host_errors_remain_visible_after_merging() {
        let mut a = host_snapshot("local", "laptop", false, "$0", 1.0, 1);
        a.hosts[0].error = Some("ssh: connection refused".into());
        a.warnings.push("laptop: ssh: connection refused".into());
        let b = host_snapshot("hpc", "hpc-node", true, "hpc|$0", 1.0, 1);
        let merged = merge_snapshots(&[a, b]).unwrap();
        assert_eq!(merged.host_error("local"), Some("ssh: connection refused"));
        assert_eq!(merged.host_error("hpc"), None);
        assert!(merged
            .warnings
            .iter()
            .any(|w| w.contains("connection refused")));
    }
}
