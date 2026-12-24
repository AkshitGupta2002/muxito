//! Colour palette and small drawing helpers for the dashboard.
//!
//! Only basic ANSI colours are used (no RGB, no background fills except the
//! selection bar) so the dashboard works on any 8/16-colour terminal, over
//! ssh, inside tmux and under `NO_COLOR`-friendly setups.

use ratatui::style::{Color, Modifier, Style};

use crate::model::Activity;

pub fn base() -> Style {
    Style::default()
}

pub fn title() -> Style {
    Style::default()
        .fg(Color::Cyan)
        .add_modifier(Modifier::BOLD)
}

pub fn dim() -> Style {
    Style::default().fg(Color::DarkGray)
}

pub fn label() -> Style {
    Style::default().fg(Color::Gray)
}

pub fn accent() -> Style {
    Style::default().fg(Color::Cyan)
}

pub fn good() -> Style {
    Style::default().fg(Color::Green)
}

pub fn warn() -> Style {
    Style::default().fg(Color::Yellow)
}

pub fn bad() -> Style {
    Style::default().fg(Color::Red).add_modifier(Modifier::BOLD)
}

pub fn border() -> Style {
    Style::default().fg(Color::DarkGray)
}

pub fn border_active() -> Style {
    Style::default()
        .fg(Color::Cyan)
        .add_modifier(Modifier::BOLD)
}

pub fn selected_row() -> Style {
    Style::default()
        .fg(Color::Black)
        .bg(Color::Cyan)
        .add_modifier(Modifier::BOLD)
}

pub fn table_header() -> Style {
    Style::default()
        .fg(Color::Gray)
        .add_modifier(Modifier::BOLD)
}

pub fn activity_style(a: Activity) -> Style {
    match a {
        Activity::Active => good(),
        Activity::Quiet => warn(),
        Activity::IdleCandidate => Style::default().fg(Color::Blue),
        Activity::PossibleError => bad(),
        Activity::ResourcePressure => Style::default()
            .fg(Color::Magenta)
            .add_modifier(Modifier::BOLD),
        Activity::SilentResourceHolder => Style::default().fg(Color::LightBlue),
        Activity::Unavailable => dim(),
    }
}

/// `█████░░░░░` progress bar of exact `width` characters.
pub fn bar(pct: f32, width: usize) -> String {
    let width = width.max(1);
    let filled = ((pct.clamp(0.0, 100.0) / 100.0) * width as f32).round() as usize;
    let filled = filled.min(width);
    format!("{}{}", "█".repeat(filled), "░".repeat(width - filled))
}

/// Colour for a usage percentage (green/yellow/red).
pub fn usage_style(pct: f32) -> Style {
    if pct >= 90.0 {
        bad()
    } else if pct >= 70.0 {
        warn()
    } else {
        good()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bar_has_exact_width_and_clamps() {
        assert_eq!(bar(0.0, 5).chars().count(), 5);
        assert_eq!(bar(100.0, 5), "█████");
        assert_eq!(bar(0.0, 5), "░░░░░");
        assert_eq!(bar(50.0, 4), "██░░");
        assert_eq!(bar(-5.0, 3), "░░░");
        assert_eq!(bar(150.0, 3), "███");
        assert_eq!(bar(50.0, 0).chars().count(), 1);
    }

    #[test]
    fn every_activity_has_a_label_and_style() {
        for a in [
            Activity::Active,
            Activity::Quiet,
            Activity::IdleCandidate,
            Activity::PossibleError,
            Activity::ResourcePressure,
            Activity::SilentResourceHolder,
            Activity::Unavailable,
        ] {
            assert!(!a.label().is_empty());
            assert!(!a.explain().is_empty());
            let _ = activity_style(a);
        }
    }
}
