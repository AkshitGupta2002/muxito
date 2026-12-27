//! View 2: Live Grid — pinned (or visible) sessions rendered as terminal
//! preview cards with paging. Only the cards on the current page are drawn and
//! only their previews are requested (see `App::wanted_previews`).

use ratatui::layout::Rect;
use ratatui::text::{Line, Span};
use ratatui::widgets::Paragraph;
use ratatui::Frame;

use crate::app::App;
use crate::format::{fmt_cpu, fmt_mem, truncate};
use crate::ui::theme as th;
use crate::ui::{panel, preview_age_suffix, preview_lines};

/// Lines reserved inside a card for the metric lines.
const META_LINES: usize = 2;

pub fn draw(frame: &mut Frame, app: &mut App, area: Rect, compact: bool) {
    let cards = app.grid_cards();
    // Never more columns than fit with a ~30 column minimum card width.
    let max_cols = ((area.width as usize) / 30).clamp(1, 4);
    let cols = app.grid_cols.clamp(1, max_cols);
    let card_h: u16 = if compact { 7 } else { 8 };
    let rows = ((area.height as usize) / card_h as usize).clamp(1, 4);
    app.grid_geometry = (cols, rows);
    let page_size = cols * rows;
    let pages = cards.len().div_ceil(page_size).max(1);
    if app.grid_page >= pages {
        app.grid_page = pages - 1;
    }
    if app.grid_selected >= page_size {
        app.grid_selected = page_size - 1;
    }

    if cards.is_empty() {
        let mut lines = vec![
            Line::from(Span::styled(" Live grid", th::title())),
            Line::from(""),
        ];
        if app.has_sample() {
            lines.push(Line::from(Span::styled(
                " No sessions to display.",
                th::dim(),
            )));
            lines.push(Line::from(Span::styled(
                " Pin sessions in the overview with [p], or start a tmux session.",
                th::dim(),
            )));
        } else {
            // Nothing was collected: an empty grid is not "no sessions".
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
    }

    let page_start = app.grid_page * page_size;
    let shown = cards.len().saturating_sub(page_start).min(page_size);
    let card_w = (area.width / cols as u16).max(1);
    for i in 0..shown {
        let row = (i / cols) as u16;
        let col = (i % cols) as u16;
        let x = area.x + col * card_w;
        let y = area.y + row * card_h;
        let w = if col as usize + 1 == cols {
            area.width.saturating_sub(col * card_w)
        } else {
            card_w
        };
        let h = card_h.min(area.y + area.height - y);
        if w < 6 || h < 4 {
            continue;
        }
        let rect = Rect {
            x,
            y,
            width: w,
            height: h,
        };
        let selected = i == app.grid_selected;
        draw_card(frame, app, rect, &cards[page_start + i], selected);
    }
}

fn draw_card(frame: &mut Frame, app: &App, rect: Rect, session_id: &str, selected: bool) {
    let Some(snap) = app.snapshot.as_ref() else {
        return;
    };
    let Some(sess) = snap.session(session_id) else {
        return;
    };
    let Some(pane) = snap.active_pane_of_session(session_id) else {
        return;
    };
    let inner_w = rect.width.saturating_sub(2) as usize;
    let inner_h = rect.height.saturating_sub(2) as usize;
    let preview_h = inner_h.saturating_sub(META_LINES);
    let pv = preview_lines(app, &pane.id, inner_w, preview_h, None);

    let pinned = if app.is_pinned(session_id) {
        "★ "
    } else {
        ""
    };
    let host_prefix = if app.is_multi_host() {
        format!("{}: ", truncate(&sess.host_label, 14))
    } else {
        String::new()
    };
    let title = format!(
        " {}{}{} · {}{} ",
        pinned,
        host_prefix,
        truncate(&sess.name, 18),
        if selected { "· " } else { "" },
        preview_age_suffix(&pv, app).trim_start_matches(" · ")
    );
    let block = panel(truncate(&title, inner_w + 2), selected);

    let mut lines: Vec<Line<'static>> = Vec::with_capacity(inner_h);
    lines.push(Line::from(vec![
        Span::styled(" CPU ", th::dim()),
        Span::styled(fmt_cpu(sess.cpu_pct), th::base()),
        Span::styled("  RAM ", th::dim()),
        Span::styled(fmt_mem(sess.rss_bytes), th::base()),
        Span::styled("  VRAM ", th::dim()),
        Span::styled(fmt_mem(sess.vram_bytes), th::base()),
        Span::raw("  "),
        Span::styled(sess.activity.label(), th::activity_style(sess.activity)),
    ]));
    lines.push(Line::from(Span::styled(
        format!(
            " {} {} · {} panes · {} procs",
            pane.id,
            truncate(&pane.command, 16),
            sess.pane_count,
            sess.process_count
        ),
        th::dim(),
    )));
    if preview_h > 0 {
        lines.extend(pv.lines);
    }
    frame.render_widget(Paragraph::new(lines).block(block), rect);
}
