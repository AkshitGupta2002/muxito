//! Aggregation of attributed process metrics into pane, session and combined
//! resource statistics.
//!
//! Accounting rules:
//! * A process belongs to exactly one pane (see [`crate::engine::attribution`]),
//!   so the combined total is the sum over all attributed processes and never
//!   counts a PID twice.
//! * Memory is summed RSS. RSS is an *estimate*: shared pages can be counted
//!   more than once. PSS is intentionally not read every cycle.
//! * `None` means "unavailable" (pane died, root process missing, metric not
//!   supported) and is never conflated with `0`.
//! * A window linked into several sessions contributes its panes to each of
//!   those sessions (`shared == true`), while the combined total stays unique.

use std::cmp::Ordering;
use std::collections::HashMap;

use crate::collector::procfs::ProcInfo;
use crate::engine::attribution::Attribution;
use crate::model::{CombinedStats, GpuState, PaneStats, ProcStats, SessionStats, Topology};

/// Maximum number of processes kept per pane for display. Totals
/// (`process_count`, `thread_count`, CPU, RAM) are always exact.
pub const MAX_PANE_PROCESSES: usize = 64;

/// Per-process metrics of one sampling cycle.
#[derive(Debug, Clone)]
pub struct ProcMetric {
    pub pid: u32,
    pub ppid: u32,
    pub name: String,
    /// `None` when no CPU baseline exists yet (first cycle / PID reuse).
    pub cpu_pct: Option<f32>,
    pub rss_bytes: u64,
    pub threads: u32,
    pub vram_bytes: Option<u64>,
}

/// Build the per-PID metric table from the shared process snapshot.
pub fn build_metrics(
    procs: &[ProcInfo],
    cpu_pct: &HashMap<u32, f32>,
    gpu: &GpuState,
    page_size: u64,
) -> HashMap<u32, ProcMetric> {
    let vram: HashMap<u32, u64> = match gpu {
        GpuState::Ready { processes, .. } => {
            processes.iter().map(|p| (p.pid, p.mem_bytes)).collect()
        }
        _ => HashMap::new(),
    };
    let gpu_ready = gpu.is_ready();
    procs
        .iter()
        .map(|p| {
            (
                p.pid,
                ProcMetric {
                    pid: p.pid,
                    ppid: p.ppid,
                    name: p.comm.clone(),
                    cpu_pct: cpu_pct.get(&p.pid).copied(),
                    rss_bytes: p.rss_bytes(page_size),
                    threads: p.threads,
                    vram_bytes: if gpu_ready {
                        Some(vram.get(&p.pid).copied().unwrap_or(0))
                    } else {
                        None
                    },
                },
            )
        })
        .collect()
}

/// Result of one aggregation round.
#[derive(Debug, Clone, Default)]
pub struct Aggregate {
    /// Parallel to `Topology::panes`.
    pub panes: Vec<PaneStats>,
    /// Parallel to `Topology::sessions`.
    pub sessions: Vec<SessionStats>,
    pub combined: CombinedStats,
}

fn cpu_order(a: &Option<f32>, b: &Option<f32>) -> Ordering {
    b.unwrap_or(-1.0)
        .partial_cmp(&a.unwrap_or(-1.0))
        .unwrap_or(Ordering::Equal)
}

/// Aggregate pane, session and combined statistics.
///
/// `host_key` / `host_label` identify the host this topology belongs to and
/// are copied onto every pane and session (used for multi-host rendering).
pub fn aggregate(
    topology: &Topology,
    attribution: &Attribution,
    metrics: &HashMap<u32, ProcMetric>,
    gpu: &GpuState,
    host_key: &str,
    host_label: &str,
) -> Aggregate {
    let gpu_ready = gpu.is_ready();
    let mut panes: Vec<PaneStats> = Vec::with_capacity(topology.panes.len());

    for tp in &topology.panes {
        // Sessions come from window links; if a pane's window is not linked
        // anywhere (race while a window moves) fall back to the session id
        // reported by `list-panes`.
        let mut session_ids = topology.sessions_of_pane(&tp.id);
        if session_ids.is_empty() && !tp.session_id.is_empty() {
            session_ids.push(tp.session_id.clone());
        }
        let shared = session_ids.len() > 1;
        let mut p = PaneStats {
            id: tp.id.clone(),
            host_key: host_key.to_string(),
            host_label: host_label.to_string(),
            window_id: tp.window_id.clone(),
            session_ids,
            index: tp.index,
            pid: tp.pid,
            command: tp.command.clone(),
            title: tp.title.clone(),
            path: tp.path.clone(),
            active: tp.active,
            dead: tp.dead,
            in_mode: tp.in_mode,
            width: tp.width,
            height: tp.height,
            shared,
            ..Default::default()
        };
        // Metrics exist only for panes with a root process that is present in
        // this cycle's snapshot (a missing root means "unavailable", not zero).
        if let Some(a) = attribution.pane(&tp.id) {
            if a.root_pid.is_some() && !a.root_missing && !a.pids.is_empty() {
                let mut cpu_sum = 0.0f32;
                let mut cpu_known = 0usize;
                let mut rss_sum = 0u64;
                let mut vram_sum = 0u64;
                let mut threads = 0u32;
                let mut procs: Vec<ProcStats> = Vec::with_capacity(a.pids.len());
                for (pid, depth) in &a.pids {
                    let Some(m) = metrics.get(pid) else {
                        continue;
                    };
                    if let Some(c) = m.cpu_pct {
                        cpu_sum += c;
                        cpu_known += 1;
                    }
                    rss_sum = rss_sum.saturating_add(m.rss_bytes);
                    threads = threads.saturating_add(m.threads);
                    vram_sum = vram_sum.saturating_add(m.vram_bytes.unwrap_or(0));
                    procs.push(ProcStats {
                        pid: m.pid,
                        ppid: m.ppid,
                        name: m.name.clone(),
                        cpu_pct: m.cpu_pct,
                        rss_bytes: m.rss_bytes,
                        threads: m.threads,
                        vram_bytes: m.vram_bytes,
                        depth: *depth,
                    });
                }
                p.cpu_pct = (cpu_known > 0).then_some(cpu_sum);
                p.rss_bytes = Some(rss_sum);
                p.vram_bytes = gpu_ready.then_some(vram_sum);
                p.thread_count = threads;
                p.process_count = a.pids.len();
                procs.sort_by(|x, y| {
                    cpu_order(&x.cpu_pct, &y.cpu_pct).then_with(|| y.rss_bytes.cmp(&x.rss_bytes))
                });
                procs.truncate(MAX_PANE_PROCESSES);
                p.processes = procs;
            }
        }
        panes.push(p);
    }

    let mut sessions: Vec<SessionStats> = Vec::with_capacity(topology.sessions.len());
    for ts in &topology.sessions {
        let windows: Vec<&crate::model::TmuxWindow> = topology
            .windows
            .iter()
            .filter(|w| w.session_id == ts.id)
            .collect();
        let win_ids: std::collections::HashSet<&str> =
            windows.iter().map(|w| w.id.as_str()).collect();
        let spanes: Vec<&PaneStats> = panes
            .iter()
            .filter(|p| win_ids.contains(p.window_id.as_str()))
            .collect();

        let mut cpu_sum = 0.0f32;
        let mut cpu_known = 0usize;
        let mut rss_sum = 0u64;
        let mut rss_known = 0usize;
        let mut vram_sum = 0u64;
        let mut threads = 0usize;
        let mut procs = 0usize;
        for p in &spanes {
            if let Some(c) = p.cpu_pct {
                cpu_sum += c;
                cpu_known += 1;
            }
            if let Some(r) = p.rss_bytes {
                rss_sum = rss_sum.saturating_add(r);
                rss_known += 1;
            }
            vram_sum = vram_sum.saturating_add(p.vram_bytes.unwrap_or(0));
            threads = threads.saturating_add(p.thread_count as usize);
            procs = procs.saturating_add(p.process_count);
        }
        // Active pane: the active pane of the active window, when known.
        let active_pane = windows
            .iter()
            .find(|w| w.active)
            .and_then(|w| {
                let mut in_win: Vec<&&PaneStats> =
                    spanes.iter().filter(|p| p.window_id == w.id).collect();
                in_win.sort_by_key(|p| p.index);
                in_win
                    .iter()
                    .find(|p| p.active)
                    .or_else(|| in_win.first())
                    .map(|p| p.id.clone())
            })
            .or_else(|| spanes.first().map(|p| p.id.clone()));

        sessions.push(SessionStats {
            id: ts.id.clone(),
            host_key: host_key.to_string(),
            host_label: host_label.to_string(),
            name: ts.name.clone(),
            created: ts.created,
            attached: ts.attached,
            window_count: windows.len(),
            pane_count: spanes.len(),
            cpu_pct: (cpu_known > 0).then_some(cpu_sum),
            rss_bytes: (rss_known > 0).then_some(rss_sum),
            vram_bytes: gpu_ready.then_some(vram_sum),
            process_count: procs,
            thread_count: threads.min(u32::MAX as usize) as u32,
            shared_panes: spanes.iter().filter(|p| p.shared).count(),
            active_pane,
            activity: crate::model::Activity::Unavailable,
        });
    }

    // Combined: every attributed process exactly once (attribution guarantees
    // a PID belongs to at most one pane).
    let mut cpu = 0.0f32;
    let mut rss = 0u64;
    let mut vram = 0u64;
    let mut process_count = 0usize;
    let mut thread_count = 0usize;
    for a in &attribution.panes {
        for (pid, _) in &a.pids {
            let Some(m) = metrics.get(pid) else {
                continue;
            };
            process_count += 1;
            cpu += m.cpu_pct.unwrap_or(0.0);
            rss = rss.saturating_add(m.rss_bytes);
            vram = vram.saturating_add(m.vram_bytes.unwrap_or(0));
            thread_count = thread_count.saturating_add(m.threads as usize);
        }
    }
    let combined = CombinedStats {
        cpu_pct: cpu,
        rss_bytes: rss,
        vram_bytes: vram,
        process_count,
        thread_count: thread_count.min(u32::MAX as usize) as u32,
        pane_count: panes.len(),
        session_count: sessions.len(),
    };

    Aggregate {
        panes,
        sessions,
        combined,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::engine::attribution::attribute;
    use crate::model::{Activity, GpuDevice, GpuProcess, TmuxPane, TmuxSession, TmuxWindow};
    use std::collections::HashSet;

    const PAGE: u64 = 4096;
    const GIB: u64 = 1024 * 1024 * 1024;

    fn proc(pid: u32, ppid: u32, comm: &str, pages: u64, threads: u32) -> ProcInfo {
        ProcInfo {
            pid,
            ppid,
            comm: comm.to_string(),
            state: 'S',
            utime: 0,
            stime: 0,
            threads,
            start_time: 1000 + pid as u64,
            rss_pages: pages,
        }
    }

    /// Session $1 "alpha" and $2 "beta" share window @0 (panes %0, %1);
    /// session $3 "gamma" has window @1 with pane %2 whose root PID is gone.
    fn fixture() -> (Topology, Vec<ProcInfo>, HashMap<u32, f32>, GpuState) {
        let topo = Topology {
            ts_ms: 1,
            sessions: vec![
                TmuxSession {
                    id: "$1".into(),
                    name: "alpha".into(),
                    attached: true,
                    ..Default::default()
                },
                TmuxSession {
                    id: "$2".into(),
                    name: "beta".into(),
                    ..Default::default()
                },
                TmuxSession {
                    id: "$3".into(),
                    name: "gamma".into(),
                    ..Default::default()
                },
            ],
            windows: vec![
                TmuxWindow {
                    id: "@0".into(),
                    session_id: "$1".into(),
                    index: 0,
                    active: true,
                    ..Default::default()
                },
                TmuxWindow {
                    id: "@0".into(),
                    session_id: "$2".into(),
                    index: 0,
                    active: true,
                    ..Default::default()
                },
                TmuxWindow {
                    id: "@1".into(),
                    session_id: "$3".into(),
                    index: 0,
                    active: true,
                    ..Default::default()
                },
            ],
            panes: vec![
                TmuxPane {
                    id: "%0".into(),
                    window_id: "@0".into(),
                    index: 0,
                    pid: Some(200),
                    command: "bash".into(),
                    active: true,
                    ..Default::default()
                },
                TmuxPane {
                    id: "%1".into(),
                    window_id: "@0".into(),
                    index: 1,
                    pid: Some(300),
                    command: "python3".into(),
                    ..Default::default()
                },
                TmuxPane {
                    id: "%2".into(),
                    window_id: "@1".into(),
                    index: 0,
                    pid: Some(500),
                    command: "gone".into(),
                    active: true,
                    ..Default::default()
                },
            ],
        };
        let procs = vec![
            proc(100, 1, "tmux", 10, 3),
            proc(200, 100, "bash", 100, 1),
            proc(201, 200, "sleep", 50, 1),
            proc(300, 100, "python3", 200, 4),
            proc(301, 300, "worker", 20, 2),
        ];
        let mut cpu = HashMap::new();
        cpu.insert(200, 20.0);
        cpu.insert(201, 10.0);
        cpu.insert(300, 30.0);
        cpu.insert(301, 5.0);
        let gpu = GpuState::Ready {
            ts_ms: 1,
            devices: vec![GpuDevice {
                index: 0,
                name: "Test GPU".into(),
                mem_total_bytes: Some(8 * GIB),
                ..Default::default()
            }],
            processes: vec![GpuProcess {
                pid: 301,
                mem_bytes: 4 * GIB,
            }],
        };
        (topo, procs, cpu, gpu)
    }

    fn run(gpu: &GpuState) -> Aggregate {
        let (topo, procs, cpu, _) = fixture();
        let roots: Vec<(String, Option<u32>)> =
            topo.panes.iter().map(|p| (p.id.clone(), p.pid)).collect();
        let attr = attribute(&roots, &procs, &HashSet::new());
        let metrics = build_metrics(&procs, &cpu, gpu, PAGE);
        let mut agg = aggregate(&topo, &attr, &metrics, gpu, "local", "test-host");
        for p in &mut agg.panes {
            p.activity = Activity::Quiet;
        }
        agg
    }

    #[test]
    fn sums_descendants_into_panes() {
        let (_, _, _, gpu) = fixture();
        let agg = run(&gpu);
        let p0 = agg.panes.iter().find(|p| p.id == "%0").unwrap();
        assert_eq!(p0.cpu_pct, Some(30.0));
        assert_eq!(p0.rss_bytes, Some(150 * PAGE));
        assert_eq!(p0.vram_bytes, Some(0));
        assert_eq!(p0.process_count, 2);
        assert_eq!(p0.thread_count, 2);
        assert!(p0.shared);
        assert_eq!(p0.session_ids, vec!["$1".to_string(), "$2".to_string()]);
        // Sorted by CPU descending, depth recorded for the tree view.
        assert_eq!(p0.processes[0].pid, 200);
        assert_eq!(p0.processes[0].depth, 0);
        assert_eq!(p0.processes[1].pid, 201);
        assert_eq!(p0.processes[1].depth, 1);
    }

    #[test]
    fn second_pane_carries_gpu_memory() {
        let (_, _, _, gpu) = fixture();
        let agg = run(&gpu);
        let p1 = agg.panes.iter().find(|p| p.id == "%1").unwrap();
        assert_eq!(p1.cpu_pct, Some(35.0));
        assert_eq!(p1.rss_bytes, Some(220 * PAGE));
        assert_eq!(p1.vram_bytes, Some(4 * GIB));
        assert_eq!(p1.process_count, 2);
        assert_eq!(p1.thread_count, 6);
        assert_eq!(p1.processes[0].pid, 300);
        // The GPU memory is attributed to the child process 301.
        assert_eq!(p1.processes[0].vram_bytes, Some(0));
        assert_eq!(p1.processes[1].pid, 301);
        assert_eq!(p1.processes[1].vram_bytes, Some(4 * GIB));
    }

    #[test]
    fn missing_process_is_unavailable_not_zero() {
        let (_, _, _, gpu) = fixture();
        let agg = run(&gpu);
        let p2 = agg.panes.iter().find(|p| p.id == "%2").unwrap();
        assert_eq!(p2.cpu_pct, None);
        assert_eq!(p2.rss_bytes, None);
        assert_eq!(p2.vram_bytes, None);
        assert_eq!(p2.process_count, 0);
        assert!(p2.processes.is_empty());
        assert!(!p2.shared);
        let s3 = agg.sessions.iter().find(|s| s.id == "$3").unwrap();
        assert_eq!(s3.cpu_pct, None);
        assert_eq!(s3.rss_bytes, None);
        assert_eq!(s3.pane_count, 1);
    }

    #[test]
    fn shared_window_contributes_to_both_sessions_but_once_to_combined() {
        let (_, _, _, gpu) = fixture();
        let agg = run(&gpu);
        let s1 = agg.sessions.iter().find(|s| s.id == "$1").unwrap();
        let s2 = agg.sessions.iter().find(|s| s.id == "$2").unwrap();
        assert_eq!(s1.cpu_pct, Some(65.0));
        assert_eq!(s2.cpu_pct, Some(65.0));
        assert_eq!(s1.rss_bytes, Some(370 * PAGE));
        assert_eq!(s1.vram_bytes, Some(4 * GIB));
        assert_eq!(s1.process_count, 4);
        assert_eq!(s1.pane_count, 2);
        assert_eq!(s1.window_count, 1);
        assert_eq!(s1.shared_panes, 2);
        assert_eq!(s1.active_pane.as_deref(), Some("%0"));
        assert_eq!(s2.shared_panes, 2);
        // Combined must deduplicate the shared panes' processes.
        assert_eq!(agg.combined.cpu_pct, 65.0);
        assert_eq!(agg.combined.rss_bytes, 370 * PAGE);
        assert_eq!(agg.combined.vram_bytes, 4 * GIB);
        assert_eq!(agg.combined.process_count, 4);
        assert_eq!(agg.combined.thread_count, 8);
        assert_eq!(agg.combined.pane_count, 3);
        assert_eq!(agg.combined.session_count, 3);
    }

    #[test]
    fn unavailable_gpu_yields_none_instead_of_zero() {
        let gpu = GpuState::Unavailable("no nvml".into());
        let agg = run(&gpu);
        for p in &agg.panes {
            assert_eq!(p.vram_bytes, None);
        }
        for s in &agg.sessions {
            assert_eq!(s.vram_bytes, None);
        }
        assert_eq!(agg.combined.vram_bytes, 0);
    }

    #[test]
    fn new_process_without_baseline_has_unknown_cpu() {
        let (_, procs, mut cpu, gpu) = fixture();
        cpu.remove(&201);
        let metrics = build_metrics(&procs, &cpu, &gpu, PAGE);
        assert_eq!(metrics[&201].cpu_pct, None);
        assert_eq!(metrics[&200].cpu_pct, Some(20.0));
        // A GPU-attributed process without VRAM entry reports 0, not None.
        assert_eq!(metrics[&200].vram_bytes, Some(0));
        assert_eq!(metrics[&301].vram_bytes, Some(4 * GIB));
    }

    #[test]
    fn pane_process_list_is_bounded_but_totals_are_exact() {
        let mut procs = vec![proc(100, 1, "tmux", 1, 1), proc(200, 100, "root", 1, 1)];
        for i in 0..(MAX_PANE_PROCESSES as u32 + 20) {
            procs.push(proc(1000 + i, 200, "child", 1, 1));
        }
        let topo = Topology {
            ts_ms: 1,
            sessions: vec![TmuxSession {
                id: "$1".into(),
                name: "s".into(),
                ..Default::default()
            }],
            windows: vec![TmuxWindow {
                id: "@0".into(),
                session_id: "$1".into(),
                index: 0,
                active: true,
                ..Default::default()
            }],
            panes: vec![TmuxPane {
                id: "%0".into(),
                window_id: "@0".into(),
                index: 0,
                pid: Some(200),
                ..Default::default()
            }],
        };
        let roots = vec![("%0".to_string(), Some(200))];
        let attr = attribute(&roots, &procs, &HashSet::new());
        let empty_cpu = HashMap::new();
        let gpu = GpuState::Disabled;
        let metrics = build_metrics(&procs, &empty_cpu, &gpu, PAGE);
        let agg = aggregate(&topo, &attr, &metrics, &gpu, "local", "test-host");
        let p = &agg.panes[0];
        assert_eq!(p.process_count, MAX_PANE_PROCESSES + 21);
        assert_eq!(p.processes.len(), MAX_PANE_PROCESSES);
    }
}
