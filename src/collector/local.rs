//! Local host collector: tmux topology, `/proc` metrics, attribution and
//! aggregation combined into one standardized [`Snapshot`] per cycle.
//!
//! Design notes:
//! * One shared process snapshot per cycle (never one scan per session).
//! * tmux topology is cached and refreshed on its own, longer interval.
//! * GPU data is sampled on its own interval and cached in between.
//! * CPU percentages are counter differences over the *actual* elapsed time.

use std::path::PathBuf;
use std::time::Instant;

use crate::collector::gpu::GpuSampler;
use crate::collector::platform::{self, CpuTimes, ProcBaselines};
use crate::collector::tmux::{TmuxClient, TmuxError};
use crate::engine::activity::{apply_basic_activity, Thresholds};
use crate::engine::aggregation::{aggregate, build_metrics};
use crate::engine::attribution::{attribute, subtree};
use crate::model::{
    now_ms, CombinedStats, GpuState, HostEntry, HostInfo, HostMetrics, PaneStats, SessionStats,
    Snapshot, TmuxWindow, Topology,
};

/// Configuration of the local collector (mirrors the CLI flags).
#[derive(Debug, Clone)]
pub struct CollectorConfig {
    pub socket: Option<PathBuf>,
    /// CPU/RAM sampling interval.
    pub interval_ms: u64,
    /// tmux topology refresh interval.
    pub topology_interval_ms: u64,
    /// GPU sampling interval.
    pub gpu_interval_ms: u64,
    pub enable_gpu: bool,
    pub thresholds: Thresholds,
}

impl Default for CollectorConfig {
    fn default() -> Self {
        Self {
            socket: None,
            interval_ms: 1000,
            topology_interval_ms: 5000,
            gpu_interval_ms: 2000,
            enable_gpu: true,
            thresholds: Thresholds::default(),
        }
    }
}

/// Collector for the local host.
pub struct LocalCollector {
    cfg: CollectorConfig,
    tmux: TmuxClient,
    host: HostInfo,
    topology: Option<Topology>,
    last_topology: Option<Instant>,
    tmux_error: Option<String>,
    prev_cpu: Option<CpuTimes>,
    prev_procs: ProcBaselines,
    prev_sample: Option<Instant>,
    gpu: GpuSampler,
    gpu_state: GpuState,
    last_gpu: Option<Instant>,
    self_pid: u32,
}

impl LocalCollector {
    pub fn new(cfg: CollectorConfig) -> Self {
        let tmux = TmuxClient::new(cfg.socket.clone());
        let cpu_count = platform::cpu_count().max(
            std::thread::available_parallelism()
                .map(|n| n.get())
                .unwrap_or(1),
        );
        let facts = platform::facts();
        let host = HostInfo {
            hostname: facts.hostname_or_localhost(),
            kernel: facts.kernel,
            os: facts.os,
            cpu_count,
            tmux_version: tmux.version(),
            tmux_socket: tmux.label(),
        };
        let gpu = GpuSampler::new(cfg.enable_gpu);
        Self {
            cfg,
            tmux,
            host,
            topology: None,
            last_topology: None,
            tmux_error: None,
            prev_cpu: None,
            prev_procs: ProcBaselines::new(),
            prev_sample: None,
            gpu,
            gpu_state: GpuState::Disabled,
            last_gpu: None,
            self_pid: std::process::id(),
        }
    }

    fn due(last: Option<Instant>, now: Instant, interval_ms: u64) -> bool {
        match last {
            None => true,
            Some(t) => now.duration_since(t).as_millis() as u64 >= interval_ms,
        }
    }

    /// Snapshot reported on platforms without a local collector backend
    /// (Windows in 0.3.0): no metrics are fabricated, the reason is stated in
    /// `warnings`, and no tmux or GPU subprocess is started.
    fn unsupported_snapshot(host: &HostInfo, ts: u64) -> Snapshot {
        Snapshot {
            host_key: "local".to_string(),
            host_label: host.hostname.clone(),
            is_remote: false,
            hosts: vec![HostEntry {
                key: "local".to_string(),
                label: host.hostname.clone(),
                destination: None,
                error: None,
                sample_ts_ms: ts,
                is_remote: false,
            }],
            host: host.clone(),
            gpu: GpuState::Disabled,
            sample_ts_ms: ts,
            warnings: vec![
                "local monitoring is not supported on this platform; monitor a Linux host over SSH instead"
                    .to_string(),
            ],
            ..Default::default()
        }
    }

    /// Take one coherent monitoring sample.
    pub fn sample(&mut self) -> Snapshot {
        let now = Instant::now();
        let ts = now_ms();
        if !platform::LOCAL_SUPPORTED {
            return Self::unsupported_snapshot(&self.host, ts);
        }

        // 1. tmux topology (cached; refreshed on its own interval).
        if Self::due(self.last_topology, now, self.cfg.topology_interval_ms) {
            self.last_topology = Some(now);
            match self.tmux.discover() {
                Ok(t) => {
                    self.topology = Some(t);
                    self.tmux_error = None;
                }
                Err(e) => {
                    // A missing tmux binary means "nothing to show"; keep the
                    // previous topology for transient errors only.
                    if matches!(e, TmuxError::NotFound) {
                        self.topology = None;
                    }
                    self.tmux_error = Some(e.to_string());
                }
            }
        }

        // 2. GPU (own interval, cached in between).
        if Self::due(self.last_gpu, now, self.cfg.gpu_interval_ms) {
            self.last_gpu = Some(now);
            self.gpu_state = self.gpu.sample();
        }

        // 3. One normalized sample of the host from the platform backend:
        //    host CPU / memory / load and the shared process snapshot.
        let hs = platform::sample();
        let cpu_times = hs.cpu;
        let elapsed_secs = self
            .prev_sample
            .map(|p| now.duration_since(p).as_secs_f64())
            .unwrap_or(0.0);
        let (host_cpu_pct, per_core) = match (&self.prev_cpu, &cpu_times) {
            (Some(prev), Some(cur)) => (
                platform::host_cpu_pct(prev, cur),
                platform::per_core_usage_pct(prev, cur),
            ),
            _ => (None, Vec::new()),
        };
        let mem = hs.mem;
        let (load1, load5, load15) = hs.load;
        let host_metrics = HostMetrics {
            ts_ms: ts,
            cpu_pct: host_cpu_pct,
            cpu_per_core: per_core,
            load1,
            load5,
            load15,
            mem_total_kb: mem.total_kb,
            mem_available_kb: mem.available_kb,
            mem_used_kb: mem.used_kb(),
            swap_total_kb: mem.swap_total_kb,
            swap_used_kb: mem.swap_used_kb(),
        };

        // 4. The process snapshot is shared by every session and pane.
        let procs = hs.processes;
        let cpu_map =
            platform::compute_cpu_pct(&procs, &self.prev_procs, elapsed_secs, hs.ticks_per_sec);
        self.prev_procs = platform::make_baselines(&procs);
        let metrics = build_metrics(&procs, &cpu_map, &self.gpu_state);

        // 5. Attribution and aggregation.
        let mut warnings: Vec<String> = Vec::new();
        if let Some(err) = &self.tmux_error {
            warnings.push(format!("tmux: {err}"));
        }
        let mut sessions: Vec<SessionStats> = Vec::new();
        let mut panes: Vec<PaneStats> = Vec::new();
        let mut windows: Vec<TmuxWindow> = Vec::new();
        let mut combined = CombinedStats::default();
        let mut unattributed = 0usize;
        let mut excluded_count = 0usize;
        let host_label = self.host.hostname.clone();
        if let Some(topo) = &self.topology {
            let roots: Vec<(String, Option<u32>)> =
                topo.panes.iter().map(|p| (p.id.clone(), p.pid)).collect();
            // Exclude muxito itself and any subprocess it spawned.
            let excluded = subtree(&procs, self.self_pid);
            let attribution = attribute(&roots, &procs, &excluded);
            let agg = aggregate(
                topo,
                &attribution,
                &metrics,
                &self.gpu_state,
                "local",
                &host_label,
            );
            sessions = agg.sessions;
            panes = agg.panes;
            combined = agg.combined;
            windows = topo.windows.clone();
            unattributed = attribution.unattributed_processes;
            excluded_count = attribution.excluded_processes;
            apply_basic_activity(&mut panes, &mut sessions, &self.cfg.thresholds);
        }

        self.prev_cpu = cpu_times;
        self.prev_sample = Some(now);

        let host_label = self.host.hostname.clone();
        let hosts = vec![HostEntry {
            key: "local".to_string(),
            label: host_label.clone(),
            destination: None,
            error: None,
            sample_ts_ms: ts,
            is_remote: false,
        }];
        Snapshot {
            host_key: "local".to_string(),
            host_label,
            is_remote: false,
            hosts,
            host: self.host.clone(),
            host_metrics,
            gpu: self.gpu_state.clone(),
            sample_ts_ms: ts,
            topology_ts_ms: self.topology.as_ref().map(|t| t.ts_ms).unwrap_or(0),
            sessions,
            panes,
            windows,
            combined,
            process_snapshot_count: procs.len(),
            excluded_processes: excluded_count,
            unattributed_processes: unattributed,
            warnings,
        }
    }
}

impl crate::collector::Collector for LocalCollector {
    fn sample(&mut self) -> Snapshot {
        LocalCollector::sample(self)
    }
}

#[cfg(all(test, any(target_os = "linux", target_os = "macos")))]
mod tests {
    use super::*;
    use crate::collector::Collector;

    /// A socket path that (almost certainly) has no tmux server behind it, so
    /// the tests never touch a user's tmux sessions.
    fn isolated_socket() -> PathBuf {
        std::env::temp_dir().join(format!(
            "muxito-test-nonexistent-{}.sock",
            std::process::id()
        ))
    }

    fn quiet_config() -> CollectorConfig {
        CollectorConfig {
            socket: Some(isolated_socket()),
            enable_gpu: false,
            ..CollectorConfig::default()
        }
    }

    #[test]
    fn sample_on_an_empty_isolated_socket_yields_no_sessions() {
        let mut c = LocalCollector::new(quiet_config());
        let snap1 = c.sample();
        let snap2 = c.sample();
        assert!(snap1.sessions.is_empty());
        assert!(snap2.sessions.is_empty());
        assert!(snap2.host_metrics.mem_total_kb > 0);
        assert!(snap2.process_snapshot_count > 0);
        assert!(!snap2.host.hostname.is_empty());
        assert!(matches!(snap2.gpu, GpuState::Disabled));
        assert_eq!(snap2.combined.pane_count, 0);
        assert_eq!(snap2.combined.process_count, 0);
    }

    #[test]
    fn second_sample_computes_host_cpu_percentage() {
        let mut c = LocalCollector::new(quiet_config());
        let _ = c.sample();
        std::thread::sleep(std::time::Duration::from_millis(120));
        let snap = c.sample();
        if let Some(pct) = snap.host_metrics.cpu_pct {
            assert!((0.0..=100.0 * 64.0).contains(&pct), "implausible cpu {pct}");
        }
        assert!(snap.host_metrics.cpu_per_core.len() <= 512);
        assert!(snap.host_metrics.mem_used_kb <= snap.host_metrics.mem_total_kb);
    }

    #[test]
    fn collector_is_usable_through_the_trait() {
        let mut c = LocalCollector::new(quiet_config());
        let boxed: &mut dyn Collector = &mut c;
        let s = boxed.sample();
        assert!(s.host_metrics.mem_total_kb > 0);
    }

    #[test]
    fn default_config_matches_documented_intervals() {
        let c = CollectorConfig::default();
        assert_eq!(c.interval_ms, 1000);
        assert_eq!(c.topology_interval_ms, 5000);
        assert_eq!(c.gpu_interval_ms, 2000);
        assert!(c.enable_gpu);
    }
}

/// Platforms without a local collector backend (Windows in 0.3.0).
#[cfg(all(test, not(any(target_os = "linux", target_os = "macos"))))]
mod unsupported_tests {
    use super::*;
    use crate::collector::Collector;

    #[test]
    fn local_collector_reports_unsupported_without_fabricating_metrics() {
        let mut collector = LocalCollector::new(CollectorConfig::default());
        let snap = collector.sample();
        assert!(snap.sessions.is_empty());
        assert!(snap.panes.is_empty());
        assert!(snap.windows.is_empty());
        assert_eq!(snap.process_snapshot_count, 0);
        assert_eq!(snap.excluded_processes, 0);
        assert_eq!(snap.unattributed_processes, 0);
        assert!(snap.host_metrics.cpu_pct.is_none());
        assert!(snap.host_metrics.cpu_per_core.is_empty());
        assert_eq!(snap.host_metrics.mem_total_kb, 0);
        assert!(matches!(snap.gpu, GpuState::Disabled));
        assert!(
            snap.warnings
                .iter()
                .any(|w| w.contains("local monitoring is not supported")),
            "warnings: {:?}",
            snap.warnings
        );
        // The trait entry point behaves the same.
        let through_trait = Collector::sample(&mut collector);
        assert!(through_trait
            .warnings
            .iter()
            .any(|w| w.contains("local monitoring is not supported")));
    }
}
