//! Terminal rendering: header, footer, help overlay and the three views.
//!
//! Rendering is deliberately simple and diff-friendly: no animation, no
//! timers of its own, and nothing is drawn unless the application state
//! changed (see `App::event_loop`).

pub mod grid;
pub mod inspector;
pub mod overview;
pub mod theme;

use ratatui::layout::{Constraint, Layout, Rect};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Borders, Clear, Paragraph};
use ratatui::Frame;

use crate::app::{App, InputMode, View};
use crate::engine::activity::match_error_pattern;
use crate::format::{fmt_age_ms, fmt_bytes_long, fmt_mem, truncate};
use crate::model::GpuState;
use crate::ui::theme as th;

/// Top-level draw: header, active view, footer.
pub fn draw(frame: &mut Frame, app: &mut App) {
    let area = frame.area();
    app.term_size = (area.width, area.height);
    if app.show_help {
        draw_help(frame, area);
        return;
    }
    let compact = area.width < 90 || area.height < 22;
    let header_h: u16 = if compact { 3 } else { 4 };
    let [header, body, footer] = Layout::vertical([
        Constraint::Length(header_h),
        Constraint::Min(4),
        Constraint::Length(1),
    ])
    .areas(area);
    draw_header(frame, app, header, compact);
    match app.view {
        View::Overview => overview::draw(frame, app, body, compact),
        View::Grid => grid::draw(frame, app, body, compact),
        View::Inspector => inspector::draw(frame, app, body, compact),
    }
    draw_footer(frame, app, footer, compact);
}

/// Active tab bar, e.g. `[1] Overview  [2] Grid  [3] Inspect`.
fn tabs(app: &App) -> Vec<Span<'static>> {
    let names = [
        ("1", "Overview", View::Overview),
        ("2", "Grid", View::Grid),
        ("3", "Inspect", View::Inspector),
    ];
    let mut spans = Vec::new();
    for (key, name, view) in names {
        let active = app.view == view;
        let style = if active { th::title() } else { th::dim() };
        let label = if active {
            format!(" [{key}] *{name}*")
        } else {
            format!(" [{key}] {name}")
        };
        spans.push(Span::styled(label, style));
    }
    spans
}

/// Short display name for the monitored host(s) shown in the header.
pub fn host_display(snap: &crate::model::Snapshot) -> String {
    if snap.hosts.len() > 1 {
        format!("{} hosts", snap.hosts.len())
    } else if let Some(h) = snap.hosts.first() {
        h.label.clone()
    } else {
        snap.host.hostname.clone()
    }
}

fn draw_header(frame: &mut Frame, app: &App, area: Rect, compact: bool) {
    let snap = app.snapshot.as_ref();
    let host = snap.map(host_display).unwrap_or_else(|| "host".to_string());
    let have_sample = app.has_sample();
    let age = app.snapshot_age_ms();
    let stale = age
        .map(|a| a > app.settings.interval_ms.saturating_mul(3))
        .unwrap_or(false);
    // No sample yet (0) is not "the epoch": never show an age for it.
    let age_txt = match (snap, age) {
        (None, _) => "waiting for first sample".to_string(),
        (Some(_), None) => "No sample received".to_string(),
        (Some(_), Some(a)) => format!(
            "sample {} ago{}",
            fmt_age_ms(a),
            if stale { " (STALE)" } else { "" }
        ),
    };
    let mut lines: Vec<Line> = Vec::new();

    // Line 1: brand (+ version on wide terminals) + host + tabs + sample age.
    let brand = if compact {
        " MUXITO ".to_string()
    } else {
        format!(" MUXITO {} ", env!("CARGO_PKG_VERSION"))
    };
    let mut l1 = vec![
        Span::styled(brand, th::title()),
        Span::styled(format!("{host} "), th::label()),
    ];
    if let Some(s) = snap {
        if s.hosts.len() <= 1 {
            let info = match (&s.host.tmux_version, s.is_remote) {
                (Some(v), true) => format!("tmux {} · ssh {} ", v, s.host.tmux_socket),
                (Some(v), false) => format!("tmux {} · socket {} ", v, s.host.tmux_socket),
                (None, true) => format!("ssh {} ", s.host.tmux_socket),
                (None, false) => format!("tmux not found · socket {} ", s.host.tmux_socket),
            };
            l1.push(Span::styled(info, th::dim()));
        }
    }
    l1.extend(tabs(app));
    l1.push(Span::raw("  "));
    l1.push(Span::styled(
        age_txt,
        if stale {
            th::warn()
        } else if snap.is_some() && !have_sample {
            th::bad()
        } else {
            th::dim()
        },
    ));
    lines.push(Line::from(l1));

    // Line 2: counts and tmux workload totals, or the connection failure.
    if let Some(s) = snap {
        if !have_sample {
            // Nothing was collected: say so and show the connection error
            // instead of a misleading "0 sessions" line.
            let mut l2 = vec![Span::styled(" No sample received", th::warn())];
            if let Some(err) = s.hosts.iter().find_map(|h| h.error.clone()) {
                let room = (area.width as usize).saturating_sub(28);
                l2.push(Span::styled(
                    format!(" - {}", truncate(&err, room.max(8))),
                    th::bad(),
                ));
            }
            lines.push(Line::from(l2));
        } else {
            let mut l2 = vec![Span::styled(
                format!(
                    " {} sessions | {} panes | {} tmux processes | {} threads",
                    s.sessions.len(),
                    s.panes.len(),
                    s.combined.process_count,
                    s.combined.thread_count
                ),
                th::label(),
            )];
            if !compact {
                l2.push(Span::styled(
                    format!(
                        "  |  tmux CPU {:.0}%  RAM {}  VRAM {}",
                        s.combined.cpu_pct,
                        fmt_mem(Some(s.combined.rss_bytes)),
                        if s.gpu.is_ready() {
                            fmt_mem(Some(s.combined.vram_bytes))
                        } else {
                            "N/A".to_string()
                        }
                    ),
                    th::dim(),
                ));
            }
            lines.push(Line::from(l2));
        }
    } else {
        lines.push(Line::from(Span::styled(
            " connecting to tmux and /proc ...",
            th::dim(),
        )));
    }

    // Without a sample every metric is unknown; do not draw zero gauges.
    if snap.is_some() && !have_sample {
        lines.push(Line::from(Span::styled(
            " HOST CPU N/A  RAM N/A  SWAP N/A  LOAD N/A  GPU N/A",
            th::dim(),
        )));
        frame.render_widget(Paragraph::new(lines), area);
        return;
    }

    // Host gauges (lines 3 and, when not compact, 4).
    if let Some(s) = snap {
        let h = &s.host_metrics;
        let cores = s.host.cpu_count.max(1) as f32;
        let cpu_avg = h.cpu_pct.map(|v| v / cores);
        let mem_pct = if h.mem_total_kb > 0 {
            h.mem_used_kb as f32 / h.mem_total_kb as f32 * 100.0
        } else {
            0.0
        };
        let swap_pct = if h.swap_total_kb > 0 {
            h.swap_used_kb as f32 / h.swap_total_kb as f32 * 100.0
        } else {
            0.0
        };
        let gb = |kb: u64| fmt_bytes_long(kb * 1024);
        let bar_w = if compact { 8 } else { 14 };
        let mut l3 = vec![
            Span::styled(" HOST CPU ", th::dim()),
            Span::styled(
                cpu_avg
                    .map(|v| format!("{v:3.0}%"))
                    .unwrap_or_else(|| "N/A".into()),
                cpu_avg.map(th::usage_style).unwrap_or_else(th::dim),
            ),
            Span::styled(
                format!(" [{}] ", th::bar(cpu_avg.unwrap_or(0.0), bar_w)),
                cpu_avg.map(th::usage_style).unwrap_or_else(th::dim),
            ),
            Span::styled(format!("{}c  RAM ", s.host.cpu_count), th::dim()),
            Span::styled(
                format!("{} / {}", gb(h.mem_used_kb), gb(h.mem_total_kb)),
                th::usage_style(mem_pct),
            ),
            Span::styled(
                format!(" [{}] ", th::bar(mem_pct, bar_w)),
                th::usage_style(mem_pct),
            ),
            Span::styled(
                format!("SWAP {} / {}", gb(h.swap_used_kb), gb(h.swap_total_kb)),
                if swap_pct >= 50.0 {
                    th::warn()
                } else {
                    th::dim()
                },
            ),
        ];
        if compact {
            l3.push(Span::styled(
                format!("  GPU {}", gpu_short(&s.gpu, 24)),
                th::dim(),
            ));
            if let Some(w) = s.warnings.first() {
                l3.push(Span::styled(format!("  ! {}", truncate(w, 28)), th::bad()));
            }
        }
        lines.push(Line::from(l3));

        if !compact {
            let mut l4 = vec![Span::styled(
                format!(
                    " GPU {}",
                    gpu_detail(&s.gpu, area.width.saturating_sub(34) as usize)
                ),
                if s.gpu.is_ready() {
                    th::label()
                } else {
                    th::dim()
                },
            )];
            l4.push(Span::styled(
                format!("  LOAD {:.2} {:.2} {:.2}", h.load1, h.load5, h.load15),
                th::dim(),
            ));
            if let Some(w) = s.warnings.first() {
                l4.push(Span::styled(format!("  ! {}", truncate(w, 40)), th::bad()));
            }
            lines.push(Line::from(l4));
        }
    }

    frame.render_widget(Paragraph::new(lines), area);
}

/// One-line GPU summary for compact layouts.
fn gpu_short(gpu: &GpuState, width: usize) -> String {
    match gpu {
        GpuState::Disabled => "off".to_string(),
        GpuState::Unavailable(_) => "N/A".to_string(),
        GpuState::Ready { devices, .. } => match devices.first() {
            Some(d) => truncate(
                &format!(
                    "{}% vram {}",
                    d.util_pct
                        .map(|v| v.to_string())
                        .unwrap_or_else(|| "N/A".into()),
                    fmt_mem(d.mem_used_bytes)
                ),
                width,
            ),
            None => "no devices".to_string(),
        },
    }
}

/// Multi-device GPU detail (truncated to `width`).
fn gpu_detail(gpu: &GpuState, width: usize) -> String {
    match gpu {
        GpuState::Disabled => "disabled (--no-gpu)".to_string(),
        GpuState::Unavailable(reason) => truncate(&format!("N/A ({reason})"), width),
        GpuState::Ready { devices, .. } => {
            if devices.is_empty() {
                return "no devices reported".to_string();
            }
            let parts: Vec<String> = devices
                .iter()
                .map(|d| {
                    format!(
                        "[{}] {} util {} vram {}/{} temp {}",
                        d.index,
                        truncate(&d.name, 24),
                        d.util_pct
                            .map(|v| format!("{v}%"))
                            .unwrap_or_else(|| "N/A".into()),
                        fmt_mem(d.mem_used_bytes),
                        fmt_mem(d.mem_total_bytes),
                        d.temp_c
                            .map(|v| format!("{v}C"))
                            .unwrap_or_else(|| "N/A".into()),
                    )
                })
                .collect();
            truncate(&parts.join("  "), width)
        }
    }
}

fn keys_hint(app: &App, compact: bool) -> String {
    let long = !compact;
    match app.view {
        View::Overview => {
            if long {
                "[1] Overview [2] Grid [3] Inspect [/] Filter [c] CPU [m] RAM [g] VRAM [n] Name [p] Pin [Space] Freeze [z] Expand [r] Refresh [?] Help [q] Quit".into()
            } else {
                "[1-3] Views [/] Filter [p] Pin [Enter] Inspect [?] Help [q] Quit".into()
            }
        }
        View::Grid => {
            let pages = app.grid_cards().len().div_ceil(app.grid_page_size()).max(1);
            let page = if pages > 1 {
                format!("page {}/{} · ", app.grid_page + 1, pages)
            } else {
                String::new()
            };
            if long {
                format!(
                    "{page}[arrows] Select [Enter] Inspect [p] Pin [Space] Freeze [PgUp/PgDn] Page [ [ ] ] Columns [/] Filter [q] Quit"
                )
            } else {
                format!("{page}[arrows] Select [Enter] Inspect [p] Pin [PgUp/Dn] Page [q] Quit")
            }
        }
        View::Inspector => {
            if long {
                "[up/down] Pane [left/right] Window [/] Search preview [Space] Freeze [z] Expand [Esc] Back [q] Quit".into()
            } else {
                "[up/down] Pane [left/right] Window [/] Search [z] Expand [Esc] Back [q] Quit"
                    .into()
            }
        }
    }
}

fn draw_footer(frame: &mut Frame, app: &App, area: Rect, compact: bool) {
    let line = if let Some(mode) = app.input {
        let prompt = match mode {
            InputMode::Filter => format!("{}█", app.filter_input),
            InputMode::PaneSearch => format!("{}█", app.search_input),
        };
        Line::from(vec![
            Span::styled(
                match mode {
                    InputMode::Filter => " Filter: ",
                    InputMode::PaneSearch => " Search preview: ",
                },
                th::accent(),
            ),
            Span::styled(prompt, th::base()),
            Span::styled("  (Enter apply · Esc cancel)", th::dim()),
        ])
    } else if let Some((msg, _)) = &app.status {
        Line::from(vec![
            Span::raw(" "),
            Span::styled(
                truncate(msg, area.width.saturating_sub(2) as usize),
                th::warn(),
            ),
        ])
    } else if let Some(needle) = &app.pane_search {
        Line::from(vec![
            Span::raw(" searching captured preview for "),
            Span::styled(format!("\"{needle}\""), th::accent()),
            Span::styled("  (Esc clears, / edits)", th::dim()),
        ])
    } else {
        Line::from(Span::styled(
            format!(" {}", keys_hint(app, compact)),
            th::dim(),
        ))
    };
    frame.render_widget(Paragraph::new(line), area);
}

fn draw_help(frame: &mut Frame, area: Rect) {
    let lines = vec![
        Line::from(Span::styled(
            format!(
                " MUXITO {} help - read-only tmux monitoring ",
                env!("CARGO_PKG_VERSION")
            ),
            th::title(),
        )),
        Line::from(""),
        Line::from(Span::styled(" Navigation", th::table_header())),
        Line::from("   up/k down/j     move selection / pane"),
        Line::from("   left/h right/l  grid: move between cards - inspector: previous/next window"),
        Line::from("   PgUp/PgDn       page through sessions / grid pages / jump 8 panes"),
        Line::from("   Enter           open the session inspector for the selected session"),
        Line::from("   1 2 3 Tab       overview - live grid - session inspector - cycle views"),
        Line::from("   Esc             leave expanded preview / return to overview / clear filter"),
        Line::from(""),
        Line::from(Span::styled(" Actions", th::table_header())),
        Line::from("   /               filter sessions (overview, grid) or search the captured preview (inspector)"),
        Line::from("   c m g n         sort by CPU, RAM, VRAM or name (press again to reverse)"),
        Line::from("   p               pin / unpin the selected session (pinned sessions fill the grid)"),
        Line::from("   Space           freeze / resume the preview of the selected pane"),
        Line::from("   z               expand the preview to the full body"),
        Line::from("   [ ]             fewer / more grid columns (1-4)"),
        Line::from("   r               request an immediate sample"),
        Line::from("   ?               this help - q / Ctrl-C quit"),
        Line::from(""),
        Line::from(Span::styled(
            " Activity indicators (heuristics, default thresholds)",
            th::table_header(),
        )),
        Line::from("   ACTIVE         CPU >= 5% of one core, or output changed within 10 s"),
        Line::from("   QUIET          CPU >= 2%, or not quiet long enough to be an idle candidate"),
        Line::from("   IDLE?          CPU < 2% and output unchanged for >= 60 s (not proof of a stall)"),
        Line::from("   POSS.ERROR     an error-like line was observed in captured output within 15 s"),
        Line::from("   PRESSURE       CPU >= 200% (of one core) or summed RSS >= 4 GiB"),
        Line::from("   SILENT HOLDER  summed RSS >= 1 GiB with CPU < 2%"),
        Line::from("   N/A            no usable metrics for that pane/session"),
        Line::from(""),
        Line::from(Span::styled(" Accounting notes", th::table_header())),
        Line::from("   CPU is % of one logical core; a process using 2 cores shows 200%."),
        Line::from("   RAM is summed RSS - an estimate: shared pages may be counted more than once."),
        Line::from("   Costs are attributed through /proc parent chains; reparented or daemonised"),
        Line::from("   processes are reported as unattributed. muxito excludes itself."),
        Line::from("   Terminal previews are bounded captures, not a complete application log."),
        Line::from("   Events are stamped when observed (UTC), not when they historically happened."),
        Line::from(""),
        Line::from(Span::styled(" Press any key to close ", th::dim())),
    ];
    let block = Block::default()
        .borders(Borders::ALL)
        .border_style(th::border_active())
        .title(Span::styled(" Help ", th::title()));
    let inner = block.inner(area);
    frame.render_widget(Clear, area);
    let lines: Vec<Line> = lines.into_iter().take(inner.height as usize).collect();
    frame.render_widget(Paragraph::new(lines).block(block), area);
}

/// Styled panel border with an optional title.
pub fn panel(title: String, active: bool) -> Block<'static> {
    Block::default()
        .borders(Borders::ALL)
        .border_style(if active {
            th::border_active()
        } else {
            th::border()
        })
        .title(Span::styled(
            title,
            if active { th::title() } else { th::dim() },
        ))
}

/// Rendered preview content plus metadata used in panel titles.
pub struct PreviewLines {
    pub lines: Vec<Line<'static>>,
    pub age_ms: Option<u64>,
    pub frozen: bool,
    pub matches: usize,
}

/// Build sanitized, bounded preview lines for a pane.
///
/// Only already-sanitized lines from `App::previews` are used; nothing is
/// re-parsed from the terminal here. The most recent `max_lines` are kept,
/// error-like lines are highlighted, and an optional search filters the lines.
pub fn preview_lines(
    app: &App,
    pane_id: &str,
    width: usize,
    max_lines: usize,
    search: Option<&str>,
) -> PreviewLines {
    let frozen = app.frozen_pane.as_deref() == Some(pane_id);
    let entry = app.previews.get(pane_id);
    let age_ms = entry.map(|e| crate::model::now_ms().saturating_sub(e.ts_ms));
    let Some(e) = entry else {
        return PreviewLines {
            lines: vec![Line::from(Span::styled(
                " capturing preview ...",
                th::dim(),
            ))],
            age_ms: None,
            frozen,
            matches: 0,
        };
    };
    if let Some(err) = &e.error {
        return PreviewLines {
            lines: vec![Line::from(Span::styled(
                format!(
                    " preview unavailable: {}",
                    truncate(err, width.saturating_sub(24))
                ),
                th::bad(),
            ))],
            age_ms,
            frozen,
            matches: 0,
        };
    }
    let needle = search.map(|s| s.to_lowercase());
    let filtered: Vec<(usize, &String)> = e
        .lines
        .iter()
        .enumerate()
        .filter(|(_, l)| match &needle {
            Some(n) => l.to_lowercase().contains(n),
            None => true,
        })
        .collect();
    let matches = if needle.is_some() { filtered.len() } else { 0 };
    let start = filtered.len().saturating_sub(max_lines);
    let mut out: Vec<Line<'static>> = Vec::with_capacity(filtered.len() - start + 1);
    for (i, line) in &filtered[start..] {
        let text = if needle.is_some() {
            format!("{:>4} {}", i + 1, line)
        } else {
            (*line).clone()
        };
        let style = if match_error_pattern(line).is_some() {
            th::bad()
        } else if needle.is_some() {
            th::warn()
        } else {
            th::base()
        };
        out.push(Line::from(Span::styled(truncate(&text, width), style)));
    }
    if out.is_empty() {
        let msg = if needle.is_some() {
            " no line of the captured output matches the search"
        } else {
            " (no output captured)"
        };
        out.push(Line::from(Span::styled(msg.to_string(), th::dim())));
    }
    PreviewLines {
        lines: out,
        age_ms,
        frozen,
        matches,
    }
}

/// Pad lines at the top so a terminal-like preview is bottom-aligned.
pub fn pad_top(lines: Vec<Line<'static>>, height: usize) -> Vec<Line<'static>> {
    if lines.len() >= height {
        return lines;
    }
    let mut out: Vec<Line<'static>> = Vec::new();
    for _ in 0..(height - lines.len()) {
        out.push(Line::from(""));
    }
    out.extend(lines);
    out
}

/// Title suffix for previews: capture age, staleness and frozen state.
pub fn preview_age_suffix(pv: &PreviewLines, app: &App) -> String {
    let mut s = String::new();
    match pv.age_ms {
        Some(age) => {
            let stale = age > app.settings.preview_interval_ms.max(500) * 6;
            s.push_str(&format!(
                " · {}{}",
                fmt_age_ms(age),
                if stale { " (stale)" } else { "" }
            ));
        }
        None => s.push_str(" · no capture yet"),
    }
    if pv.frozen {
        s.push_str(" · FROZEN");
    }
    s
}

/// Full-body preview (when `z` expands the preview).
pub fn draw_expanded(frame: &mut Frame, app: &App, area: Rect) {
    let Some(pane) = app.preview_pane() else {
        return;
    };
    let inner_w = area.width.saturating_sub(2) as usize;
    let inner_h = area.height.saturating_sub(2) as usize;
    let search = app.pane_search.as_deref();
    let pv = preview_lines(app, &pane.id, inner_w, inner_h, search);
    let mut title = String::from(" PREVIEW (expanded) ");
    if let Some(s) = app
        .selected_session
        .as_ref()
        .and_then(|sid| app.snapshot.as_ref()?.session(sid))
    {
        title.push_str(&format!("{} ", truncate(&s.name, 20)));
    }
    title.push_str(&format!(
        "{} · {} · {}",
        pane.id,
        truncate(&pane.command, 24),
        pane.activity.label()
    ));
    title.push_str(&preview_age_suffix(&pv, app));
    if let Some(n) = search {
        title.push_str(&format!(
            " · search \"{}\": {} match(es)",
            truncate(n, 20),
            pv.matches
        ));
    }
    let block = panel(
        truncate(&title, area.width.saturating_sub(2) as usize),
        true,
    );
    let lines = if search.is_some() {
        pv.lines
    } else {
        pad_top(pv.lines, inner_h)
    };
    frame.render_widget(Paragraph::new(lines).block(block), area);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::{HostLink, PreviewDone, PreviewJob};
    use crate::cli::Settings;
    use crate::engine::activity::Thresholds;
    use crate::model::{HostEntry, Snapshot};
    use ratatui::backend::TestBackend;
    use ratatui::Terminal;
    use std::sync::atomic::AtomicBool;
    use std::sync::{mpsc, Arc};

    const FAILURE: &str = "ssh connection to u@hpc failed: ssh connection to u@hpc closed \
                           (exit status 255): u@hpc: Permission denied (password,publickey).";

    fn settings() -> Settings {
        Settings {
            socket: None,
            targets: vec![crate::cli::HostTarget::Local],
            interval_ms: 1000,
            topology_interval_ms: 5000,
            gpu_interval_ms: 2000,
            preview_interval_ms: 500,
            preview_lines: 200,
            enable_gpu: false,
            json: false,
            thresholds: Thresholds::default(),
        }
    }

    fn app_with(snap: Snapshot) -> App {
        let (_tx_snap, rx_snap) = mpsc::sync_channel::<Snapshot>(1);
        let (tx_prev, _rx_prev) = mpsc::sync_channel::<PreviewJob>(2);
        let (_tx_done, rx_done) = mpsc::channel::<PreviewDone>();
        let link = HostLink {
            key: "hpc".into(),
            rx_snapshot: rx_snap,
            refresh: Arc::new(AtomicBool::new(false)),
            tx_preview: tx_prev,
        };
        let mut app = App::new(settings(), vec![link], rx_done);
        app.ingest_host_snapshot(0, snap);
        app
    }

    /// A remote host that never answered: error set, no sample timestamp.
    fn failed_remote() -> Snapshot {
        Snapshot {
            host_key: "hpc".into(),
            host_label: "hpc".into(),
            is_remote: true,
            hosts: vec![HostEntry {
                key: "hpc".into(),
                label: "hpc".into(),
                destination: Some("u@hpc:22".into()),
                error: Some(FAILURE.into()),
                sample_ts_ms: 0,
                is_remote: true,
            }],
            warnings: vec![format!("hpc: {FAILURE}")],
            sample_ts_ms: 0,
            ..Snapshot::default()
        }
    }

    /// A host that answered but runs no tmux sessions.
    fn connected_without_sessions() -> Snapshot {
        let now = crate::model::now_ms();
        Snapshot {
            host_key: "hpc".into(),
            host_label: "hpc".into(),
            is_remote: true,
            hosts: vec![HostEntry {
                key: "hpc".into(),
                label: "hpc".into(),
                destination: Some("u@hpc:22".into()),
                error: None,
                sample_ts_ms: now,
                is_remote: true,
            }],
            sample_ts_ms: now,
            ..Snapshot::default()
        }
    }

    fn render(app: &mut App) -> String {
        let backend = TestBackend::new(120, 32);
        let mut terminal = Terminal::new(backend).unwrap();
        terminal.draw(|frame| draw(frame, app)).unwrap();
        let buffer = terminal.backend().buffer();
        let mut out = String::new();
        for y in 0..buffer.area.height {
            for x in 0..buffer.area.width {
                out.push_str(buffer.cell((x, y)).map(|c| c.symbol()).unwrap_or(" "));
            }
            out.push('\n');
        }
        out
    }

    #[test]
    fn a_failed_connection_is_reported_as_no_sample_without_an_epoch_age() {
        let mut app = app_with(failed_remote());
        assert!(!app.has_sample());
        assert_eq!(
            app.snapshot_age_ms(),
            None,
            "no sample must not be aged from the Unix epoch"
        );
        let screen = render(&mut app);
        assert!(screen.contains("No sample received"), "{screen}");
        assert!(screen.contains("Permission denied"), "{screen}");
        assert!(
            screen.contains("HOST CPU N/A") && screen.contains("GPU N/A"),
            "metrics must be unavailable, not zero: {screen}"
        );
        assert!(
            !screen.contains("0 sessions"),
            "a failed connection is not an empty host: {screen}"
        );
        assert!(
            !screen.contains(" ago"),
            "no age may be computed without a sample: {screen}"
        );
        assert!(
            !screen.contains("no tmux sessions"),
            "a failure must not read like an empty workstation: {screen}"
        );
    }

    #[test]
    fn a_connected_host_without_sessions_is_not_reported_as_a_failure() {
        let mut app = app_with(connected_without_sessions());
        assert!(app.has_sample());
        assert!(app.snapshot_age_ms().is_some());
        assert_eq!(app.connection_error(), None);
        let screen = render(&mut app);
        assert!(screen.contains("no tmux sessions found on hpc"), "{screen}");
        assert!(!screen.contains("No sample received"), "{screen}");
        assert!(screen.contains("0 sessions"), "{screen}");
    }

    #[test]
    fn grid_and_inspector_explain_that_no_sample_arrived() {
        let mut app = app_with(failed_remote());
        app.view = View::Grid;
        let screen = render(&mut app);
        assert!(screen.contains("No sample received"), "{screen}");
        assert!(screen.contains("Permission denied"), "{screen}");
        assert!(!screen.contains("No sessions to display"), "{screen}");

        app.view = View::Inspector;
        let screen = render(&mut app);
        assert!(screen.contains("No sample received"), "{screen}");
        assert!(screen.contains("Permission denied"), "{screen}");
    }
}
