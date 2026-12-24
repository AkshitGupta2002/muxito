//! Synthetic scalability benchmark for the attribution/aggregation engine.
//!
//! Run with:
//!
//! ```text
//! cargo run --release --example bench_synthetic
//! ```
//!
//! It measures the in-process CPU cost of one monitoring cycle (metrics table
//! construction + attribution + aggregation + activity classification) for
//! synthetic fixtures with 5, 20, 50, 100 and 200 sessions. No tmux server,
//! no real processes and no files are touched: these numbers characterise the
//! engine only, not the cost of tmux or `/proc` I/O.

use std::collections::{HashMap, HashSet};
use std::hint::black_box;
use std::time::Instant;

use muxito::collector::procfs::ProcInfo;
use muxito::engine::activity::{apply_basic_activity, Thresholds};
use muxito::engine::aggregation::{aggregate, build_metrics};
use muxito::engine::attribution::attribute;
use muxito::model::{GpuState, TmuxPane, TmuxSession, TmuxWindow, Topology};

const PAGE_SIZE: u64 = 4096;

struct Fixture {
    topology: Topology,
    procs: Vec<ProcInfo>,
    cpu: HashMap<u32, f32>,
    gpu: GpuState,
}

fn proc_info(pid: u32, ppid: u32, comm: &str) -> ProcInfo {
    ProcInfo {
        pid,
        ppid,
        comm: comm.to_string(),
        state: 'S',
        utime: 0,
        stime: 0,
        threads: 1 + (pid % 4),
        start_time: 1_000 + pid as u64,
        rss_pages: 100 + (pid as u64 % 500),
    }
}

/// Build `sessions` sessions, each with one window and `panes_per_session`
/// panes; every pane root gets `procs_per_pane` descendant processes.
fn fixture(sessions: usize, panes_per_session: usize, procs_per_pane: usize) -> Fixture {
    let mut topology = Topology {
        ts_ms: 1,
        ..Topology::default()
    };
    let mut procs = vec![proc_info(1, 0, "systemd")];
    let mut cpu = HashMap::new();
    let mut next_pid: u32 = 100;
    for s in 0..sessions {
        let sid = format!("${s}");
        topology.sessions.push(TmuxSession {
            id: sid.clone(),
            name: format!("session-{s:03}"),
            created: 1_700_000_000,
            attached: s == 0,
        });
        let wid = format!("@{s}");
        topology.windows.push(TmuxWindow {
            id: wid.clone(),
            session_id: sid.clone(),
            index: 0,
            name: "main".into(),
            active: true,
            pane_count: panes_per_session,
        });
        for p in 0..panes_per_session {
            let pane_id = format!("%{}", s * panes_per_session + p);
            let root = next_pid;
            next_pid += 1;
            procs.push(proc_info(root, 1, "bash"));
            cpu.insert(root, ((s % 7) as f32) * 3.0);
            for c in 0..procs_per_pane {
                let pid = next_pid;
                next_pid += 1;
                let comm = if c % 3 == 0 {
                    "python3 (worker)"
                } else {
                    "sleep"
                };
                procs.push(proc_info(pid, root, comm));
                cpu.insert(pid, ((s + c) % 11) as f32);
            }
            topology.panes.push(TmuxPane {
                id: pane_id,
                session_id: sid.clone(),
                window_id: wid.clone(),
                index: p as u32,
                pid: Some(root),
                command: "bash".into(),
                path: "/tmp".into(),
                active: p == 0,
                width: 100,
                height: 30,
                ..TmuxPane::default()
            });
        }
    }
    Fixture {
        topology,
        procs,
        cpu,
        gpu: GpuState::Disabled,
    }
}

/// One full engine cycle; returns a checksum so the optimiser cannot discard
/// the work.
fn cycle(fx: &Fixture) -> usize {
    let metrics = build_metrics(&fx.procs, &fx.cpu, &fx.gpu, PAGE_SIZE);
    let roots: Vec<(String, Option<u32>)> = fx
        .topology
        .panes
        .iter()
        .map(|p| (p.id.clone(), p.pid))
        .collect();
    // Pretend muxito is pid 1 and exclude it (as the collector does).
    let excluded: HashSet<u32> = HashSet::from([1u32]);
    let attribution = attribute(&roots, &fx.procs, &excluded);
    let mut agg = aggregate(
        &fx.topology,
        &attribution,
        &metrics,
        &fx.gpu,
        "local",
        "bench",
    );
    apply_basic_activity(&mut agg.panes, &mut agg.sessions, &Thresholds::default());
    agg.panes.len() + agg.sessions.len() + agg.combined.process_count
}

/// Returns `(mean, p95, max)` in milliseconds.
fn measure(fx: &Fixture, iterations: usize) -> (f64, f64, f64) {
    black_box(cycle(fx)); // warm-up
    let mut samples = Vec::with_capacity(iterations);
    for _ in 0..iterations {
        let t = Instant::now();
        black_box(cycle(fx));
        samples.push(t.elapsed().as_secs_f64() * 1000.0);
    }
    samples.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
    let mean = samples.iter().sum::<f64>() / samples.len() as f64;
    let p95 = samples[((samples.len() as f64 * 0.95) as usize).min(samples.len() - 1)];
    (mean, p95, *samples.last().unwrap_or(&0.0))
}

fn main() {
    println!("muxito synthetic engine benchmark");
    println!(
        "(in-process CPU only: build_metrics + attribution + aggregation + activity; \
         no tmux, no /proc, no real processes)\n"
    );
    println!(
        "{:>8} {:>6} {:>7} {:>10} {:>10} {:>10} {:>16}",
        "sessions", "panes", "procs", "mean ms", "p95 ms", "max ms", "at 1 Hz (%core)"
    );
    for &sessions in &[5usize, 20, 50, 100, 200] {
        let fx = fixture(sessions, 3, 20);
        let (mean, p95, max) = measure(&fx, 20);
        println!(
            "{sessions:>8} {:>6} {:>7} {mean:>10.3} {p95:>10.3} {max:>10.3} {:>15.2}%",
            fx.topology.panes.len(),
            fx.procs.len(),
            mean / 10.0,
        );
    }
    println!(
        "\nNote: 200 sessions x 3 panes x (1 root + 20 children) = 12,601 processes; \
         the collector additionally scans /proc once per cycle."
    );
}
