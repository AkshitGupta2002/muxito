//! Platform abstraction for local host sampling.
//!
//! Every supported platform backend (`linux`, `macos`) produces the same
//! normalized records — [`ProcInfo`], [`CpuTimes`], [`MemInfo`] — so the
//! attribution and aggregation engine, the local collector and the remote
//! payload parser (which speaks the Linux `/proc` dialect) stay
//! platform-independent.
//!
//! Units are explicit:
//!
//! * `ProcInfo::cpu_ticks` is cumulative CPU time (user + system) counted in
//!   units of `ticks_per_sec` (Linux: `sysconf(_SC_CLK_TCK)`, usually 100;
//!   macOS: nanoseconds, so `1_000_000_000`). Only differences between two
//!   samples are ever used.
//! * `ProcInfo::rss_bytes` is resident memory in **bytes**. On Linux it is
//!   `rss` pages × page size (an estimate: shared pages are counted once per
//!   process); on macOS it is the resident size the kernel reports for the
//!   task. Both are estimates of the same kind and are summed the same way.
//! * `CpuTimes` are raw host counters; only deltas matter.
//!
//! On platforms without a local backend (Windows in 0.3.0) [`LOCAL_SUPPORTED`]
//! is `false` and [`sample`] returns an empty [`HostSample`]: nothing is
//! fabricated and callers are expected to refuse local targets.

use std::collections::HashMap;

/// Whether this build can monitor the local machine: Linux (via `/proc`) and
/// macOS (via libproc/sysctl). Windows 0.3.0 is remote-only.
#[cfg(any(target_os = "linux", target_os = "macos"))]
pub const LOCAL_SUPPORTED: bool = true;
#[cfg(not(any(target_os = "linux", target_os = "macos")))]
pub const LOCAL_SUPPORTED: bool = false;

/// Normalized metadata of one process.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProcInfo {
    pub pid: u32,
    pub ppid: u32,
    /// Process name. Linux: the `/proc/<pid>/stat` `comm` field, which may
    /// contain spaces and parentheses. macOS: `pbi_name` (up to 32 bytes,
    /// truncated by the kernel).
    pub name: String,
    /// Single-character state: `R` running, `S` sleeping, `D`/`I` waiting,
    /// `T` stopped, `Z` zombie, `?` unknown.
    pub state: char,
    /// Discriminator for PID reuse: any change between samples means the PID
    /// now belongs to a different process. Linux: `starttime` (clock ticks
    /// since boot). macOS: `pbi_start_tvsec * 1_000_000 + pbi_start_tvusec`.
    pub start_key: u64,
    /// Cumulative CPU time (user + system) in units of [`HostSample::ticks_per_sec`].
    pub cpu_ticks: u64,
    /// Resident memory in bytes (estimate, see the module documentation).
    pub rss_bytes: u64,
    pub threads: u32,
}

/// Host CPU counters. Only deltas between two samples are meaningful.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CpuTimes {
    /// Total counter of all logical CPUs.
    pub total: u64,
    /// Idle part of `total`.
    pub idle: u64,
    /// `(total, idle)` per logical CPU.
    pub per_core: Vec<(u64, u64)>,
}

/// Host memory, in kibibytes (the unit `/proc/meminfo` uses, kept for the
/// JSON/UI formatting conventions).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct MemInfo {
    pub total_kb: u64,
    pub available_kb: u64,
    pub swap_total_kb: u64,
    pub swap_free_kb: u64,
}

impl MemInfo {
    pub fn used_kb(&self) -> u64 {
        self.total_kb.saturating_sub(self.available_kb)
    }

    pub fn swap_used_kb(&self) -> u64 {
        self.swap_total_kb.saturating_sub(self.swap_free_kb)
    }
}

/// Static host facts shown in the header and reports.
#[derive(Debug, Clone, Default)]
pub struct HostFacts {
    pub hostname: String,
    pub kernel: String,
    pub os: String,
}

impl HostFacts {
    /// Never-empty variant for the UI: unknown facts fall back to "localhost".
    pub fn hostname_or_localhost(&self) -> String {
        if self.hostname.is_empty() {
            "localhost".to_string()
        } else {
            self.hostname.clone()
        }
    }
}

/// One normalized sample of the local host.
#[derive(Debug, Clone, Default)]
pub struct HostSample {
    pub processes: Vec<ProcInfo>,
    pub cpu: Option<CpuTimes>,
    pub mem: MemInfo,
    pub load: (f32, f32, f32),
    /// Unit of [`ProcInfo::cpu_ticks`]: ticks per second.
    pub ticks_per_sec: u64,
}

/// CPU baseline of one process, used to compute counter differences.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ProcBaseline {
    /// Platform discriminator (see [`ProcInfo::start_key`]); guards against
    /// PID reuse.
    pub start_key: u64,
    /// Cumulative CPU count at the time of the baseline sample.
    pub ticks: u64,
}

pub type ProcBaselines = HashMap<u32, ProcBaseline>;

/// Build the baseline map for the next sampling cycle.
pub fn make_baselines(procs: &[ProcInfo]) -> ProcBaselines {
    procs
        .iter()
        .map(|p| {
            (
                p.pid,
                ProcBaseline {
                    start_key: p.start_key,
                    ticks: p.cpu_ticks,
                },
            )
        })
        .collect()
}

/// CPU utilization of every process between two samples.
///
/// * `100.0` means one fully utilized logical CPU core.
/// * Uses the *actual* elapsed wall time between the two samples.
/// * A PID whose `start_key` changed is a different process (PID reuse) and is
///   not reported here, so it restarts from a fresh baseline.
/// * Processes without a baseline (newly started or replaced) are absent from
///   the result: their CPU usage is *unknown* for this cycle, not zero.
pub fn compute_cpu_pct(
    cur: &[ProcInfo],
    prev: &ProcBaselines,
    elapsed_secs: f64,
    ticks_per_sec: u64,
) -> HashMap<u32, f32> {
    let mut out = HashMap::with_capacity(cur.len());
    if elapsed_secs <= 0.0 || ticks_per_sec == 0 {
        return out;
    }
    for p in cur {
        let Some(base) = prev.get(&p.pid) else {
            continue;
        };
        if base.start_key != p.start_key {
            continue;
        }
        let delta = p.cpu_ticks.saturating_sub(base.ticks);
        let pct = delta as f64 / ticks_per_sec as f64 / elapsed_secs * 100.0;
        out.insert(p.pid, pct.max(0.0) as f32);
    }
    out
}

/// Aggregate CPU utilization between two counter samples as the busy
/// percentage of the whole machine (0–100, i.e. averaged over all logical
/// CPUs). Use [`host_cpu_pct`] for the "percent of one core, summed over all
/// cores" convention the UI and reports expect.
pub fn cpu_usage_pct(prev: &CpuTimes, cur: &CpuTimes) -> Option<f32> {
    let d_total = cur.total.saturating_sub(prev.total);
    if d_total == 0 {
        return None;
    }
    let d_idle = cur.idle.saturating_sub(prev.idle).min(d_total);
    let busy = d_total - d_idle;
    Some((busy as f64 / d_total as f64 * 100.0) as f32)
}

/// Host CPU utilization as percent of one logical core summed over all cores
/// (so a fully busy 8-core machine reports 800 %), matching the per-process
/// and per-session convention.
pub fn host_cpu_pct(prev: &CpuTimes, cur: &CpuTimes) -> Option<f32> {
    let avg = cpu_usage_pct(prev, cur)?;
    let cores = cur.per_core.len().max(1) as f32;
    Some(avg * cores)
}

/// Per-core utilization percentages between two counter samples.
pub fn per_core_usage_pct(prev: &CpuTimes, cur: &CpuTimes) -> Vec<f32> {
    let mut out = Vec::with_capacity(cur.per_core.len());
    for (i, (total, idle)) in cur.per_core.iter().enumerate() {
        let Some(&(pt, pi)) = prev.per_core.get(i) else {
            continue;
        };
        let d_total = total.saturating_sub(pt);
        if d_total == 0 {
            // Idle core with no counter progress: report 0%, keep alignment.
            out.push(0.0);
            continue;
        }
        let d_idle = idle.saturating_sub(pi).min(d_total);
        out.push(((d_total - d_idle) as f64 / d_total as f64 * 100.0) as f32);
    }
    out
}

/// Take one normalized sample of the local host.
#[cfg(target_os = "linux")]
pub fn sample() -> HostSample {
    crate::collector::linux::sample()
}

#[cfg(target_os = "macos")]
pub fn sample() -> HostSample {
    crate::collector::macos::sample()
}

#[cfg(not(any(target_os = "linux", target_os = "macos")))]
pub fn sample() -> HostSample {
    HostSample::default()
}

/// Static facts about the local host.
#[cfg(target_os = "linux")]
pub fn facts() -> HostFacts {
    crate::collector::linux::facts()
}

#[cfg(target_os = "macos")]
pub fn facts() -> HostFacts {
    crate::collector::macos::facts()
}

#[cfg(not(any(target_os = "linux", target_os = "macos")))]
pub fn facts() -> HostFacts {
    HostFacts::default()
}

/// Number of logical CPUs (cheap probe, no process scan).
#[cfg(target_os = "linux")]
pub fn cpu_count() -> usize {
    crate::collector::linux::cpu_count()
}

#[cfg(target_os = "macos")]
pub fn cpu_count() -> usize {
    crate::collector::macos::cpu_count()
}

#[cfg(not(any(target_os = "linux", target_os = "macos")))]
pub fn cpu_count() -> usize {
    std::thread::available_parallelism()
        .map(|n| n.get())
        .unwrap_or(1)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn proc(pid: u32, start_key: u64, cpu_ticks: u64) -> ProcInfo {
        ProcInfo {
            pid,
            ppid: 1,
            name: "test".into(),
            state: 'R',
            start_key,
            cpu_ticks,
            rss_bytes: 1024,
            threads: 1,
        }
    }

    #[test]
    fn cpu_pct_is_the_counter_difference_over_elapsed_time() {
        let prev = make_baselines(&[proc(10, 7, 1_000)]);
        let cur = vec![proc(10, 7, 1_500)];
        // 500 ticks of 1000/s = 0.5 s CPU in 0.25 s wall -> 200 % of one core.
        let map = compute_cpu_pct(&cur, &prev, 0.25, 1_000);
        assert_eq!(map.get(&10).copied(), Some(200.0));
    }

    #[test]
    fn nanosecond_counters_work_the_same_way() {
        let prev = make_baselines(&[proc(10, 1, 0)]);
        let cur = vec![proc(10, 1, 250_000_000)];
        let map = compute_cpu_pct(&cur, &prev, 0.5, 1_000_000_000);
        assert_eq!(map.get(&10).copied(), Some(50.0));
    }

    #[test]
    fn pid_reuse_resets_instead_of_reporting_garbage() {
        let prev = make_baselines(&[proc(10, 7, 9_000)]);
        let cur = vec![proc(10, 8, 5)];
        assert!(compute_cpu_pct(&cur, &prev, 1.0, 100).is_empty());
    }

    #[test]
    fn new_process_has_unknown_cpu() {
        let prev = make_baselines(&[proc(10, 7, 1_000)]);
        let cur = vec![proc(10, 7, 1_100), proc(11, 1, 50)];
        let map = compute_cpu_pct(&cur, &prev, 1.0, 100);
        assert!(map.contains_key(&10));
        assert!(!map.contains_key(&11));
    }

    #[test]
    fn host_cpu_is_summed_over_logical_cores() {
        let prev = CpuTimes {
            total: 1_000,
            idle: 500,
            per_core: vec![(500, 250), (500, 250)],
        };
        let cur = CpuTimes {
            total: 2_000,
            idle: 1_000,
            per_core: vec![(1_000, 500), (1_000, 500)],
        };
        // Half of the capacity was busy: 50 % of the machine on 2 cores.
        assert_eq!(cpu_usage_pct(&prev, &cur), Some(50.0));
        assert_eq!(host_cpu_pct(&prev, &cur), Some(100.0));
        assert_eq!(per_core_usage_pct(&prev, &cur), vec![50.0, 50.0]);
    }

    #[test]
    fn zero_delta_reports_unknown_not_zero() {
        let t = CpuTimes {
            total: 100,
            idle: 50,
            per_core: vec![(100, 50)],
        };
        assert_eq!(cpu_usage_pct(&t, &t), None);
        assert_eq!(host_cpu_pct(&t, &t), None);
    }

    #[test]
    fn local_support_flag_matches_the_target() {
        assert_eq!(
            LOCAL_SUPPORTED,
            cfg!(any(target_os = "linux", target_os = "macos"))
        );
    }

    /// Capability regression test for Linux: local monitoring is supported and
    /// the dispatch reaches the `/proc` backend (not the empty fallback).
    #[cfg(target_os = "linux")]
    #[test]
    fn local_monitoring_is_supported_on_linux() {
        const { assert!(LOCAL_SUPPORTED) };
        let hs = sample();
        assert!(!hs.processes.is_empty(), "/proc returned no processes");
        assert!(hs.mem.total_kb > 0, "/proc/meminfo was not read");
        assert!(hs.ticks_per_sec > 0, "clock ticks were not read");
        assert!(hs.cpu.is_some(), "/proc/stat was not read");
    }

    /// Capability regression test for macOS: local monitoring is supported and
    /// the dispatch reaches the libproc/Mach backend. `HostSample::default()`
    /// (the unsupported fallback) has no processes, no memory and
    /// `ticks_per_sec == 0`, so this fails if the macOS dispatch is missing.
    #[cfg(target_os = "macos")]
    #[test]
    fn local_monitoring_is_supported_on_macos() {
        const { assert!(LOCAL_SUPPORTED) };
        let hs = sample();
        assert!(!hs.processes.is_empty(), "libproc returned no processes");
        assert!(hs.mem.total_kb > 0, "hw.memsize was not read");
        assert_eq!(hs.ticks_per_sec, 1_000_000_000, "macOS CPU time is ns");
        let cpu = hs
            .cpu
            .as_ref()
            .expect("Mach host CPU statistics were not read");
        assert!(cpu.total > 0, "host CPU counters were empty");
        assert!(cpu.idle <= cpu.total, "idle exceeds total");
        assert_eq!(cpu.per_core.len(), cpu_count(), "per-core counters missing");
        assert!(cpu_count() >= 1, "CPU count probe failed");
        assert!(!facts().hostname_or_localhost().is_empty());
    }

    /// Capability regression test for Windows: local monitoring is unsupported
    /// and the dispatch returns the empty fallback.
    #[cfg(windows)]
    #[test]
    fn local_monitoring_is_unsupported_on_windows() {
        const { assert!(!LOCAL_SUPPORTED) };
        let hs = sample();
        assert!(hs.processes.is_empty());
        assert_eq!(hs.mem.total_kb, 0);
        assert_eq!(hs.ticks_per_sec, 0);
    }
}
