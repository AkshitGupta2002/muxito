//! Linux backend of the platform layer: `/proc` readers.
//!
//! No external crates and no subprocesses: `sysconf` for the clock tick and
//! page size, then plain file reads. Parsing is separated from I/O so the
//! parsers can be unit-tested with fixtures (see the tests at the bottom).
//!
//! Normalization (see [`crate::collector::platform`]):
//!
//! * `ProcInfo::cpu_ticks` = `utime + stime` in clock ticks; `ticks_per_sec`
//!   is `sysconf(_SC_CLK_TCK)` (USER_HZ, normally 100).
//! * `ProcInfo::rss_bytes` = `rss` pages × `sysconf(_SC_PAGESIZE)`.
//! * `ProcInfo::start_key` = `starttime` (clock ticks since boot), which is
//!   what makes PID reuse detectable.
//! * Host memory comes from `/proc/meminfo` (kB), load from `/proc/loadavg`.

use std::fs;
use std::io;

use crate::collector::platform::{CpuTimes, HostFacts, HostSample, MemInfo, ProcInfo};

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

/// Parse the content of `/proc/<pid>/stat`.
///
/// The `comm` field is enclosed in parentheses and may itself contain spaces
/// and parentheses, so the field boundary is the *last* `)` on the line.
pub fn parse_stat(content: &str, page_size: u64) -> Option<ProcInfo> {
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
    let utime: u64 = rest[11].parse().ok()?;
    let stime: u64 = rest[12].parse().ok()?;
    let threads = rest[17].parse().ok()?;
    let start_time: u64 = rest[19].parse().ok()?;
    let rss_pages: u64 = rest[21].parse().ok()?;
    Some(ProcInfo {
        pid,
        ppid,
        name: comm,
        state,
        start_key: start_time,
        cpu_ticks: utime.saturating_add(stime),
        rss_bytes: rss_pages.saturating_mul(page_size),
        threads,
    })
}

/// Read `/proc/<pid>/stat`. Returns `None` when the process vanished or is
/// not readable (permission denied, exited during collection).
pub fn read_process(pid: u32, page_size: u64) -> Option<ProcInfo> {
    let raw = fs::read(format!("/proc/{pid}/stat")).ok()?;
    let text = String::from_utf8_lossy(&raw);
    parse_stat(&text, page_size)
}

/// Scan the whole process table exactly once.
///
/// Processes that disappear or cannot be read are skipped; a partial snapshot
/// is preferable to failing the whole cycle.
pub fn scan_processes(page_size: u64) -> Vec<ProcInfo> {
    let mut processes = Vec::new();
    let Ok(dir) = fs::read_dir("/proc") else {
        return processes;
    };
    for entry in dir.flatten() {
        let name = entry.file_name();
        let Some(name) = name.to_str() else { continue };
        if name.is_empty() || !name.bytes().all(|b| b.is_ascii_digit()) {
            continue;
        }
        let Ok(pid) = name.parse::<u32>() else {
            continue;
        };
        if let Some(info) = read_process(pid, page_size) {
            processes.push(info);
        }
    }
    processes.sort_by_key(|p| p.pid);
    processes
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

fn read_hostname() -> String {
    fs::read_to_string("/proc/sys/kernel/hostname")
        .map(|s| s.trim().to_string())
        .unwrap_or_default()
}

fn read_kernel() -> String {
    fs::read_to_string("/proc/sys/kernel/osrelease")
        .map(|s| s.trim().to_string())
        .unwrap_or_default()
}

/// Pretty distribution name from `/etc/os-release`.
fn read_os_name() -> String {
    fs::read_to_string("/etc/os-release")
        .ok()
        .and_then(|content| {
            content
                .lines()
                .find(|l| l.starts_with("PRETTY_NAME="))
                .map(|l| {
                    l.trim_start_matches("PRETTY_NAME=")
                        .trim_matches('"')
                        .to_string()
                })
        })
        .unwrap_or_else(|| "Linux".to_string())
}

/// Static facts about the local host.
pub fn facts() -> HostFacts {
    HostFacts {
        hostname: read_hostname(),
        kernel: read_kernel(),
        os: read_os_name(),
    }
}

/// One normalized sample of `/proc`.
pub fn sample() -> HostSample {
    let page = page_size();
    HostSample {
        processes: scan_processes(page),
        cpu: read_cpu_times().ok(),
        mem: read_meminfo().unwrap_or_default(),
        load: read_loadavg(),
        ticks_per_sec: clock_ticks(),
    }
}

/// Number of logical CPUs, from the per-core lines of `/proc/stat`.
pub fn cpu_count() -> usize {
    read_cpu_times().map(|c| c.per_core.len()).unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::collector::platform::{
        compute_cpu_pct, cpu_usage_pct, make_baselines, per_core_usage_pct, ProcBaselines,
    };

    const STAT_SIMPLE: &str = "1234 (bash) S 1000 1234 1234 34816 4194304 4194560 123 0 0 0 15 5 0 0 20 0 1 0 98765 123456 512 18446744073709551615 0 0 0 0 0 0 0 0 0 0 0 0 17 3 0 0 0 0 0";

    #[test]
    fn parses_plain_stat_line() {
        let p = parse_stat(STAT_SIMPLE, 4096).unwrap();
        assert_eq!(p.pid, 1234);
        assert_eq!(p.name, "bash");
        assert_eq!(p.state, 'S');
        assert_eq!(p.ppid, 1000);
        // utime 15 + stime 5, in the unit of ticks_per_sec (clock ticks).
        assert_eq!(p.cpu_ticks, 20);
        assert_eq!(p.threads, 1);
        assert_eq!(p.start_key, 98765);
        assert_eq!(p.rss_bytes, 512 * 4096);
    }

    #[test]
    fn parses_comm_with_spaces_and_parentheses() {
        let line = STAT_SIMPLE.replace("(bash)", "(python3 (worker) pool)");
        let p = parse_stat(&line, 4096).unwrap();
        assert_eq!(p.name, "python3 (worker) pool");
        assert_eq!(p.ppid, 1000);
        assert_eq!(p.rss_bytes, 512 * 4096);
        assert_eq!(p.start_key, 98765);
    }

    #[test]
    fn rejects_truncated_stat_line() {
        assert!(parse_stat("1234 (bash) S 1 2 3", 4096).is_none());
        assert!(parse_stat("garbage", 4096).is_none());
        assert!(parse_stat("", 4096).is_none());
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
        let mut a = parse_stat(STAT_SIMPLE, 4096).unwrap();
        a.cpu_ticks = 10;
        let mut b = a.clone();
        b.cpu_ticks = 30; // 20 ticks in 1 second at 100 Hz == 20% of one core
        let prev = make_baselines(std::slice::from_ref(&a));
        let pct = compute_cpu_pct(std::slice::from_ref(&b), &prev, 1.0, 100);
        assert!((pct[&b.pid] - 20.0).abs() < 0.01);

        // Same counters but half the elapsed time => double the percentage.
        let pct = compute_cpu_pct(std::slice::from_ref(&b), &prev, 0.5, 100);
        assert!((pct[&b.pid] - 40.0).abs() < 0.01);
    }

    #[test]
    fn pid_reuse_resets_instead_of_reporting_garbage() {
        let mut a = parse_stat(STAT_SIMPLE, 4096).unwrap();
        a.start_key = 100;
        a.cpu_ticks = 5000;
        let prev = make_baselines(std::slice::from_ref(&a));

        let mut b = a.clone();
        b.start_key = 999; // different process that reused the pid
        b.cpu_ticks = 1;
        let pct = compute_cpu_pct(std::slice::from_ref(&b), &prev, 1.0, 100);
        assert!(pct.is_empty(), "reused pid must not be compared");
    }

    #[test]
    fn new_process_has_unknown_cpu() {
        let b = parse_stat(STAT_SIMPLE, 4096).unwrap();
        let pct = compute_cpu_pct(std::slice::from_ref(&b), &ProcBaselines::new(), 1.0, 100);
        assert!(pct.is_empty());
    }

    #[test]
    fn scanned_snapshot_contains_our_own_process() {
        let procs = scan_processes(page_size());
        let me = std::process::id();
        let found = procs.iter().find(|p| p.pid == me);
        assert!(found.is_some(), "own process must be visible in /proc");
        let me = found.unwrap();
        assert!(me.threads >= 1);
        assert!(me.start_key > 0);
        assert!(me.rss_bytes > 0);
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
