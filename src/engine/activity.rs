//! Deterministic, explainable activity indicators.
//!
//! Every label is derived from observable signals with fixed thresholds. The
//! UI always presents these labels as *heuristics*; muxito never claims that
//! a workload is stuck, failed or finished (in particular, a terminal whose
//! output stopped changing is only an "idle candidate").

use crate::model::{Activity, PaneStats, SessionStats};

pub const GIB: u64 = 1024 * 1024 * 1024;
pub const MIB: u64 = 1024 * 1024;

/// Configurable thresholds for [`classify`].
#[derive(Debug, Clone)]
pub struct Thresholds {
    /// CPU percent (of one logical core) at which a workload counts as active.
    pub active_cpu: f32,
    /// CPU percent below which a workload counts as idle-ish.
    pub idle_cpu: f32,
    /// Session CPU percent (summed over cores) that counts as resource pressure.
    pub pressure_cpu: f32,
    /// Summed RSS that counts as resource pressure.
    pub pressure_rss_bytes: u64,
    /// RSS that makes a low-CPU workload a "silent resource holder".
    pub silent_rss_bytes: u64,
    /// Observed output change within this window => active.
    pub change_window_ms: u64,
    /// No observed output change for this long (with low CPU) => idle candidate.
    pub idle_window_ms: u64,
    /// An observed error-like line counts for this long.
    pub error_window_ms: u64,
}

impl Default for Thresholds {
    fn default() -> Self {
        Self {
            active_cpu: 5.0,
            idle_cpu: 2.0,
            pressure_cpu: 200.0,
            pressure_rss_bytes: 4 * GIB,
            silent_rss_bytes: GIB,
            change_window_ms: 10_000,
            idle_window_ms: 60_000,
            error_window_ms: 15_000,
        }
    }
}

/// Observed signals for one pane or session.
#[derive(Debug, Clone, Default)]
pub struct Signals {
    pub cpu_pct: Option<f32>,
    pub rss_bytes: Option<u64>,
    /// True when at least one terminal capture was observed for this workload.
    pub output_observed: bool,
    /// Seconds since the last observed change of the captured terminal content.
    pub secs_since_change: Option<u64>,
    /// Seconds since an error-like line was last observed in captured output.
    pub error_secs_ago: Option<u64>,
}

/// Classify one workload from its observed signals.
///
/// Precedence: `Unavailable` > `PossibleError` > `ResourcePressure` >
/// `SilentResourceHolder` > `Active` > `Quiet` > `IdleCandidate`.
pub fn classify(s: &Signals, t: &Thresholds) -> Activity {
    let cpu = s.cpu_pct;
    let rss = s.rss_bytes;
    if cpu.is_none() && rss.is_none() {
        return Activity::Unavailable;
    }
    if let Some(secs) = s.error_secs_ago {
        if secs.saturating_mul(1000) <= t.error_window_ms {
            return Activity::PossibleError;
        }
    }
    if let Some(c) = cpu {
        if c >= t.pressure_cpu {
            return Activity::ResourcePressure;
        }
    }
    if let Some(r) = rss {
        if r >= t.pressure_rss_bytes {
            return Activity::ResourcePressure;
        }
    }
    if let Some(r) = rss {
        if r >= t.silent_rss_bytes && cpu.map(|c| c < t.idle_cpu).unwrap_or(true) {
            return Activity::SilentResourceHolder;
        }
    }
    if s.output_observed {
        if let Some(secs) = s.secs_since_change {
            if secs.saturating_mul(1000) <= t.change_window_ms {
                return Activity::Active;
            }
        }
    }
    match cpu {
        Some(c) if c >= t.active_cpu => Activity::Active,
        Some(c) if c >= t.idle_cpu => Activity::Quiet,
        _ => {
            if s.output_observed {
                match s.secs_since_change {
                    Some(secs) if secs.saturating_mul(1000) >= t.idle_window_ms => {
                        Activity::IdleCandidate
                    }
                    _ => Activity::Quiet,
                }
            } else {
                Activity::Quiet
            }
        }
    }
}

/// Bounded, literal error-like patterns (matched case-insensitively against
/// terminal lines). Deliberately short and cheap: no regular expressions.
pub const ERROR_PATTERNS: &[&str] = &[
    "traceback (most recent call last)",
    "segmentation fault",
    "fatal error",
    "fatal:",
    "panic:",
    "killed",
    "out of memory",
    "permission denied",
    "command not found",
    "no such file or directory",
    "exception",
    "error:",
    "failed to ",
];

/// Substrings that neutralise a naive match ("0 errors", "no error", ...).
const NEGATIONS: &[&str] = &[
    "0 error",
    "no error",
    "without error",
    "errors: 0",
    "error-free",
    "error_count=0",
    "error rate",
];

/// Match one terminal line against the bounded error pattern list.
/// Returns the matched pattern. Lines longer than 400 bytes are ignored to
/// bound the work per line.
pub fn match_error_pattern(line: &str) -> Option<&'static str> {
    if line.len() > 400 {
        return None;
    }
    let lower = line.to_ascii_lowercase();
    if NEGATIONS.iter().any(|n| lower.contains(n)) {
        return None;
    }
    ERROR_PATTERNS.iter().find(|p| lower.contains(**p)).copied()
}

/// Scan the most recent `max_lines` non-empty lines (newest first) for an
/// error-like pattern. Returns the matching line, trimmed to 200 characters.
pub fn scan_lines_for_error(lines: &[String], max_lines: usize) -> Option<String> {
    for line in lines
        .iter()
        .rev()
        .filter(|l| !l.trim().is_empty())
        .take(max_lines)
    {
        if match_error_pattern(line).is_some() {
            let trimmed = line.trim();
            let mut out: String = trimmed.chars().take(200).collect();
            if trimmed.chars().count() > 200 {
                out.push('…');
            }
            return Some(out);
        }
    }
    None
}

/// Set a CPU/RSS-only activity for panes and sessions (used by one-shot CLI
/// commands, where no terminal previews are captured).
pub fn apply_basic_activity(
    panes: &mut [PaneStats],
    sessions: &mut [SessionStats],
    t: &Thresholds,
) {
    for p in panes.iter_mut() {
        let sig = Signals {
            cpu_pct: p.cpu_pct,
            rss_bytes: p.rss_bytes,
            ..Default::default()
        };
        p.activity = classify(&sig, t);
    }
    for s in sessions.iter_mut() {
        let sig = Signals {
            cpu_pct: s.cpu_pct,
            rss_bytes: s.rss_bytes,
            ..Default::default()
        };
        s.activity = classify(&sig, t);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sig(cpu: Option<f32>, rss_mib: Option<u64>) -> Signals {
        Signals {
            cpu_pct: cpu,
            rss_bytes: rss_mib.map(|m| m * MIB),
            ..Default::default()
        }
    }

    #[test]
    fn missing_metrics_are_unavailable() {
        let t = Thresholds::default();
        assert_eq!(classify(&sig(None, None), &t), Activity::Unavailable);
    }

    #[test]
    fn error_observation_wins() {
        let t = Thresholds::default();
        let mut s = sig(Some(250.0), Some(8192));
        s.error_secs_ago = Some(3);
        assert_eq!(classify(&s, &t), Activity::PossibleError);
        // Stale error observation no longer dominates.
        s.error_secs_ago = Some(120);
        assert_eq!(classify(&s, &t), Activity::ResourcePressure);
    }

    #[test]
    fn cpu_and_memory_pressure() {
        let t = Thresholds::default();
        assert_eq!(
            classify(&sig(Some(250.0), Some(100)), &t),
            Activity::ResourcePressure
        );
        assert_eq!(
            classify(&sig(Some(1.0), Some(5000)), &t),
            Activity::ResourcePressure
        );
    }

    #[test]
    fn silent_resource_holder_needs_high_memory_and_low_cpu() {
        let t = Thresholds::default();
        assert_eq!(
            classify(&sig(Some(0.5), Some(2048)), &t),
            Activity::SilentResourceHolder
        );
        // Same memory but busy CPU -> active, not silent.
        assert_eq!(classify(&sig(Some(80.0), Some(2048)), &t), Activity::Active);
    }

    #[test]
    fn active_by_cpu_or_recent_output_change() {
        let t = Thresholds::default();
        assert_eq!(classify(&sig(Some(10.0), Some(10)), &t), Activity::Active);
        let mut s = sig(Some(0.1), Some(10));
        s.output_observed = true;
        s.secs_since_change = Some(2);
        assert_eq!(classify(&s, &t), Activity::Active);
        s.secs_since_change = Some(30);
        assert_eq!(classify(&s, &t), Activity::Quiet);
    }

    #[test]
    fn idle_candidate_requires_long_observed_quiet_period() {
        let t = Thresholds::default();
        let mut s = sig(Some(0.2), Some(10));
        s.output_observed = true;
        s.secs_since_change = Some(90);
        assert_eq!(classify(&s, &t), Activity::IdleCandidate);
        // Without any observation we do not claim idleness.
        let s2 = sig(Some(0.2), Some(10));
        assert_eq!(classify(&s2, &t), Activity::Quiet);
    }

    #[test]
    fn moderate_cpu_is_quiet_not_active() {
        let t = Thresholds::default();
        assert_eq!(classify(&sig(Some(3.0), Some(10)), &t), Activity::Quiet);
    }

    #[test]
    fn error_patterns_are_matched_without_regex() {
        assert_eq!(
            match_error_pattern("Traceback (most recent call last):"),
            Some("traceback (most recent call last)")
        );
        assert!(match_error_pattern("Error: something broke").is_some());
        assert!(match_error_pattern("bash: foo: command not found").is_some());
        assert!(match_error_pattern("Segmentation fault (core dumped)").is_some());
        assert!(match_error_pattern("iteration 100 ok").is_none());
        assert!(match_error_pattern("0 errors, 12 warnings").is_none());
        assert!(match_error_pattern("no error detected").is_none());
        assert!(match_error_pattern(&"x".repeat(500)).is_none());
    }

    #[test]
    fn scans_recent_lines_newest_first_and_ignores_blank_lines() {
        let lines: Vec<String> = vec![
            "Error: early failure".into(),
            "".into(),
            "working...".into(),
            "error: latest failure".into(),
            "done".into(),
        ];
        let hit = scan_lines_for_error(&lines, 20).unwrap();
        assert_eq!(hit, "error: latest failure");
        assert!(scan_lines_for_error(&lines[..1], 20).is_some());
        let clean: Vec<String> = vec!["all good".into(), "progress 50%".into()];
        assert!(scan_lines_for_error(&clean, 20).is_none());
    }

    #[test]
    fn basic_activity_marks_unavailable_quiet_and_active() {
        let t = Thresholds::default();
        let mut panes = vec![
            PaneStats {
                cpu_pct: None,
                rss_bytes: None,
                ..Default::default()
            },
            PaneStats {
                cpu_pct: Some(0.0),
                rss_bytes: Some(0),
                ..Default::default()
            },
            PaneStats {
                cpu_pct: Some(150.0),
                rss_bytes: Some(0),
                ..Default::default()
            },
        ];
        let mut sessions = vec![SessionStats::default()];
        apply_basic_activity(&mut panes, &mut sessions, &t);
        assert_eq!(panes[0].activity, Activity::Unavailable);
        assert_eq!(panes[1].activity, Activity::Quiet);
        assert_eq!(panes[2].activity, Activity::Active);
        assert_eq!(sessions[0].activity, Activity::Unavailable);
    }
}
