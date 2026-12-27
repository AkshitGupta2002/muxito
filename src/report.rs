//! One-shot (non-interactive) reports for the CLI subcommands, in text or JSON.
//!
//! Text tables are designed for terminals; JSON output contains the same
//! information plus availability information (`null` for unavailable metrics).

use serde_json::{json, Value};

use crate::format::{
    fit, fmt_bytes_long, fmt_bytes_short, fmt_clock_utc, fmt_cpu, fmt_mem, fmt_uptime,
};
use crate::model::{
    display_id, GpuState, PaneStats, ProcStats, SessionStats, Snapshot, NOTE_RSS_ESTIMATE,
    NOTE_SHARED_WINDOW,
};
use crate::sanitize::sanitize_text;

/// Resolve a session by name, `$id` or numeric id.
pub fn resolve_session<'a>(snap: &'a Snapshot, target: &str) -> Result<&'a SessionStats, String> {
    if let Some(s) = snap
        .sessions
        .iter()
        .find(|s| s.id == target || s.name == target || display_id(&s.id) == target)
    {
        return Ok(s);
    }
    let alt = format!("${target}");
    if let Some(s) = snap
        .sessions
        .iter()
        .find(|s| s.id == alt || display_id(&s.id) == alt)
    {
        return Ok(s);
    }
    let avail: Vec<String> = snap
        .sessions
        .iter()
        .map(|s| format!("{} ({}) on {}", s.name, display_id(&s.id), s.host_label))
        .collect();
    Err(format!(
        "no session matches '{target}'; available: {}",
        if avail.is_empty() {
            "none".to_string()
        } else {
            avail.join(", ")
        }
    ))
}

/// Resolve a pane by `%id` or numeric id.
pub fn resolve_pane<'a>(snap: &'a Snapshot, target: &str) -> Result<&'a PaneStats, String> {
    if let Some(p) = snap
        .panes
        .iter()
        .find(|p| p.id == target || display_id(&p.id) == target)
    {
        return Ok(p);
    }
    let alt = format!("%{target}");
    if let Some(p) = snap.panes.iter().find(|p| p.id == alt) {
        return Ok(p);
    }
    let avail: Vec<String> = snap
        .panes
        .iter()
        .take(50)
        .map(|p| format!("{}/{}", display_id(&p.id), p.host_key))
        .collect();
    Err(format!(
        "no pane matches '{target}'; available: {}",
        if avail.is_empty() {
            "none".to_string()
        } else {
            avail.join(", ")
        }
    ))
}

fn session_line(s: &SessionStats, now_ms: u64) -> String {
    format!(
        "{} {} {} {:>6} {:>8} {:>8} {:>5} {:>4} {:>8} {:<5} {}",
        fit(&s.host_label, 12),
        fit(&s.name, 20),
        fit(display_id(&s.id), 5),
        fmt_cpu(s.cpu_pct),
        fmt_mem(s.rss_bytes),
        fmt_mem(s.vram_bytes),
        s.process_count,
        s.pane_count,
        fmt_uptime(s.created, now_ms),
        if s.attached { "yes" } else { "no" },
        s.activity.label(),
    )
}

fn session_table_header() -> String {
    format!(
        "{} {} {} {:>6} {:>8} {:>8} {:>5} {:>4} {:>8} {:<5} {}",
        fit("HOST", 12),
        fit("SESSION", 20),
        fit("ID", 5),
        "CPU",
        "RAM",
        "VRAM",
        "PROC",
        "PANE",
        "UPTIME",
        "ATT",
        "STATE"
    )
}

fn gpu_summary(gpu: &GpuState) -> String {
    match gpu {
        GpuState::Disabled => "disabled (--no-gpu)".to_string(),
        GpuState::Unavailable(reason) => format!("N/A ({reason})"),
        GpuState::Ready { devices, .. } if devices.is_empty() => "no devices reported".to_string(),
        GpuState::Ready { devices, .. } => devices
            .iter()
            .map(|d| {
                format!(
                    "[{}] {} util {} vram {}/{} temp {} power {}",
                    d.index,
                    d.name,
                    d.util_pct
                        .map(|v| format!("{v}%"))
                        .unwrap_or_else(|| "N/A".into()),
                    d.mem_used_bytes
                        .map(fmt_bytes_short)
                        .unwrap_or_else(|| "N/A".into()),
                    d.mem_total_bytes
                        .map(fmt_bytes_short)
                        .unwrap_or_else(|| "N/A".into()),
                    d.temp_c
                        .map(|v| format!("{v}C"))
                        .unwrap_or_else(|| "N/A".into()),
                    d.power_w
                        .map(|v| format!("{v:.0}W"))
                        .unwrap_or_else(|| "N/A".into()),
                )
            })
            .collect::<Vec<_>>()
            .join("; "),
    }
}

/// Message for the empty-session case of the one-shot reports.
///
/// A host that never answered (no sample yet) is not an empty workstation;
/// its connection error follows in the warnings.
fn no_sessions_line(snap: &Snapshot) -> String {
    if snap.sample_ts_ms == 0 {
        "No sample received yet.".to_string()
    } else {
        format!(
            "No tmux sessions on {} (socket: {}).",
            snap.host.hostname, snap.host.tmux_socket
        )
    }
}

/// Host summary lines shared by `all` and `tree`.
pub fn host_lines(snap: &Snapshot) -> Vec<String> {
    let h = &snap.host;
    let m = &snap.host_metrics;
    let gb = |kb: u64| fmt_bytes_long(kb * 1024);
    // No sample yet: report the metrics as unavailable instead of zeros.
    let metrics_line = if snap.sample_ts_ms == 0 {
        "HOST CPU N/A - load N/A - RAM N/A - SWAP N/A".to_string()
    } else {
        format!(
            "HOST CPU {} - load {:.2} {:.2} {:.2} - RAM {} used / {} total - SWAP {} / {}",
            m.cpu_pct
                .map(|v| format!("{:.0}%", v / (h.cpu_count.max(1) as f32)))
                .unwrap_or_else(|| "N/A".to_string()),
            m.load1,
            m.load5,
            m.load15,
            gb(m.mem_used_kb),
            gb(m.mem_total_kb),
            gb(m.swap_used_kb),
            gb(m.swap_total_kb),
        )
    };
    let mut lines = vec![
        format!(
            "HOST {} - {} - kernel {} - {} logical CPUs - tmux {} (socket: {})",
            h.hostname,
            if h.os.is_empty() { "Linux" } else { &h.os },
            if h.kernel.is_empty() {
                "unknown"
            } else {
                &h.kernel
            },
            h.cpu_count,
            h.tmux_version.as_deref().unwrap_or("not found"),
            h.tmux_socket,
        ),
        metrics_line,
        format!("GPU: {}", gpu_summary(&snap.gpu)),
    ];
    if snap.hosts.len() > 1 {
        for e in &snap.hosts {
            lines.push(format!(
                "HOST {} - {} - {}",
                e.label,
                e.destination.as_deref().unwrap_or("local"),
                match &e.error {
                    Some(err) => format!("ERROR: {err}"),
                    None => "ok".to_string(),
                }
            ));
        }
    }
    lines
}

fn combined_line(snap: &Snapshot) -> String {
    let c = &snap.combined;
    format!(
        "TMUX WORKLOAD: CPU {:.0}% - RAM {} - VRAM {} - {} processes / {} threads - {} panes in {} sessions",
        c.cpu_pct,
        fmt_bytes_short(c.rss_bytes),
        fmt_bytes_short(c.vram_bytes),
        c.process_count,
        c.thread_count,
        c.pane_count,
        c.session_count
    )
}

/// JSON array of the hosts contained in a snapshot (including errors).
fn hosts_json(snap: &Snapshot) -> Value {
    Value::Array(
        snap.hosts
            .iter()
            .map(|h| {
                json!({
                    "key": h.key,
                    "label": h.label,
                    "destination": h.destination,
                    "error": h.error,
                    "sample_ts_ms": h.sample_ts_ms,
                    "is_remote": h.is_remote,
                })
            })
            .collect(),
    )
}

/// `muxito list`
pub fn print_list(snap: &Snapshot, json_out: bool) {
    if json_out {
        let sessions: Vec<Value> = snap.sessions.iter().map(session_json).collect();
        let payload = json!({
            "kind": "list",
            "host": snap.host.hostname,
            "host_key": snap.host_key,
            "host_label": snap.host_label,
            "is_remote": snap.is_remote,
            "hosts": hosts_json(snap),
            "sample_ts_ms": snap.sample_ts_ms,
            "sessions": sessions,
            "warnings": snap.warnings,
        });
        println!(
            "{}",
            serde_json::to_string_pretty(&payload).unwrap_or_default()
        );
        return;
    }
    if snap.sessions.is_empty() {
        println!("{}", no_sessions_line(snap));
        for w in &snap.warnings {
            println!("warning: {w}");
        }
        return;
    }
    println!("{}", session_table_header());
    for s in &snap.sessions {
        println!("{}", session_line(s, snap.sample_ts_ms));
    }
    println!();
    println!(
        "{} sessions | CPU as % of one logical core | RAM = summed RSS ({NOTE_RSS_ESTIMATE})",
        snap.sessions.len()
    );
    for w in &snap.warnings {
        println!("warning: {w}");
    }
}

/// `muxito all`
pub fn print_all(snap: &Snapshot, json_out: bool) {
    if json_out {
        println!(
            "{}",
            serde_json::to_string_pretty(&snapshot_json(snap)).unwrap_or_default()
        );
        return;
    }
    for line in host_lines(snap) {
        println!("{line}");
    }
    println!();
    println!("{}", combined_line(snap));
    println!();
    if snap.sessions.is_empty() {
        println!("{}", no_sessions_line(snap));
    } else {
        println!("{}", session_table_header());
        for s in &snap.sessions {
            println!("{}", session_line(s, snap.sample_ts_ms));
        }
    }
    println!();
    println!("{NOTE_RSS_ESTIMATE}; processes outside tmux panes are not counted.");
    if snap.excluded_processes > 0 {
        println!(
            "{} process(es) belonged to muxito itself and were excluded from attribution.",
            snap.excluded_processes
        );
    }
    if snap.unattributed_processes > 0 {
        println!(
            "{} of {} processes were not attributable to any pane.",
            snap.unattributed_processes, snap.process_snapshot_count
        );
    }
    for w in &snap.warnings {
        println!("warning: {w}");
    }
}

/// `muxito session <target>`
pub fn print_session(snap: &Snapshot, target: &str, json_out: bool) -> Result<(), String> {
    let s = resolve_session(snap, target)?;
    let panes = snap.panes_of_session(&s.id);
    if json_out {
        let mut v = session_json(s);
        if let Some(obj) = v.as_object_mut() {
            obj.insert(
                "panes".into(),
                json!(panes.iter().map(|p| pane_json(p)).collect::<Vec<_>>()),
            );
            obj.insert(
                "windows".into(),
                json!(snap
                    .windows_of_session(&s.id)
                    .iter()
                    .map(|w| window_json(w))
                    .collect::<Vec<_>>()),
            );
        }
        println!("{}", serde_json::to_string_pretty(&v).unwrap_or_default());
        return Ok(());
    }
    println!(
        "Session {} ({}) on host {}",
        s.name,
        display_id(&s.id),
        s.host_label
    );
    println!(
        "  uptime {}  created {}  attached {}  windows {}  panes {}  processes {}  threads {}",
        fmt_uptime(s.created, snap.sample_ts_ms),
        fmt_clock_utc(s.created.max(0) as u64 * 1000),
        if s.attached { "yes" } else { "no" },
        s.window_count,
        s.pane_count,
        s.process_count,
        s.thread_count
    );
    println!(
        "  CPU {}  RAM {} (RSS estimate)  VRAM {}",
        fmt_cpu(s.cpu_pct),
        fmt_mem(s.rss_bytes),
        fmt_mem(s.vram_bytes)
    );
    println!("  STATE {} - {}", s.activity.label(), s.activity.explain());
    if s.shared_panes > 0 {
        println!("  note: {} pane(s) {NOTE_SHARED_WINDOW}", s.shared_panes);
    }
    println!();
    println!("WINDOWS");
    for w in snap.windows_of_session(&s.id) {
        println!(
            "  {}: {} ({}){} {} panes",
            w.index,
            w.name,
            display_id(&w.id),
            if w.active { " [active]" } else { "" },
            w.pane_count
        );
    }
    println!();
    println!("PANES");
    println!(
        "  {} {} {:>6} {:>8} {:>8} {:>5} STATE",
        fit("PANE", 5),
        fit("CMD", 18),
        "CPU",
        "RAM",
        "VRAM",
        "PROC"
    );
    for p in panes {
        println!(
            "  {} {} {:>6} {:>8} {:>8} {:>5} {}{}{}",
            fit(display_id(&p.id), 5),
            fit(&p.command, 18),
            fmt_cpu(p.cpu_pct),
            fmt_mem(p.rss_bytes),
            fmt_mem(p.vram_bytes),
            p.process_count,
            p.activity.label(),
            if p.active { " [active]" } else { "" },
            if p.shared { " [shared]" } else { "" }
        );
    }
    Ok(())
}

/// `muxito pane <target>`
pub fn print_pane(snap: &Snapshot, target: &str, json_out: bool) -> Result<(), String> {
    let p = resolve_pane(snap, target)?;
    if json_out {
        println!(
            "{}",
            serde_json::to_string_pretty(&pane_json(p)).unwrap_or_default()
        );
        return Ok(());
    }
    let sess = p
        .session_ids
        .first()
        .and_then(|id| snap.session(id))
        .map(|s| format!("{} ({})", s.name, display_id(&s.id)))
        .unwrap_or_else(|| "-".to_string());
    println!(
        "Pane {} on host {} - session {} - window {}",
        display_id(&p.id),
        p.host_label,
        sess,
        display_id(&p.window_id)
    );
    println!(
        "  command {}  pid {}  size {}x{}  path {}",
        p.command,
        p.pid
            .map(|v| v.to_string())
            .unwrap_or_else(|| "N/A".to_string()),
        p.width,
        p.height,
        p.path
    );
    println!(
        "  CPU {}  RAM {} (RSS estimate)  VRAM {}  processes {}  threads {}",
        fmt_cpu(p.cpu_pct),
        fmt_mem(p.rss_bytes),
        fmt_mem(p.vram_bytes),
        p.process_count,
        p.thread_count
    );
    println!("  STATE {} - {}", p.activity.label(), p.activity.explain());
    if p.shared {
        println!(
            "  note: {NOTE_SHARED_WINDOW} (sessions: {})",
            p.session_ids
                .iter()
                .map(|id| display_id(id))
                .collect::<Vec<_>>()
                .join(", ")
        );
    }
    println!();
    println!(
        "PROCESSES ({} shown of {})",
        p.processes.len(),
        p.process_count
    );
    println!(
        "  {:<7} {:<7} {:>6} {:>8} {:>4} {:>8}  NAME",
        "PID", "PPID", "CPU", "RAM", "THR", "VRAM"
    );
    for pr in &p.processes {
        println!(
            "  {:<7} {:<7} {:>6} {:>8} {:>4} {:>8}  {}{}",
            pr.pid,
            pr.ppid,
            fmt_cpu(pr.cpu_pct),
            fmt_mem(Some(pr.rss_bytes)),
            pr.threads,
            fmt_mem(pr.vram_bytes),
            "  ".repeat(pr.depth as usize),
            pr.name
        );
    }
    if p.process_count > p.processes.len() {
        println!(
            "  ... {} more processes not shown (display is bounded)",
            p.process_count - p.processes.len()
        );
    }
    Ok(())
}

/// `muxito tree`
pub fn print_tree(snap: &Snapshot, json_out: bool) {
    if json_out {
        let sessions: Vec<Value> = snap
            .sessions
            .iter()
            .map(|s| {
                let mut v = session_json(s);
                if let Some(obj) = v.as_object_mut() {
                    obj.insert(
                        "panes".into(),
                        json!(snap
                            .panes_of_session(&s.id)
                            .iter()
                            .map(|p| pane_json(p))
                            .collect::<Vec<_>>()),
                    );
                }
                v
            })
            .collect();
        let payload = json!({
            "kind": "tree",
            "host": snap.host.hostname,
            "host_key": snap.host_key,
            "host_label": snap.host_label,
            "is_remote": snap.is_remote,
            "hosts": hosts_json(snap),
            "sample_ts_ms": snap.sample_ts_ms,
            "sessions": sessions,
            "warnings": snap.warnings,
        });
        println!(
            "{}",
            serde_json::to_string_pretty(&payload).unwrap_or_default()
        );
        return;
    }
    for line in host_lines(snap) {
        println!("{line}");
    }
    println!();
    if snap.sessions.is_empty() {
        println!("{}", no_sessions_line(snap));
        return;
    }
    for s in &snap.sessions {
        println!(
            "{} ({}) on {}  cpu {}  ram {}  vram {}  state {}",
            s.name,
            display_id(&s.id),
            s.host_label,
            fmt_cpu(s.cpu_pct),
            fmt_mem(s.rss_bytes),
            fmt_mem(s.vram_bytes),
            s.activity.label()
        );
        for w in snap.windows_of_session(&s.id) {
            println!(
                "  window {}: {} ({}){} {} pane(s)",
                w.index,
                w.name,
                w.id,
                if w.active { " [active]" } else { "" },
                w.pane_count
            );
            for p in snap
                .panes_of_session(&s.id)
                .into_iter()
                .filter(|p| p.window_id == w.id)
            {
                println!(
                    "    pane {}  {}  (pid {})  cpu {}  ram {}  vram {}  state {}{}",
                    display_id(&p.id),
                    p.command,
                    p.pid
                        .map(|v| v.to_string())
                        .unwrap_or_else(|| "N/A".to_string()),
                    fmt_cpu(p.cpu_pct),
                    fmt_mem(p.rss_bytes),
                    fmt_mem(p.vram_bytes),
                    p.activity.label(),
                    if p.active { "  [active]" } else { "" },
                );
                let mut ordered: Vec<&ProcStats> = p.processes.iter().collect();
                ordered.sort_by_key(|pr| (pr.depth, pr.pid));
                for pr in ordered {
                    println!(
                        "      {}{} {}  cpu {}  ram {}  threads {}{}",
                        "  ".repeat(pr.depth as usize),
                        if pr.depth == 0 { "root" } else { "child" },
                        pr.name,
                        fmt_cpu(pr.cpu_pct),
                        fmt_mem(Some(pr.rss_bytes)),
                        pr.threads,
                        pr.vram_bytes
                            .filter(|v| *v > 0)
                            .map(|v| format!("  vram {}", fmt_bytes_short(v)))
                            .unwrap_or_default(),
                    );
                }
                if p.process_count > p.processes.len() {
                    println!(
                        "        ... {} more process(es) not shown",
                        p.process_count - p.processes.len()
                    );
                }
            }
        }
        println!();
    }
}

/// `muxito search <pattern>`: literal, case-insensitive search across the
/// captured output of every pane (bounded by `lines` per pane).
pub fn print_search<F>(
    snap: &Snapshot,
    pattern: &str,
    lines: usize,
    json_out: bool,
    capture: F,
) -> Result<(), String>
where
    F: Fn(&PaneStats) -> Result<String, String>,
{
    if pattern.trim().is_empty() {
        return Err("search pattern must not be empty".to_string());
    }
    const MAX_MATCHES: usize = 200;
    let needle = pattern.to_lowercase();
    let mut matches: Vec<Value> = Vec::new();
    let mut text_lines: Vec<String> = Vec::new();
    let mut panes_scanned = 0usize;
    let mut panes_failed = 0usize;
    let mut truncated = false;
    'outer: for p in &snap.panes {
        panes_scanned += 1;
        let Ok(raw) = capture(p) else {
            panes_failed += 1;
            continue;
        };
        let clean = sanitize_text(&raw, lines.max(1), 240);
        let sess = p
            .session_ids
            .first()
            .and_then(|id| snap.session(id))
            .map(|s| format!("{} ({}) on {}", s.name, display_id(&s.id), s.host_label))
            .unwrap_or_else(|| "-".to_string());
        for (i, line) in clean.iter().enumerate() {
            if line.to_lowercase().contains(&needle) {
                if matches.len() >= MAX_MATCHES {
                    truncated = true;
                    break 'outer;
                }
                let num = i + 1;
                text_lines.push(format!(
                    "{} pane {}:{}: {}",
                    sess,
                    display_id(&p.id),
                    num,
                    line.trim()
                ));
                matches.push(json!({
                    "session": sess,
                    "host": p.host_label,
                    "pane": display_id(&p.id),
                    "line": num,
                    "text": line.trim(),
                }));
            }
        }
    }
    if json_out {
        let payload = json!({
            "kind": "search",
            "pattern": pattern,
            "panes_scanned": panes_scanned,
            "panes_failed": panes_failed,
            "truncated": truncated,
            "matches": matches,
        });
        println!(
            "{}",
            serde_json::to_string_pretty(&payload).unwrap_or_default()
        );
        return Ok(());
    }
    println!(
        "Searched {} pane(s) for \"{}\" (literal, case-insensitive, up to {} captured lines per pane, {} unreadable)",
        panes_scanned, pattern, lines, panes_failed
    );
    for l in &text_lines {
        println!("{l}");
    }
    println!(
        "{} match(es) in {} pane(s){}",
        text_lines.len(),
        panes_scanned.saturating_sub(panes_failed),
        if truncated {
            " (output truncated at 200 matches)"
        } else {
            ""
        }
    );
    Ok(())
}

fn gpu_json(gpu: &GpuState) -> Value {
    match gpu {
        GpuState::Disabled => json!({"state": "disabled"}),
        GpuState::Unavailable(reason) => json!({"state": "unavailable", "reason": reason}),
        GpuState::Ready {
            ts_ms,
            devices,
            processes,
        } => json!({
            "state": "ready",
            "ts_ms": ts_ms,
            "devices": devices.iter().map(|d| json!({
                "index": d.index,
                "name": d.name,
                "util_pct": d.util_pct,
                "mem_used_bytes": d.mem_used_bytes,
                "mem_total_bytes": d.mem_total_bytes,
                "temp_c": d.temp_c,
                "power_w": d.power_w,
            })).collect::<Vec<_>>(),
            "processes": processes.iter().map(|p| json!({
                "pid": p.pid,
                "mem_bytes": p.mem_bytes,
            })).collect::<Vec<_>>(),
        }),
    }
}

fn proc_json(p: &ProcStats) -> Value {
    json!({
        "pid": p.pid,
        "ppid": p.ppid,
        "name": p.name,
        "cpu_pct": p.cpu_pct,
        "rss_bytes": p.rss_bytes,
        "threads": p.threads,
        "vram_bytes": p.vram_bytes,
        "depth": p.depth,
    })
}

/// JSON object for one pane.
pub fn pane_json(p: &PaneStats) -> Value {
    json!({
        "id": p.id,
        "id_raw": display_id(&p.id),
        "host": p.host_label,
        "host_key": p.host_key,
        "window_id": p.window_id,
        "session_ids": p.session_ids,
        "index": p.index,
        "pid": p.pid,
        "command": p.command,
        "title": p.title,
        "path": p.path,
        "active": p.active,
        "dead": p.dead,
        "in_mode": p.in_mode,
        "width": p.width,
        "height": p.height,
        "shared": p.shared,
        "cpu_pct": p.cpu_pct,
        "rss_bytes": p.rss_bytes,
        "vram_bytes": p.vram_bytes,
        "process_count": p.process_count,
        "thread_count": p.thread_count,
        "activity": p.activity.label(),
        "processes": p.processes.iter().map(proc_json).collect::<Vec<_>>(),
    })
}

fn window_json(w: &crate::model::TmuxWindow) -> Value {
    json!({
        "id": w.id,
        "session_id": w.session_id,
        "index": w.index,
        "name": w.name,
        "active": w.active,
        "pane_count": w.pane_count,
    })
}

fn session_json(s: &SessionStats) -> Value {
    json!({
        "id": s.id,
        "id_raw": display_id(&s.id),
        "host": s.host_label,
        "host_key": s.host_key,
        "name": s.name,
        "created": s.created,
        "attached": s.attached,
        "window_count": s.window_count,
        "pane_count": s.pane_count,
        "process_count": s.process_count,
        "thread_count": s.thread_count,
        "shared_panes": s.shared_panes,
        "active_pane": s.active_pane,
        "cpu_pct": s.cpu_pct,
        "rss_bytes": s.rss_bytes,
        "vram_bytes": s.vram_bytes,
        "activity": s.activity.label(),
    })
}

/// Full snapshot as JSON (`muxito all --json`).
pub fn snapshot_json(snap: &Snapshot) -> Value {
    json!({
        "kind": "snapshot",
        "host": {
            "hostname": snap.host.hostname,
            "kernel": snap.host.kernel,
            "os": snap.host.os,
            "cpu_count": snap.host.cpu_count,
            "tmux_version": snap.host.tmux_version,
            "tmux_socket": snap.host.tmux_socket,
        },
        "host_metrics": {
            "ts_ms": snap.host_metrics.ts_ms,
            "cpu_pct": snap.host_metrics.cpu_pct,
            "cpu_per_core": snap.host_metrics.cpu_per_core,
            "load1": snap.host_metrics.load1,
            "load5": snap.host_metrics.load5,
            "load15": snap.host_metrics.load15,
            "mem_total_kb": snap.host_metrics.mem_total_kb,
            "mem_available_kb": snap.host_metrics.mem_available_kb,
            "mem_used_kb": snap.host_metrics.mem_used_kb,
            "swap_total_kb": snap.host_metrics.swap_total_kb,
            "swap_used_kb": snap.host_metrics.swap_used_kb,
        },
        "host_key": snap.host_key,
        "host_label": snap.host_label,
        "is_remote": snap.is_remote,
        "hosts": hosts_json(snap),
        "gpu": gpu_json(&snap.gpu),
        "sample_ts_ms": snap.sample_ts_ms,
        "topology_ts_ms": snap.topology_ts_ms,
        "process_snapshot_count": snap.process_snapshot_count,
        "excluded_processes": snap.excluded_processes,
        "unattributed_processes": snap.unattributed_processes,
        "combined": {
            "cpu_pct": snap.combined.cpu_pct,
            "rss_bytes": snap.combined.rss_bytes,
            "vram_bytes": snap.combined.vram_bytes,
            "process_count": snap.combined.process_count,
            "thread_count": snap.combined.thread_count,
            "pane_count": snap.combined.pane_count,
            "session_count": snap.combined.session_count,
        },
        "sessions": snap.sessions.iter().map(session_json).collect::<Vec<_>>(),
        "panes": snap.panes.iter().map(pane_json).collect::<Vec<_>>(),
        "warnings": snap.warnings,
    })
}
