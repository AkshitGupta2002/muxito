//! View 1: Overview — a scrollable, sortable, filterable session table plus a
//! preview of the selected session's active pane.

use ratatui::layout::{Constraint, Layout, Rect};
use ratatui::text::{Line, Span};
use ratatui::widgets::Paragraph;
use ratatui::Frame;

use crate::app::App;
use crate::format::{fit, fmt_cpu, fmt_mem, fmt_uptime, truncate};
use crate::model::{display_id, Activity, SessionStats};
use crate::ui::theme as th;
use crate::ui::{draw_expanded, pad_top, panel, preview_age_suffix, preview_lines};

const STATE_W: usize = 13;
const HOST_W: usize = 12;

pub fn draw(frame: &mut Frame, app: &mut App, area: Rect, compact: bool) {
    if app.expanded {
        draw_expanded(frame, app, area);
        return;
    }
    let show_preview = app.preview_pane().is_some() && area.height >= 14;
    if show_preview {
        let preview_h = ((area.height as f32) * 0.28).round().clamp(6.0, 14.0) as u16;
        let [table_area, preview_area] =
            Layout::vertical([Constraint::Min(5), Constraint::Length(preview_h)]).areas(area);
        draw_table(frame, app, table_area, compact);
        draw_selected_preview(frame, app, preview_area);
    } else {
        draw_table(frame, app, area, compact);
    }
}

/// Width available for the session name column.
fn name_width(width: usize, compact: bool, multi: bool) -> usize {
    let fixed = if compact {
        6 + 8 + 8 + STATE_W + 4
    } else {
        5 + 6 + 8 + 8 + 5 + 4 + 8 + 5 + STATE_W + 9
    };
    let fixed = fixed + if multi { HOST_W + 1 } else { 0 };
    width.saturating_sub(fixed).max(8)
}

/// HOST cell text: host label, flagged with `!` when the host has an error or
/// is stale.
fn host_cell(app: &App, s: &SessionStats) -> String {
    let label = truncate(&s.host_label, HOST_W.saturating_sub(1));
    if app.host_issue(&s.host_key).is_some() {
        fit(&format!("{label}!"), HOST_W)
    } else {
        fit(&label, HOST_W)
    }
}

fn state_span(a: Activity, selected: bool) -> Span<'static> {
    Span::styled(
        fit(a.label(), STATE_W),
        if selected {
            th::selected_row()
        } else {
            th::activity_style(a)
        },
    )
}

fn header_line(width: usize, compact: bool, multi: bool) -> Line<'static> {
    let nw = name_width(width, compact, multi);
    let host = if multi {
        format!("{} ", fit("HOST", HOST_W))
    } else {
        String::new()
    };
    let text = if compact {
        format!(
            "{host}{} {:>6} {:>8} {:>8} {}",
            fit("SESSION", nw),
            "CPU",
            "RAM",
            "VRAM",
            fit("STATE", STATE_W)
        )
    } else {
        format!(
            "{host}{} {} {:>6} {:>8} {:>8} {:>5} {:>4} {:>8} {:<5} {}",
            fit("SESSION", nw),
            fit("ID", 5),
            "CPU",
            "RAM",
            "VRAM",
            "PROC",
            "PANE",
            "UPTIME",
            "ATT",
            fit("STATE", STATE_W)
        )
    };
    Line::from(Span::styled(text, th::table_header()))
}

fn row_line(
    app: &App,
    s: &SessionStats,
    selected: bool,
    width: usize,
    compact: bool,
    multi: bool,
) -> Line<'static> {
    let nw = name_width(width, compact, multi);
    let host = if multi {
        format!("{} ", host_cell(app, s))
    } else {
        String::new()
    };
    let name = if app.is_pinned(&s.id) {
        format!("★ {}", s.name)
    } else {
        s.name.clone()
    };
    // A leading `~` marks sessions whose panes belong to a shared window.
    let ram = match s.rss_bytes {
        Some(_) if s.shared_panes > 0 => format!("~{}", fmt_mem(s.rss_bytes)),
        _ => fmt_mem(s.rss_bytes),
    };
    let uptime = fmt_uptime(
        s.created,
        app.snapshot.as_ref().map(|x| x.sample_ts_ms).unwrap_or(0),
    );
    let prefix = if compact {
        format!(
            "{host}{} {:>6} {:>8} {:>8} ",
            fit(&name, nw),
            fmt_cpu(s.cpu_pct),
            ram,
            fmt_mem(s.vram_bytes)
        )
    } else {
        format!(
            "{host}{} {} {:>6} {:>8} {:>8} {:>5} {:>4} {:>8} {:<5} ",
            fit(&name, nw),
            fit(display_id(&s.id), 5),
            fmt_cpu(s.cpu_pct),
            ram,
            fmt_mem(s.vram_bytes),
            s.process_count,
            s.pane_count,
            fit(&uptime, 8),
            if s.attached { "yes" } else { "no" }
        )
    };
    let base = if selected {
        th::selected_row()
    } else {
        th::base()
    };
    Line::from(vec![
        Span::styled(prefix, base),
        state_span(s.activity, selected),
    ])
}

fn draw_table(frame: &mut Frame, app: &mut App, area: Rect, compact: bool) {
    let ids = app.visible_session_ids();
    let total = app.snapshot.as_ref().map(|s| s.sessions.len()).unwrap_or(0);
    let inner_w = area.width.saturating_sub(2) as usize;
    let inner_h = area.height.saturating_sub(2) as usize;
    let sel_idx = app
        .selected_session
        .as_ref()
        .and_then(|s| ids.iter().position(|i| i == s))
        .unwrap_or(0);
    app.overview_page_rows = inner_h.saturating_sub(1).max(1);
    let rows = app.overview_page_rows;
    let mut off = app.overview_scroll;
    if ids.is_empty() {
        off = 0;
    } else {
        if sel_idx < off {
            off = sel_idx;
        }
        if sel_idx >= off + rows {
            off = sel_idx + 1 - rows;
        }
        off = off.min(ids.len().saturating_sub(rows));
    }
    app.overview_scroll = off;

    let first = if ids.is_empty() { 0 } else { off + 1 };
    let last = (off + rows).min(ids.len());
    let filter_txt = if app.filter.is_empty() {
        "-".to_string()
    } else {
        format!("'{}'", truncate(&app.filter, 18))
    };
    let have_sample = app.has_sample();
    let title = if have_sample {
        format!(
            " SESSIONS {}-{} of {} ({} total) · sort {}{} · filter {} · pinned {} ",
            first,
            last,
            ids.len(),
            total,
            app.sort.label(),
            if app.sort_desc { "↓" } else { "↑" },
            filter_txt,
            app.pinned.len()
        )
    } else {
        // No sample: there is no session count to show, only the failure.
        format!(
            " SESSIONS · no sample received · sort {}{} · filter {} · pinned {} ",
            app.sort.label(),
            if app.sort_desc { "↓" } else { "↑" },
            filter_txt,
            app.pinned.len()
        )
    };

    let multi = app.is_multi_host();
    let mut lines: Vec<Line> = Vec::with_capacity(rows + 2);
    lines.push(header_line(inner_w, compact, multi));
    if ids.is_empty() {
        if !have_sample {
            // A failed connection is not "no tmux sessions": show the state and
            // the host error instead.
            lines.push(Line::from(Span::styled(" No sample received", th::warn())));
            let detail = match app.connection_error() {
                Some(err) => format!(" {}", truncate(&err, inner_w.saturating_sub(1))),
                None => " waiting for the first sample from this host".to_string(),
            };
            lines.push(Line::from(Span::styled(detail, th::bad())));
        } else {
            let msg = if total == 0 {
                connected_empty_message(app)
            } else {
                " no sessions match the filter (press Esc to clear it)".to_string()
            };
            lines.push(Line::from(Span::styled(msg, th::dim())));
        }
    } else if let Some(snap) = &app.snapshot {
        for (i, id) in ids.iter().enumerate().skip(off).take(rows) {
            if let Some(s) = snap.session(id) {
                lines.push(row_line(app, s, i == sel_idx, inner_w, compact, multi));
            }
        }
    }
    let block = panel(truncate(&title, inner_w), false);
    frame.render_widget(Paragraph::new(lines).block(block), area);
}

/// Message for a host that answered but runs no tmux sessions.
///
/// Kept separate from the "no sample received" state: a reachable workstation
/// without sessions is a different situation from an unreachable one.
fn connected_empty_message(app: &App) -> String {
    let snap = app.snapshot.as_ref();
    if app.is_multi_host() {
        return " no tmux sessions on the monitored hosts - start one with `tmux new -s work`"
            .to_string();
    }
    let is_remote = snap.map(|s| s.is_remote).unwrap_or(false);
    if is_remote {
        let label = snap
            .map(|s| s.host_label.clone())
            .filter(|l| !l.is_empty())
            .unwrap_or_else(|| "the remote host".to_string());
        format!(" no tmux sessions found on {label} - start one there with `tmux new -s work`")
    } else {
        " no tmux sessions found - start one with `tmux new -s work`, or pass --socket".to_string()
    }
}

fn draw_selected_preview(frame: &mut Frame, app: &App, area: Rect) {
    let Some(snap) = app.snapshot.as_ref() else {
        return;
    };
    let Some(sid) = &app.selected_session else {
        return;
    };
    let Some(sess) = snap.session(sid) else {
        return;
    };
    let Some(pane) = snap.active_pane_of_session(sid) else {
        return;
    };
    let inner_w = area.width.saturating_sub(2) as usize;
    let inner_h = area.height.saturating_sub(2) as usize;
    let pv = preview_lines(app, &pane.id, inner_w, inner_h, None);
    let title = format!(
        " PREVIEW {} · {} {} · {} · {}{}",
        truncate(&sess.name, 16),
        pane.id,
        truncate(&pane.command, 18),
        fmt_cpu(pane.cpu_pct),
        pane.activity.label(),
        preview_age_suffix(&pv, app),
    );
    let block = panel(truncate(&title, inner_w), false);
    let lines = pad_top(pv.lines, inner_h);
    frame.render_widget(Paragraph::new(lines).block(block), area);
}
