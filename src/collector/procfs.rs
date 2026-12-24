//! Native Linux `/proc` readers. No external crates and no subprocesses.
//!
//! Parsing is separated from I/O so the parsers can be unit-tested with
//! fixtures (see the tests at the bottom of this file).

use std::collections::HashMap;
use std::fs;
use std::io;

extern "C" {
    fn sysconf(name: i32) -> i64;
}

const SC_CLK_TCK: i32 = 2;
const SC_PAGESIZE: i32 = 30;

/// `sysconf(_SC_CLK_TCK)`: USER_HZ used in `/proc/<pid>/stat`. Falls back to
/// 100, the Linux default, if the call fails.
pub fn clock_ticks() -> u64 {
    // SAFETY: sysconf is a pure libc query with no pointer arguments.
    let v = unsafe { sysconf(SC_CLK_TCK) };
    if v > 0 {
        v as u64
    } else {
        100
    }
}

/// `sysconf(_SC_PAGESIZE)`: page size for RSS accounting.
pub fn page_size() -> u64 {
    // SAFETY: see `clock_ticks`.
    let v = unsafe { sysconf(SC_PAGESIZE) };
    if v > 0 {
        v as u64
    } else {
        4096
    }
}

/// Metadata of one process from `/proc/<pid>/stat`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProcInfo {
    pub pid: u32,
    pub ppid: u32,
    /// `comm` field, which may contain spaces and parentheses.
    pub comm: String,
    pub state: char,
    pub utime: u64,
    pub stime: u64,
    pub threads: u32,
    /// Start time in clock ticks after boot (PID reuse discriminator).
    pub start_time: u64,
    /// Resident set size in pages.
    pub rss_pages: u64,
}

impl ProcInfo {
    pub fn cpu_ticks(&self) -> u64 {
        self.utime.saturating_add(self.stime)
    }

    pub fn rss_bytes(&self, page_size: u64) -> u64 {
        self.rss_pages.saturating_mul(page_size)
    }
}

/// One shared snapshot of the process table.
#[derive(Debug, Clone, Default)]
pub struct ProcessSnapshot {
    pub processes: Vec<ProcInfo>,
}

/// Parse the content of `/proc/<pid>/stat`.
///
/// The `comm` field is enclosed in parentheses and may itself contain spaces
/// and parentheses, so the field boundary is the *last* `)` on the line.
pub fn parse_stat(content: &str) -> Option<ProcInfo> {
    let line = content.trim_end_matches(['\n', '\r']);
    let open = line.find('(')?;
    let close = line.rfind(')')?;
    if close <= open {
        return None;
    }
    let pid: u32 = line[..open].trim().parse().ok()?;
    let comm = line[open + 1..close].to_string();
    let rest: Vec<&str> = line[close + 1..].split_whitespace().collect();
    // rest[0] == field 3 (state), rest[i] == field i+3.
    if rest.len() < 22 {
        return None;
    }
    let state = rest[0].chars().next().unwrap_or('?');
    let ppid = rest[1].parse().ok()?;
    let utime = rest[11].parse().ok()?;
    let stime = rest[12].parse().ok()?;
    let threads = rest[17].parse().ok()?;
    let start_time = rest[19].parse().ok()?;
    let rss_pages = rest[21].parse().ok()?;
    Some(ProcInfo {
        pid,
        ppid,
        comm,
        state,
        utime,
        stime,
        threads,
        start_time,
        rss_pages,
    })
}

/// Read `/proc/<pid>/stat`. Returns `None` when the process vanished or is
/// not readable (permission denied, exited during collection).
pub fn read_process(pid: u32) -> Option<ProcInfo> {
    let raw = fs::read(format!("/proc/{pid}/stat")).ok()?;
    let text = String::from_utf8_lossy(&raw);
    parse_stat(&text)
}

/// Scan the whole process table exactly once.
///
/// Processes that disappear or cannot be read are skipped; a partial snapshot
/// is preferable to failing the whole cycle.
pub fn scan_processes() -> ProcessSnapshot {
    let mut processes = Vec::new();
    let Ok(dir) = fs::read_dir("/proc") else {
        return ProcessSnapshot { processes };
    };
    for entry in dir.flatten() {
        let name = entry.file_name();
        let Some(name) = name.to_str() else { continue };
        if !name.bytes().all(|b| b.is_ascii_digit()) || name.is_empty() {
            continue;
        }
        let Ok(pid) = name.parse::<u32>() else {
            continue;
        };
        if let Some(info) = read_process(pid) {
            processes.push(info);
        }
    }
    processes.sort_by_key(|p| p.pid);
    ProcessSnapshot { processes }
}

/// CPU counters from `/proc/stat`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CpuTimes {
    /// Sum of the first eight fields (user..steal) of the aggregate line.
    pub total: u64,
    /// `idle + iowait` of the aggregate line.
    pub idle: u64,
    /// `(total, idle)` per logical core.
    pub per_core: Vec<(u64, u64)>,
}

fn parse_cpu_line(rest: &str) -> Option<(u64, u64)> {
    let vals: Vec<u64> = rest
        .split_whitespace()
        .take(8)
        .map(|v| v.parse::<u64>().ok())
        .collect::<Option<Vec<u64>>>()?;
    if vals.len() < 4 {
        return None;
    }
    let total: u64 = vals.iter().copied().sum();
    let idle = vals[3] + vals.get(4).copied().unwrap_or(0);
    Some((total, idle))
}

/// Parse the `cpu` lines of `/proc/stat`. Extra fields (`guest`, `guest_nice`)
/// are ignored on purpose: they are already accounted for in `user`/`nice`.
pub fn parse_cpu_times(content: &str) -> CpuTimes {
    let mut out = CpuTimes::default();
    for line in content.lines() {
        if !line.starts_with("cpu") {
            continue;
        }
        let mut parts = line.splitn(2, ' ');
        let label = parts.next().unwrap_or("");
        let Some((total, idle)) = parse_cpu_line(parts.next().unwrap_or("")) else {
            continue;
        };
        if label == "cpu" {
            out.total = total;
            out.idle = idle;
        } else if let Ok(idx) = label[3..].parse::<usize>() {
            if out.per_core.len() <= idx {
                out.per_core.resize(idx + 1, (0, 0));
            }
            out.per_core[idx] = (total, idle);
        }
    }
    out
}

pub fn read_cpu_times() -> io::Result<CpuTimes> {
    let content = fs::read_to_string("/proc/stat")?;
    Ok(parse_cpu_times(&content))
}

/// Aggregate CPU utilization between two counter samples, in percent summed
/// over all logical cores (so it can exceed 100 on multi-core hosts).
pub fn cpu_usage_pct(prev: &CpuTimes, cur: &CpuTimes) -> Option<f32> {
    let d_total = cur.total.saturating_sub(prev.total);
    if d_total == 0 {
        return None;
    }
    let d_idle = cur.idle.saturating_sub(prev.idle).min(d_total);
    let busy = d_total - d_idle;
    Some((busy as f64 / d_total as f64 * 100.0) as f32)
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

/// Selected fields of `/proc/meminfo`, in kB.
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

fn meminfo_value(line: &str) -> Option<(String, u64)> {
    let (key, rest) = line.split_once(':')?;
    let value = rest.split_whitespace().next()?.parse::<u64>().ok()?;
    Some((key.trim().to_string(), value))
}

pub fn parse_meminfo(content: &str) -> MemInfo {
    let mut out = MemInfo::default();
    for line in content.lines() {
        let Some((key, value)) = meminfo_value(line) else {
            continue;
        };
        match key.as_str() {
            "MemTotal" => out.total_kb = value,
            "MemAvailable" => out.available_kb = value,
            "MemFree" => {
                // Fallback only when MemAvailable is missing (old kernels).
                if out.available_kb == 0 {
                    out.available_kb = value;
                }
            }
            "SwapTotal" => out.swap_total_kb = value,
            "SwapFree" => out.swap_free_kb = value,
            _ => {}
        }
    }
    out
}

pub fn read_meminfo() -> io::Result<MemInfo> {
    let content = fs::read_to_string("/proc/meminfo")?;
    Ok(parse_meminfo(&content))
}

/// Parse `/proc/loadavg` into one, five and fifteen minute load averages.
pub fn parse_loadavg(content: &str) -> (f32, f32, f32) {
    let vals: Vec<f32> = content
        .split_whitespace()
        .take(3)
        .filter_map(|v| v.parse::<f32>().ok())
        .collect();
    if vals.len() == 3 {
        (vals[0], vals[1], vals[2])
    } else {
        (0.0, 0.0, 0.0)
    }
}

pub fn read_loadavg() -> (f32, f32, f32) {
    fs::read_to_string("/proc/loadavg")
        .map(|c| parse_loadavg(&c))
        .unwrap_or((0.0, 0.0, 0.0))
}

pub fn read_hostname() -> String {
    fs::read_to_string("/proc/sys/kernel/hostname")
        .map(|s| s.trim().to_string())
        .unwrap_or_else(|_| "localhost".to_string())
}

pub fn read_kernel() -> String {
    fs::read_to_string("/proc/sys/kernel/osrelease")
        .map(|s| s.trim().to_string())
        .unwrap_or_default()
}

/// CPU baseline of one process, used to compute counter differences.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ProcBaseline {
    /// `starttime` from `/proc/<pid>/stat`; guards against PID reuse.
    pub start_time: u64,
    /// Total CPU ticks (utime + stime) at the time of the baseline sample.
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
                    start_time: p.start_time,
                    ticks: p.cpu_ticks(),
                },
            )
        })
        .collect()
}

/// CPU utilization of every process between two samples.
///
/// * `100.0` means one fully utilized logical CPU core.
/// * Uses the *actual* elapsed wall time between the two samples.
/// * A PID whose `starttime` changed is a different process (PID reuse) and is
///   not reported here, so it restarts from a fresh baseline.
/// * Processes without a baseline (newly started or replaced) are absent from
///   the result: their CPU usage is *unknown* for this cycle, not zero.
pub fn compute_cpu_pct(
    cur: &[ProcInfo],
    prev: &ProcBaselines,
    elapsed_secs: f64,
    clk_tck: u64,
) -> HashMap<u32, f32> {
    let mut out = HashMap::with_capacity(cur.len());
    if elapsed_secs <= 0.0 || clk_tck == 0 {
        return out;
    }
    for p in cur {
        let Some(base) = prev.get(&p.pid) else {
            continue;
        };
        if base.start_time != p.start_time {
            continue;
        }
        let delta = p.cpu_ticks().saturating_sub(base.ticks);
        let pct = delta as f64 / clk_tck as f64 / elapsed_secs * 100.0;
        out.insert(p.pid, pct.max(0.0) as f32);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    const STAT_SIMPLE: &str = "1234 (bash) S 1000 1234 1234 34816 4194304 4194560 123 0 0 0 15 5 0 0 20 0 1 0 98765 123456 512 18446744073709551615 0 0 0 0 0 0 0 0 0 0 0 0 17 3 0 0 0 0 0";

    #[test]
    fn parses_plain_stat_line() {
        let p = parse_stat(STAT_SIMPLE).unwrap();
        assert_eq!(p.pid, 1234);
        assert_eq!(p.comm, "bash");
        assert_eq!(p.state, 'S');
        assert_eq!(p.ppid, 1000);
        assert_eq!(p.utime, 15);
        assert_eq!(p.stime, 5);
        assert_eq!(p.threads, 1);
        assert_eq!(p.start_time, 98765);
        assert_eq!(p.rss_pages, 512);
        assert_eq!(p.cpu_ticks(), 20);
        assert_eq!(p.rss_bytes(4096), 512 * 4096);
    }

    #[test]
    fn parses_comm_with_spaces_and_parentheses() {
        let line = STAT_SIMPLE.replace("(bash)", "(python3 (worker) pool)");
        let p = parse_stat(&line).unwrap();
        assert_eq!(p.comm, "python3 (worker) pool");
        assert_eq!(p.ppid, 1000);
        assert_eq!(p.rss_pages, 512);
        assert_eq!(p.start_time, 98765);
    }

    #[test]
    fn rejects_truncated_stat_line() {
        assert!(parse_stat("1234 (bash) S 1 2 3").is_none());
        assert!(parse_stat("garbage").is_none());
        assert!(parse_stat("").is_none());
    }

    #[test]
    fn parses_cpu_times_and_computes_usage() {
        let a = "cpu  100 0 50 850 0 0 0 0 0 0\ncpu0 50 0 25 425 0 0 0 0 0 0\ncpu1 50 0 25 425 0 0 0 0 0 0\nintr 1 2 3\n";
        let b = "cpu  150 0 75 875 0 0 0 0 0 0\ncpu0 100 0 50 450 0 0 0 0 0 0\ncpu1 50 0 25 425 0 0 0 0 0 0\n";
        let ta = parse_cpu_times(a);
        let tb = parse_cpu_times(b);
        assert_eq!(ta.total, 1000);
        assert_eq!(ta.idle, 850);
        assert_eq!(ta.per_core.len(), 2);
        // delta total 100, delta idle 25 -> 75/100 busy = 75%
        let u = cpu_usage_pct(&ta, &tb).unwrap();
        assert!((u - 75.0).abs() < 0.01, "got {u}");
        let cores = per_core_usage_pct(&ta, &tb);
        assert_eq!(cores.len(), 2);
        assert!((cores[0] - 75.0).abs() < 0.01, "got {}", cores[0]);
        assert_eq!(cores[1], 0.0);
    }

    #[test]
    fn cpu_usage_is_none_without_counter_progress() {
        let a = parse_cpu_times("cpu  1 0 1 8 0 0 0 0\n");
        assert_eq!(cpu_usage_pct(&a, &a), None);
    }

    #[test]
    fn parses_meminfo() {
        let content = "MemTotal:        8000 kB\nMemFree:         1000 kB\nMemAvailable:    3000 kB\nSwapTotal:       2000 kB\nSwapFree:         500 kB\n";
        let m = parse_meminfo(content);
        assert_eq!(m.total_kb, 8000);
        assert_eq!(m.available_kb, 3000);
        assert_eq!(m.used_kb(), 5000);
        assert_eq!(m.swap_used_kb(), 1500);
    }

    #[test]
    fn memfree_is_used_as_fallback_when_memavailable_missing() {
        let m = parse_meminfo("MemTotal: 8000 kB\nMemFree: 1000 kB\n");
        assert_eq!(m.available_kb, 1000);
    }

    #[test]
    fn parses_loadavg() {
        assert_eq!(
            parse_loadavg("0.50 1.25 2.00 1/234 5678\n"),
            (0.5, 1.25, 2.0)
        );
        assert_eq!(parse_loadavg("nonsense"), (0.0, 0.0, 0.0));
    }

    #[test]
    fn computes_process_cpu_from_counter_difference() {
        let mut a = parse_stat(STAT_SIMPLE).unwrap();
        a.utime = 10;
        let mut b = a.clone();
        b.utime = 30; // 20 ticks in 1 second at 100 Hz == 20% of one core
        let prev = make_baselines(std::slice::from_ref(&a));
        let pct = compute_cpu_pct(std::slice::from_ref(&b), &prev, 1.0, 100);
        assert!((pct[&b.pid] - 20.0).abs() < 0.01);

        // Same counters but half the elapsed time => double the percentage.
        let pct = compute_cpu_pct(std::slice::from_ref(&b), &prev, 0.5, 100);
        assert!((pct[&b.pid] - 40.0).abs() < 0.01);
    }

    #[test]
    fn pid_reuse_resets_instead_of_reporting_garbage() {
        let mut a = parse_stat(STAT_SIMPLE).unwrap();
        a.start_time = 100;
        a.utime = 5000;
        let prev = make_baselines(std::slice::from_ref(&a));

        let mut b = a.clone();
        b.start_time = 999; // different process that reused the pid
        b.utime = 1;
        let pct = compute_cpu_pct(std::slice::from_ref(&b), &prev, 1.0, 100);
        assert!(pct.is_empty(), "reused pid must not be compared");
    }

    #[test]
    fn new_process_has_unknown_cpu() {
        let b = parse_stat(STAT_SIMPLE).unwrap();
        let pct = compute_cpu_pct(std::slice::from_ref(&b), &ProcBaselines::new(), 1.0, 100);
        assert!(pct.is_empty());
    }

    #[test]
    fn scanned_snapshot_contains_our_own_process() {
        let snap = scan_processes();
        let me = std::process::id();
        let found = snap.processes.iter().find(|p| p.pid == me);
        assert!(found.is_some(), "own process must be visible in /proc");
        let me = found.unwrap();
        assert!(me.threads >= 1);
        assert!(me.start_time > 0);
    }

    #[test]
    fn reads_host_cpu_and_memory() {
        let cpu = read_cpu_times().expect("/proc/stat readable");
        assert!(cpu.total > 0);
        assert!(cpu.idle <= cpu.total);
        assert!(!cpu.per_core.is_empty());
        let mem = read_meminfo().expect("/proc/meminfo readable");
        assert!(mem.total_kb > 0);
        assert!(clock_ticks() > 0);
        assert!(page_size() >= 1024);
    }
}
