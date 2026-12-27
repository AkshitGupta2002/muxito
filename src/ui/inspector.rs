//! View 3: Session Inspector — session metadata, window/pane hierarchy,
//! process hierarchy, bounded resource history, event timeline and the
//! selected pane's preview. Panes can be switched without attaching.

use ratatui::layout::{Constraint, Layout, Rect};
use ratatui::text::{Line, Span};
use ratatui::widgets::Paragraph;
use ratatui::Frame;

use crate::app::App;
use crate::format::{fmt_age_ms, fmt_clock_utc, fmt_cpu, fmt_mem, fmt_uptime, truncate};
use crate::model::{display_id, PaneStats, SessionStats};
use crate::ui::theme as th;
use crate::ui::{draw_expanded, pad_top, panel, preview_age_suffix, preview_lines};

pub fn draw(frame: &mut Frame, app: &App, area: Rect, compact: bool) {
    if app.expanded {
        draw_expanded(frame, app, area);
        return;
    }
    let Some(snap) = app.snapshot.as_ref() else {
        return;
    };
    let Some(sid) = app.selected_session.clone() else {
        // Nothing to inspect: say whether the host answered or not, instead of
        // leaving the view blank.
        let mut lines = vec![
            Line::from(Span::styled(" Inspector", th::title())),
            Line::from(""),
        ];
        if app.has_sample() {
            lines.push(Line::from(Span::styled(
                " No session selected - choose one in the Overview.",
                th::dim(),
            )));
        } else {
            lines.push(Line::from(Span::styled(" No sample received", th::warn())));
            if let Some(err) = app.connection_error() {
                lines.push(Line::from(Span::styled(
                    format!(" {}", truncate(&err, area.width.saturating_sub(2) as usize)),
                    th::bad(),
                )));
            }
        }
        frame.render_widget(Paragraph::new(lines), area);
        return;
    };
    let Some(sess) = snap.session(&sid) else {
        return;
    };
    let panes = snap.panes_of_session(&sid);
    let selected_pane = app.current_pane();

    let wide = area.width >= 110 && area.height >= 24 && !compact;
    if wide {
        let left_w = ((area.width as usize) * 42 / 100).clamp(44, 72) as u16;
        let [left, right] =
            Layout::horizontal([Constraint::Length(left_w), Constraint::Min(40)]).areas(area);
        let info_h = (left.height / 3).clamp(4, 9);
        let panes_h = (left.height / 3).clamp(3, 7);
        let hist_h = (left.height / 3).clamp(3, 11);
        let [info_area, panes_area, proc_area, hist_area] = Layout::vertical([
            Constraint::Length(info_h),
            Constraint::Length(panes_h),
            Constraint::Min(3),
            Constraint::Length(hist_h),
        ])
        .areas(left);

        draw_info(frame, app, sess, info_area);
        draw_pane_list(frame, app, &sid, &panes, panes_area);
        draw_processes(frame, selected_pane, proc_area);
        draw_history(frame, app, sess, hist_area);
        draw_preview_block(frame, app, selected_pane, right);
    } else {
        let top_h = ((area.height as usize) * 5 / 10).clamp(6, 16) as u16;
        let [top, bottom] =
            Layout::vertical([Constraint::Length(top_h), Constraint::Min(4)]).areas(area);
        let info_h = (top.height / 2).clamp(3, 5);
        let [info_area, panes_area] =
            Layout::vertical([Constraint::Length(info_h), Constraint::Min(2)]).areas(top);
        draw_info(frame, app, sess, info_area);
        draw_pane_list(frame, app, &sid, &panes, panes_area);
        draw_preview_block(frame, app, selected_pane, bottom);
    }
}

fn draw_info(frame: &mut Frame, app: &App, sess: &SessionStats, area: Rect) {
    let width = area.width.saturating_sub(2) as usize;
    let pinned = if app.is_pinned(&sess.id) {
        " ★ pinned"
    } else {
        ""
    };
    let mut lines: Vec<Line<'static>> = Vec::new();
    lines.push(Line::from(vec![
        Span::styled(
            format!(
                " {} ({}){}",
                truncate(&sess.name, 24),
                display_id(&sess.id),
                pinned
            ),
            th::title(),
        ),
        Span::raw("  "),
        Span::styled(sess.activity.label(), th::activity_style(sess.activity)),
    ]));
    lines.push(Line::from(Span::styled(
        format!(
            " uptime {} · created {} · attached {} · windows {} · panes {}",
            fmt_uptime(
                sess.created,
                app.snapshot.as_ref().map(|s| s.sample_ts_ms).unwrap_or(0)
            ),
            fmt_clock_utc(sess.created.max(0) as u64 * 1000),
            if sess.attached { "yes" } else { "no" },
            sess.window_count,
            sess.pane_count
        ),
        th::dim(),
    )));
    lines.push(Line::from(vec![
        Span::styled(" CPU ", th::dim()),
        Span::styled(fmt_cpu(sess.cpu_pct), th::base()),
        Span::styled("  RAM ", th::dim()),
        Span::styled(fmt_mem(sess.rss_bytes), th::base()),
        Span::styled(" (RSS est.)  VRAM ", th::dim()),
        Span::styled(fmt_mem(sess.vram_bytes), th::base()),
        Span::styled("  procs ", th::dim()),
        Span::styled(format!("{}", sess.process_count), th::base()),
        Span::styled("  threads ", th::dim()),
        Span::styled(format!("{}", sess.thread_count), th::base()),
    ]));
    lines.push(Line::from(Span::styled(
        format!(
            " heuristic: {}",
            truncate(sess.activity.explain(), width.saturating_sub(12))
        ),
        th::dim(),
    )));
    if sess.shared_panes > 0 {
        lines.push(Line::from(Span::styled(
            format!(
                " note: {} of {} panes belong to a window shared with another session",
                sess.shared_panes, sess.pane_count
            ),
            th::warn(),
        )));
    }
    let host_part = if app.is_multi_host() {
        format!(" on {}", sess.host_label)
    } else {
        String::new()
    };
    let title = format!(
        " SESSION {} ({}){} ",
        truncate(&sess.name, 20),
        display_id(&sess.id),
        host_part
    );
    frame.render_widget(
        Paragraph::new(lines).block(panel(truncate(&title, width + 2), false)),
        area,
    );
}

fn draw_pane_list(
    frame: &mut Frame,
    app: &App,
    session_id: &str,
    panes: &[&PaneStats],
    area: Rect,
) {
    let Some(snap) = app.snapshot.as_ref() else {
        return;
    };
    let width = area.width.saturating_sub(2) as usize;
    let inner_h = area.height.saturating_sub(2) as usize;
    let mut lines: Vec<Line<'static>> = Vec::new();
    let windows = snap.windows_of_session(session_id);
    for w in windows.iter().take(inner_h.saturating_sub(2)) {
        lines.push(Line::from(Span::styled(
            format!(
                " window {}: {} ({}){} {} pane(s)",
                w.index,
                truncate(&w.name, 20),
                display_id(&w.id),
                if w.active { " [active]" } else { "" },
                w.pane_count
            ),
            th::dim(),
        )));
    }
    let sel_id = app.selected_pane.as_deref();
    let selected_idx = panes
        .iter()
        .position(|p| Some(p.id.as_str()) == sel_id)
        .unwrap_or(0);
    let room = inner_h.saturating_sub(lines.len() + 1).max(1);
    let start = if selected_idx >= room {
        selected_idx + 1 - room
    } else {
        0
    };
    for (i, p) in panes.iter().enumerate().skip(start).take(room) {
        let selected = i == selected_idx;
        let marker = if selected { "▶" } else { " " };
        let text = format!(
            "{} {} {}  cpu {:>5}  ram {:>8}  vram {:>8}  {}{}{}",
            marker,
            truncate(display_id(&p.id), 4),
            truncate(&p.command, 14),
            fmt_cpu(p.cpu_pct),
            fmt_mem(p.rss_bytes),
            fmt_mem(p.vram_bytes),
            p.activity.label(),
            if p.active { " [active]" } else { "" },
            if p.shared { " [shared]" } else { "" },
        );
        let style = if selected {
            th::selected_row()
        } else {
            th::base()
        };
        lines.push(Line::from(Span::styled(truncate(&text, width), style)));
    }
    frame.render_widget(
        Paragraph::new(lines).block(panel(" WINDOWS / PANES ".to_string(), false)),
        area,
    );
}

fn draw_processes(frame: &mut Frame, pane: Option<&PaneStats>, area: Rect) {
    let width = area.width.saturating_sub(2) as usize;
    let inner_h = area.height.saturating_sub(2) as usize;
    let mut lines: Vec<Line<'static>> = Vec::new();
    match pane {
        None => lines.push(Line::from(Span::styled(
            " no pane selected (the session has no panes or no metrics yet)",
            th::dim(),
        ))),
        Some(p) => {
            lines.push(Line::from(Span::styled(
                format!(
                    " {} · {} · {} shown of {} process(es) · {} threads",
                    p.id,
                    truncate(&p.command, 18),
                    p.processes.len(),
                    p.process_count,
                    p.thread_count
                ),
                th::dim(),
            )));
            if p.processes.is_empty() {
                lines.push(Line::from(Span::styled(
                    if p.pid.is_none() {
                        " pane has no root PID (dead pane or unavailable metrics)"
                    } else {
                        " no attributed processes in the last sample"
                    },
                    th::dim(),
                )));
            }
            // Show the hierarchy root-first: depth order, then PID. (The
            // stored list is capped and sorted by CPU/RSS for the flat views.)
            let mut ordered: Vec<&crate::model::ProcStats> = p.processes.iter().collect();
            ordered.sort_by_key(|pr| (pr.depth, pr.pid));
            for pr in ordered.into_iter().take(inner_h.saturating_sub(1)) {
                let indent = if pr.depth == 0 {
                    String::new()
                } else {
                    format!("{}└ ", "  ".repeat((pr.depth as usize).saturating_sub(1)))
                };
                let text = format!(
                    " {} {}{}{}  cpu {}  ram {}{}",
                    pr.pid,
                    indent,
                    truncate(&pr.name, 18),
                    if pr.threads > 1 {
                        format!(" [{}t]", pr.threads)
                    } else {
                        String::new()
                    },
                    fmt_cpu(pr.cpu_pct),
                    fmt_mem(Some(pr.rss_bytes)),
                    pr.vram_bytes
                        .filter(|v| *v > 0)
                        .map(|v| format!("  vram {}", fmt_mem(Some(v))))
                        .unwrap_or_default()
                );
                lines.push(Line::from(Span::styled(truncate(&text, width), th::base())));
            }
            if p.process_count > p.processes.len() {
                lines.push(Line::from(Span::styled(
                    format!(
                        " ... {} more process(es) not kept (display is bounded)",
                        p.process_count - p.processes.len()
                    ),
                    th::dim(),
                )));
            }
        }
    }
    frame.render_widget(
        Paragraph::new(lines).block(panel(" PROCESS HIERARCHY ".to_string(), false)),
        area,
    );
}

fn draw_history(frame: &mut Frame, app: &App, sess: &SessionStats, area: Rect) {
    let width = area.width.saturating_sub(2) as usize;
    let inner_h = area.height.saturating_sub(2) as usize;
    let mut lines: Vec<Line<'static>> = Vec::new();
    match app.history.get(&sess.id) {
        Some(h) if !h.is_empty() => {
            let spark_w = width.saturating_sub(10).clamp(8, 48);
            let newest = h
                .samples
                .back()
                .map(|s| crate::model::now_ms().saturating_sub(s.ts_ms))
                .unwrap_or(0);
            lines.push(Line::from(Span::styled(
                format!(" {} samples · newest {} ago", h.len(), fmt_age_ms(newest)),
                th::dim(),
            )));
            lines.push(Line::from(vec![
                Span::styled(" CPU ", th::dim()),
                Span::styled(h.cpu_sparkline(spark_w), th::good()),
            ]));
            lines.push(Line::from(vec![
                Span::styled(" RAM ", th::dim()),
                Span::styled(h.rss_sparkline(spark_w), th::accent()),
            ]));
            if sess.vram_bytes.is_some() {
                lines.push(Line::from(vec![
                    Span::styled(" VRAM ", th::dim()),
                    Span::styled(h.vram_sparkline(spark_w), th::label()),
                ]));
            }
        }
        _ => lines.push(Line::from(Span::styled(
            " collecting history ...",
            th::dim(),
        ))),
    }
    let remaining = inner_h.saturating_sub(lines.len() + 1);
    if remaining > 0 {
        lines.push(Line::from(Span::styled(
            " observed events (UTC, newest first; heuristics, not a log)",
            th::dim(),
        )));
        let events = app.events.events_for_session(&sess.id, remaining);
        if events.is_empty() {
            lines.push(Line::from(Span::styled(" (none yet)", th::dim())));
        }
        for e in events {
            let text = format!(
                " {} {:<14} {}",
                fmt_clock_utc(e.ts_ms),
                truncate(e.kind.label(), 14),
                e.message
            );
            lines.push(Line::from(Span::styled(truncate(&text, width), th::base())));
        }
    }
    frame.render_widget(
        Paragraph::new(lines).block(panel(" HISTORY / TIMELINE ".to_string(), false)),
        area,
    );
}

fn draw_preview_block(frame: &mut Frame, app: &App, pane: Option<&PaneStats>, area: Rect) {
    let inner_w = area.width.saturating_sub(2) as usize;
    let inner_h = area.height.saturating_sub(2) as usize;
    let search = app.pane_search.as_deref();
    let Some(p) = pane else {
        frame.render_widget(
            Paragraph::new(Line::from(Span::styled(" no pane to preview", th::dim())))
                .block(panel(" PANE PREVIEW ".to_string(), false)),
            area,
        );
        return;
    };
    let pv = preview_lines(app, &p.id, inner_w, inner_h, search);
    let mut title = format!(
        " PANE {} · {} · {} · {}{}",
        p.id,
        truncate(&p.command, 22),
        fmt_cpu(p.cpu_pct),
        p.activity.label(),
        preview_age_suffix(&pv, app)
    );
    if let Some(n) = search {
        title.push_str(&format!(
            " · search \"{}\": {} match(es)",
            truncate(n, 16),
            pv.matches
        ));
    }
    let block = panel(truncate(&title, inner_w + 2), true);
    let lines = if search.is_some() {
        pv.lines
    } else {
        pad_top(pv.lines, inner_h)
    };
    frame.render_widget(Paragraph::new(lines).block(block), area);
}
