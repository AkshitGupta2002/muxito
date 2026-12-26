//! Parser for the plain-text payload emitted by the ephemeral remote
//! collector script (see [`crate::collector::ssh::REMOTE_SCRIPT`]).
//!
//! The payload is line oriented: each line starts with a `#tag`, followed by
//! a space and TAB-separated fields. Unknown lines are ignored so that remote
//! login banners or future fields do not break parsing. A payload is only
//! accepted when both the `#muxito-payload 1` header and the `#end` marker are
//! present.

use std::collections::HashMap;

use crate::collector::platform::{CpuTimes, MemInfo, ProcInfo};
use crate::model::{GpuDevice, GpuProcess, TmuxPane, TmuxSession, TmuxWindow};

/// Maximum accepted payload size in bytes.
pub const MAX_PAYLOAD_BYTES: usize = 8 * 1024 * 1024;

const MAX_RECORDS: usize = 100_000;
const MAX_GPU_DEVICES: usize = 64;

/// Parsed remote sample (raw data; the shared engine does the rest).
#[derive(Debug, Clone, Default)]
pub struct RemotePayload {
    pub hostname: String,
    pub kernel: String,
    pub os: String,
    pub tmux_version: Option<String>,
    pub clk_tck: Option<u64>,
    pub page_size: Option<u64>,
    pub cpu: Option<CpuTimes>,
    pub mem: MemInfo,
    pub have_mem: bool,
    pub load: (f32, f32, f32),
    pub sessions: Vec<TmuxSession>,
    pub windows: Vec<TmuxWindow>,
    pub panes: Vec<TmuxPane>,
    pub procs: Vec<ProcInfo>,
    /// `Some(..)` when at least one `#gpudev` line was emitted.
    pub gpu_devices: Option<Vec<GpuDevice>>,
    pub gpu_processes: Vec<GpuProcess>,
    pub warnings: Vec<String>,
    pub saw_header: bool,
    pub saw_end: bool,
}

impl RemotePayload {
    /// Build the raw topology from the payload (raw tmux ids, un-prefixed).
    pub fn topology(&self) -> crate::model::Topology {
        crate::model::Topology {
            ts_ms: crate::model::now_ms(),
            sessions: self.sessions.clone(),
            windows: self.windows.clone(),
            panes: self.panes.clone(),
        }
    }
}

fn is_na(t: &str) -> bool {
    t.is_empty() || t.starts_with('[') || t.eq_ignore_ascii_case("n/a")
}

fn opt_u32(s: &str) -> Option<u32> {
    let t = s.trim();
    if is_na(t) {
        return None;
    }
    t.parse::<u32>().ok()
}

fn opt_f64(s: &str) -> Option<f64> {
    let t = s.trim();
    if is_na(t) {
        return None;
    }
    t.parse::<f64>().ok()
}

/// Parse the payload text. Errors describe protocol problems only; missing
/// sections (tmux, GPU, `/proc` fields) are represented as absent values.
pub fn parse_payload(text: &str) -> Result<RemotePayload, String> {
    if text.len() > MAX_PAYLOAD_BYTES {
        return Err(format!(
            "payload too large ({} bytes, limit {})",
            text.len(),
            MAX_PAYLOAD_BYTES
        ));
    }
    let mut p = RemotePayload::default();
    // #mem lines arrive in arbitrary order; resolve the MemFree fallback later.
    let mut mem_total: Option<u64> = None;
    let mut mem_available: Option<u64> = None;
    let mut mem_free: Option<u64> = None;
    let mut swap_total: Option<u64> = None;
    let mut swap_free: Option<u64> = None;
    let mut gpu_proc_mem: HashMap<u32, u64> = HashMap::new();
    let mut cpu = CpuTimes::default();
    let mut saw_cpu = false;
    let mut records = 0usize;

    for raw_line in text.lines() {
        let line = raw_line.trim_end_matches('\r');
        if line.is_empty() {
            continue;
        }
        let (tag, rest) = match line.split_once(' ') {
            Some((t, r)) => (t, r),
            None => (line, ""),
        };
        records += 1;
        if records > MAX_RECORDS {
            return Err("payload has too many lines".to_string());
        }
        match tag {
            "#muxito-payload" => {
                if rest.trim() != "1" {
                    return Err(format!(
                        "unsupported remote payload version '{}'",
                        rest.trim()
                    ));
                }
                p.saw_header = true;
            }
            "#host" => p.hostname = rest.trim().to_string(),
            "#kernel" => p.kernel = rest.trim().to_string(),
            "#os" => p.os = rest.trim().trim_matches('"').to_string(),
            "#tmux" => {
                let v = rest.trim().trim_start_matches("tmux ").trim();
                if !v.is_empty() {
                    p.tmux_version = Some(v.to_string());
                }
            }
            "#clk" => {
                let mut it = rest.split_whitespace();
                p.clk_tck = it.next().and_then(|v| v.parse::<u64>().ok());
                p.page_size = it.next().and_then(|v| v.parse::<u64>().ok());
            }
            "#cpuagg" => {
                let mut it = rest.split_whitespace();
                let total = it.next().and_then(|v| v.parse::<u64>().ok());
                let idle = it.next().and_then(|v| v.parse::<u64>().ok());
                if let (Some(t), Some(i)) = (total, idle) {
                    cpu.total = t;
                    cpu.idle = i;
                    saw_cpu = true;
                }
            }
            "#cpucore" => {
                let mut it = rest.split_whitespace();
                let idx = it.next().and_then(|v| v.parse::<usize>().ok());
                let total = it.next().and_then(|v| v.parse::<u64>().ok());
                let idle = it.next().and_then(|v| v.parse::<u64>().ok());
                if let (Some(idx), Some(t), Some(i)) = (idx, total, idle) {
                    if idx < 4096 {
                        if cpu.per_core.len() <= idx {
                            cpu.per_core.resize(idx + 1, (0, 0));
                        }
                        cpu.per_core[idx] = (t, i);
                        saw_cpu = true;
                    }
                }
            }
            "#mem" => {
                let mut it = rest.split_whitespace();
                let key = it.next().unwrap_or("");
                let val = it.next().and_then(|v| v.parse::<u64>().ok());
                if let Some(v) = val {
                    p.have_mem = true;
                    match key {
                        "MemTotal" => mem_total = Some(v),
                        "MemAvailable" => mem_available = Some(v),
                        "MemFree" => mem_free = Some(v),
                        "SwapTotal" => swap_total = Some(v),
                        "SwapFree" => swap_free = Some(v),
                        _ => {}
                    }
                }
            }
            "#load" => {
                let vals: Vec<f32> = rest
                    .split_whitespace()
                    .take(3)
                    .filter_map(|v| v.parse::<f32>().ok())
                    .collect();
                if vals.len() == 3 {
                    p.load = (vals[0], vals[1], vals[2]);
                }
            }
            "#session" => {
                let f: Vec<&str> = rest.splitn(4, '\t').collect();
                if f.len() == 4 && p.sessions.len() < MAX_RECORDS {
                    p.sessions.push(TmuxSession {
                        id: f[0].to_string(),
                        name: f[1].to_string(),
                        created: f[2].parse().unwrap_or(0),
                        attached: f[3].trim() == "1",
                    });
                }
            }
            "#window" => {
                let f: Vec<&str> = rest.splitn(6, '\t').collect();
                if f.len() == 6 && p.windows.len() < MAX_RECORDS {
                    p.windows.push(TmuxWindow {
                        id: f[0].to_string(),
                        session_id: f[1].to_string(),
                        index: f[2].parse().unwrap_or(0),
                        name: f[3].to_string(),
                        active: f[4].trim() == "1",
                        pane_count: f[5].parse().unwrap_or(0),
                    });
                }
            }
            "#pane" => {
                let f: Vec<&str> = rest.splitn(13, '\t').collect();
                if f.len() == 13 && p.panes.len() < MAX_RECORDS {
                    let pid = f[4].trim().parse::<u32>().ok().filter(|v| *v != 0);
                    p.panes.push(TmuxPane {
                        id: f[0].to_string(),
                        window_id: f[1].to_string(),
                        session_id: f[2].to_string(),
                        index: f[3].parse().unwrap_or(0),
                        pid,
                        command: f[5].to_string(),
                        path: f[6].to_string(),
                        active: f[7].trim() == "1",
                        width: f[8].parse().unwrap_or(0),
                        height: f[9].parse().unwrap_or(0),
                        in_mode: f[10].trim() == "1",
                        dead: f[11].trim() == "1",
                        title: f[12].to_string(),
                    });
                }
            }
            "#proc" => {
                let f: Vec<&str> = rest.splitn(9, '\t').collect();
                if f.len() == 9 && p.procs.len() < MAX_RECORDS {
                    if let (Ok(pid), Ok(ppid)) =
                        (f[0].trim().parse::<u32>(), f[1].trim().parse::<u32>())
                    {
                        // Remote records use the Linux `/proc` dialect: CPU
                        // counters in remote clock ticks and RSS in remote
                        // pages. Convert RSS to bytes here so the engine sees
                        // platform-independent records.
                        let page_size = p.page_size.unwrap_or(4096);
                        let utime: u64 = f[4].trim().parse().unwrap_or(0);
                        let stime: u64 = f[5].trim().parse().unwrap_or(0);
                        let rss_pages: u64 = f[7].trim().parse().unwrap_or(0);
                        p.procs.push(ProcInfo {
                            pid,
                            ppid,
                            name: f[8].to_string(),
                            state: f[3].trim().chars().next().unwrap_or('?'),
                            threads: f[6].trim().parse().unwrap_or(1),
                            start_key: f[2].trim().parse().unwrap_or(0),
                            cpu_ticks: utime.saturating_add(stime),
                            rss_bytes: rss_pages.saturating_mul(page_size),
                        });
                    }
                }
            }
            "#gpudev" => {
                let parts: Vec<&str> = rest.split(',').map(|s| s.trim()).collect();
                if parts.len() >= 7 {
                    let n = parts.len();
                    // Last five fields are fixed; the name may contain commas.
                    let index = parts[0].parse::<u32>().unwrap_or(0);
                    let name = parts[1..n - 5].join(", ");
                    let dev = GpuDevice {
                        index,
                        name,
                        util_pct: opt_u32(parts[n - 5]),
                        mem_used_bytes: opt_f64(parts[n - 4])
                            .map(|mib| (mib.max(0.0) * 1_048_576.0) as u64),
                        mem_total_bytes: opt_f64(parts[n - 3])
                            .map(|mib| (mib.max(0.0) * 1_048_576.0) as u64),
                        temp_c: opt_u32(parts[n - 2]),
                        power_w: opt_f64(parts[n - 1]),
                    };
                    let list = p.gpu_devices.get_or_insert_with(Vec::new);
                    if list.len() < MAX_GPU_DEVICES {
                        list.push(dev);
                    }
                }
            }
            "#gpuproc" => {
                let parts: Vec<&str> = rest.split(',').map(|s| s.trim()).collect();
                if parts.len() >= 2 {
                    if let (Some(pid), Some(mib)) = (opt_u32(parts[0]), opt_f64(parts[1])) {
                        *gpu_proc_mem.entry(pid).or_insert(0) +=
                            (mib.max(0.0) * 1_048_576.0) as u64;
                    }
                }
            }
            "#warn" => {
                let w = rest.trim();
                if !w.is_empty() {
                    p.warnings.push(w.to_string());
                }
            }
            "#end" => p.saw_end = true,
            _ => {}
        }
    }

    if !p.saw_header {
        return Err("not a muxito remote payload (missing header)".to_string());
    }
    if !p.saw_end {
        return Err("incomplete remote payload (missing #end marker)".to_string());
    }
    if saw_cpu {
        p.cpu = Some(cpu);
    }
    if p.have_mem {
        p.mem = MemInfo {
            total_kb: mem_total.unwrap_or(0),
            available_kb: mem_available.or(mem_free).unwrap_or(0),
            swap_total_kb: swap_total.unwrap_or(0),
            swap_free_kb: swap_free.unwrap_or(0),
        };
    }
    p.gpu_processes = {
        let mut v: Vec<GpuProcess> = gpu_proc_mem
            .into_iter()
            .map(|(pid, mem_bytes)| GpuProcess { pid, mem_bytes })
            .collect();
        v.sort_by_key(|g| g.pid);
        v
    };
    Ok(p)
}

#[cfg(test)]
mod tests {
    use super::*;

    const TAB: char = '\t';

    fn line(tag: &str, fields: &[&str]) -> String {
        format!("#{tag} {}", fields.join(&TAB.to_string()))
    }

    fn fixture() -> String {
        let mut out = String::new();
        out.push_str("#muxito-payload 1\n");
        out.push_str("#host workstation\n#kernel 6.8.0-test\n#os \"Ubuntu 24.04.1 LTS\"\n");
        out.push_str("#clk 100 4096\n");
        out.push_str("#cpuagg 1100 875\n#cpucore 0 600 450\n#cpucore 1 500 425\n");
        out.push_str("#mem MemTotal 16384\n#mem MemFree 2048\n#mem MemAvailable 8192\n#mem SwapTotal 4096\n#mem SwapFree 3584\n");
        out.push_str("#load 0.50 0.25 0.10\n");
        out.push_str("#tmux tmux 3.4\n");
        out.push_str(&line("session", &["$0", "work", "1700000000", "1"]));
        out.push('\n');
        out.push_str(&line("session", &["$1", "other", "1700000100", "0"]));
        out.push('\n');
        out.push_str(&line("window", &["@0", "$0", "0", "editor", "1", "2"]));
        out.push('\n');
        out.push_str(&line(
            "pane",
            &[
                "%0",
                "@0",
                "$0",
                "0",
                "4242",
                "python3 train.py",
                "/home/u/my project",
                "1",
                "120",
                "40",
                "0",
                "0",
                "train (debug)",
            ],
        ));
        out.push('\n');
        out.push_str(&line(
            "pane",
            &[
                "%1", "@0", "$0", "1", "0", "bash", "/", "0", "80", "24", "0", "1", "",
            ],
        ));
        out.push('\n');
        out.push_str(&line(
            "proc",
            &[
                "4242",
                "100",
                "98765",
                "S",
                "15",
                "5",
                "4",
                "512",
                "python3 (worker)",
            ],
        ));
        out.push('\n');
        out.push_str(&line(
            "proc",
            &["4243", "4242", "98770", "R", "1", "0", "1", "64", "sleep"],
        ));
        out.push('\n');
        out.push_str("#gpudev 0, NVIDIA GeForce RTX 4090, 84, 12288, 24564, 61, 235.5\n");
        out.push_str("#gpudev 1, NVIDIA GeForce RTX 4090, [N/A], [N/A], 24564, [N/A], [N/A]\n");
        out.push_str("#gpuproc 4243, 1024\n#gpuproc 4243, 1024\n#gpuproc 9999, 512\n");
        out.push_str("#warn tmux not found on remote host\n");
        out.push_str("#end\n");
        out
    }

    #[test]
    fn parses_a_complete_payload() {
        let p = parse_payload(&fixture()).unwrap();
        assert_eq!(p.hostname, "workstation");
        assert_eq!(p.kernel, "6.8.0-test");
        assert_eq!(p.os, "Ubuntu 24.04.1 LTS");
        assert_eq!(p.tmux_version.as_deref(), Some("3.4"));
        assert_eq!(p.clk_tck, Some(100));
        assert_eq!(p.page_size, Some(4096));
        let cpu = p.cpu.unwrap();
        assert_eq!((cpu.total, cpu.idle), (1100, 875));
        assert_eq!(cpu.per_core, vec![(600, 450), (500, 425)]);
        assert_eq!(p.mem.total_kb, 16384);
        assert_eq!(p.mem.available_kb, 8192);
        assert_eq!(p.mem.swap_used_kb(), 512);
        assert_eq!(p.load, (0.5, 0.25, 0.1));
        assert_eq!(p.sessions.len(), 2);
        assert_eq!(p.sessions[0].name, "work");
        assert!(p.sessions[0].attached);
        assert_eq!(p.windows.len(), 1);
        assert_eq!(p.panes.len(), 2);
        assert_eq!(p.panes[0].command, "python3 train.py");
        assert_eq!(p.panes[0].path, "/home/u/my project");
        assert_eq!(p.panes[0].title, "train (debug)");
        assert_eq!(p.panes[0].pid, Some(4242));
        assert_eq!(p.panes[1].pid, None);
        assert!(p.panes[1].dead);
    }

    #[test]
    fn parses_processes_and_gpu_details() {
        let p = parse_payload(&fixture()).unwrap();
        assert_eq!(p.procs.len(), 2);
        assert_eq!(p.procs[0].pid, 4242);
        assert_eq!(p.procs[0].ppid, 100);
        assert_eq!(p.procs[0].name, "python3 (worker)");
        assert_eq!(p.procs[0].state, 'S');
        // utime 15 + stime 5 = 20 ticks; RSS 512 pages of the reported 4096 bytes.
        assert_eq!(p.procs[0].cpu_ticks, 20);
        assert_eq!(p.procs[0].threads, 4);
        assert_eq!(p.procs[0].start_key, 98765);
        assert_eq!(p.procs[0].rss_bytes, 512 * 4096);
        let devs = p.gpu_devices.as_ref().unwrap();
        assert_eq!(devs.len(), 2);
        assert_eq!(devs[0].name, "NVIDIA GeForce RTX 4090");
        assert_eq!(devs[0].util_pct, Some(84));
        assert_eq!(devs[0].mem_used_bytes, Some(12288 * 1_048_576));
        assert_eq!(devs[0].mem_total_bytes, Some(24564 * 1_048_576));
        assert_eq!(devs[0].temp_c, Some(61));
        assert!((devs[0].power_w.unwrap() - 235.5).abs() < 0.01);
        // [N/A] fields map to None, never 0.
        assert_eq!(devs[1].util_pct, None);
        assert_eq!(devs[1].mem_used_bytes, None);
        assert_eq!(devs[1].temp_c, None);
        assert_eq!(devs[1].power_w, None);
        assert_eq!(p.gpu_processes.len(), 2);
        assert_eq!(p.gpu_processes[0].pid, 4243);
        assert_eq!(p.gpu_processes[0].mem_bytes, 2048 * 1_048_576);
        assert_eq!(p.warnings, vec!["tmux not found on remote host"]);
        assert!(p.saw_end);
    }

    #[test]
    fn memfree_is_used_when_memavailable_is_missing() {
        let text = "#muxito-payload 1\n#host h\n#mem MemTotal 8000\n#mem MemFree 1000\n#end\n";
        let p = parse_payload(text).unwrap();
        assert_eq!(p.mem.total_kb, 8000);
        assert_eq!(p.mem.available_kb, 1000);
    }

    #[test]
    fn missing_optional_sections_are_absent_not_errors() {
        let text = "#muxito-payload 1\n#host h\n#end\n";
        let p = parse_payload(text).unwrap();
        assert_eq!(p.hostname, "h");
        assert!(p.sessions.is_empty());
        assert!(p.procs.is_empty());
        assert!(p.cpu.is_none());
        assert!(p.gpu_devices.is_none());
        assert!(p.tmux_version.is_none());
    }

    #[test]
    fn banners_and_unknown_lines_are_ignored() {
        let text = "Welcome to Ubuntu\nLast login: yesterday\n#muxito-payload 1\n#host h\n#future-field 1 2 3\n#end\n";
        let p = parse_payload(text).unwrap();
        assert_eq!(p.hostname, "h");
    }

    #[test]
    fn rejects_missing_header_end_and_versions() {
        assert!(parse_payload("#host h\n#end\n").is_err());
        assert!(parse_payload("#muxito-payload 1\n#host h\n").is_err());
        assert!(parse_payload("#muxito-payload 2\n#host h\n#end\n").is_err());
    }

    #[test]
    fn handles_crlf_and_gpu_names_with_commas() {
        let text = "#muxito-payload 1\r\n#host h\r\n#gpudev 0, My GPU, Pro, 10, 100, 1000, 40, 50\r\n#end\r\n";
        let p = parse_payload(text).unwrap();
        let d = &p.gpu_devices.as_ref().unwrap()[0];
        assert_eq!(d.name, "My GPU, Pro");
        assert_eq!(d.util_pct, Some(10));
        assert_eq!(d.mem_used_bytes, Some(100 * 1_048_576));
        assert_eq!(d.power_w, Some(50.0));
    }

    #[test]
    fn rejects_oversized_payload() {
        let big = "x".repeat(MAX_PAYLOAD_BYTES + 1);
        assert!(parse_payload(&big).is_err());
    }
}
