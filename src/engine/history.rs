//! Bounded in-memory history and resource/terminal event timeline.
//!
//! Nothing here is persisted: all buffers are fixed-size ring buffers that
//! live only for the duration of the process. Event timestamps are the time
//! at which muxito *observed* something, not the time an event happened.

use std::collections::{HashMap, HashSet, VecDeque};

use crate::engine::activity::Thresholds;
use crate::format::fmt_bytes_long;
use crate::model::Snapshot;

/// Samples kept per session (at the default 1 s interval: 2 minutes).
pub const HISTORY_LEN: usize = 120;
/// Bound on tracked sessions.
pub const MAX_TRACKED_SESSIONS: usize = 512;
/// Bound on timeline events kept in memory.
pub const MAX_EVENTS: usize = 512;
/// Minimum interval between identical events for the same session.
pub const EVENT_DEDUPE_MS: u64 = 10_000;
/// Minimum GPU memory change that produces an event.
pub const GPU_STEP_BYTES: u64 = 256 * 1024 * 1024;

#[derive(Debug, Clone, Copy, Default)]
pub struct HistorySample {
    pub ts_ms: u64,
    pub cpu_pct: Option<f32>,
    pub rss_bytes: Option<u64>,
    pub vram_bytes: Option<u64>,
}

#[derive(Debug, Clone, Default)]
pub struct SessionHistory {
    pub samples: VecDeque<HistorySample>,
}

impl SessionHistory {
    pub fn push(&mut self, s: HistorySample) {
        while self.samples.len() >= HISTORY_LEN {
            self.samples.pop_front();
        }
        self.samples.push_back(s);
    }

    pub fn len(&self) -> usize {
        self.samples.len()
    }

    pub fn is_empty(&self) -> bool {
        self.samples.is_empty()
    }

    /// Sparkline of CPU usage (scaled to at least 100% so spikes are visible).
    pub fn cpu_sparkline(&self, width: usize) -> String {
        let values: Vec<f32> = self
            .samples
            .iter()
            .map(|s| s.cpu_pct.unwrap_or(0.0))
            .collect();
        let max = values.iter().copied().fold(100.0f32, f32::max);
        sparkline(&values, max, width)
    }

    /// Sparkline of summed RSS (scaled to the observed maximum).
    pub fn rss_sparkline(&self, width: usize) -> String {
        let values: Vec<f32> = self
            .samples
            .iter()
            .map(|s| s.rss_bytes.unwrap_or(0) as f32)
            .collect();
        let max = values.iter().copied().fold(0.0f32, f32::max);
        sparkline(&values, max, width)
    }

    /// Sparkline of GPU memory (0 when GPU data was unavailable).
    pub fn vram_sparkline(&self, width: usize) -> String {
        let values: Vec<f32> = self
            .samples
            .iter()
            .map(|s| s.vram_bytes.unwrap_or(0) as f32)
            .collect();
        let max = values.iter().copied().fold(0.0f32, f32::max);
        sparkline(&values, max, width)
    }
}

/// Render `values` as a sparkline of at most `width` block characters.
pub fn sparkline(values: &[f32], max: f32, width: usize) -> String {
    const BARS: [char; 8] = ['▁', '▂', '▃', '▄', '▅', '▆', '▇', '█'];
    if width == 0 {
        return String::new();
    }
    let start = values.len().saturating_sub(width);
    let max = if max > 0.0 { max } else { 1.0 };
    let mut out = String::with_capacity(width);
    for v in &values[start..] {
        let ratio = (*v / max).clamp(0.0, 1.0);
        let idx = ((ratio * 7.0).round() as usize).min(7);
        out.push(BARS[idx]);
    }
    out
}

/// Per-session bounded history, keyed by tmux session id (stable across
/// renames and refreshes within one server).
#[derive(Debug, Default)]
pub struct HistoryStore {
    map: HashMap<String, SessionHistory>,
}

impl HistoryStore {
    pub fn new() -> Self {
        Self::default()
    }

    /// Append one sample per live session and drop histories of sessions that
    /// disappeared. Tracked sessions never exceed `MAX_TRACKED_SESSIONS`.
    pub fn record(&mut self, snap: &Snapshot) {
        let live: HashSet<&str> = snap.sessions.iter().map(|s| s.id.as_str()).collect();
        self.map.retain(|id, _| live.contains(id.as_str()));
        for s in &snap.sessions {
            if !self.map.contains_key(&s.id) && self.map.len() >= MAX_TRACKED_SESSIONS {
                continue;
            }
            self.map
                .entry(s.id.clone())
                .or_default()
                .push(HistorySample {
                    ts_ms: snap.sample_ts_ms,
                    cpu_pct: s.cpu_pct,
                    rss_bytes: s.rss_bytes,
                    vram_bytes: s.vram_bytes,
                });
        }
    }

    pub fn get(&self, session_id: &str) -> Option<&SessionHistory> {
        self.map.get(session_id)
    }
}

/// Kinds of observations on the timeline.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum EventKind {
    SessionAppeared,
    SessionDisappeared,
    CpuUp,
    CpuDown,
    GpuMemUp,
    GpuMemDown,
    PressureOn,
    PressureOff,
    SilentHolderOn,
    SilentHolderOff,
    OutputChanged,
    PossibleError,
}

impl EventKind {
    pub fn label(self) -> &'static str {
        match self {
            EventKind::SessionAppeared => "session observed",
            EventKind::SessionDisappeared => "session gone",
            EventKind::CpuUp => "cpu up",
            EventKind::CpuDown => "cpu down",
            EventKind::GpuMemUp => "vram up",
            EventKind::GpuMemDown => "vram down",
            EventKind::PressureOn => "memory pressure",
            EventKind::PressureOff => "memory pressure ended",
            EventKind::SilentHolderOn => "silent holder",
            EventKind::SilentHolderOff => "silent holder ended",
            EventKind::OutputChanged => "terminal output changed",
            EventKind::PossibleError => "possible error observed",
        }
    }
}

/// One observed event. `ts_ms` is when muxito observed it.
#[derive(Debug, Clone)]
pub struct TimelineEvent {
    pub ts_ms: u64,
    pub session_id: String,
    pub kind: EventKind,
    pub message: String,
}

#[derive(Debug, Default)]
struct Track {
    name: String,
    prev_cpu: Option<f32>,
    high_cpu: bool,
    pressure: bool,
    silent: bool,
    vram: Option<u64>,
}

/// Bounded, deduplicated event timeline (in-memory only).
#[derive(Debug)]
pub struct EventLog {
    events: VecDeque<TimelineEvent>,
    track: HashMap<String, Track>,
    last_emit: HashMap<(String, EventKind), u64>,
    cap: usize,
    dedupe_ms: u64,
}

impl Default for EventLog {
    fn default() -> Self {
        Self::new()
    }
}

impl EventLog {
    pub fn new() -> Self {
        Self {
            events: VecDeque::new(),
            track: HashMap::new(),
            last_emit: HashMap::new(),
            cap: MAX_EVENTS,
            dedupe_ms: EVENT_DEDUPE_MS,
        }
    }

    /// Most recent events of one session, newest first.
    pub fn events_for_session(&self, session_id: &str, limit: usize) -> Vec<&TimelineEvent> {
        self.events
            .iter()
            .rev()
            .filter(|e| e.session_id == session_id)
            .take(limit)
            .collect()
    }

    /// Append an event, deduplicating rapid repeats of the same kind for the
    /// same session.
    pub fn push(&mut self, ts_ms: u64, session_id: &str, kind: EventKind, message: String) {
        let key = (session_id.to_string(), kind);
        if let Some(&last) = self.last_emit.get(&key) {
            if ts_ms.saturating_sub(last) < self.dedupe_ms {
                return;
            }
        }
        self.last_emit.insert(key, ts_ms);
        while self.events.len() >= self.cap {
            self.events.pop_front();
        }
        self.events.push_back(TimelineEvent {
            ts_ms,
            session_id: session_id.to_string(),
            kind,
            message,
        });
    }

    /// Derive resource events from one snapshot (transitions only).
    pub fn observe_snapshot(&mut self, snap: &Snapshot, t: &Thresholds) {
        let now = snap.sample_ts_ms;
        let mut pending: Vec<(String, EventKind, String)> = Vec::new();

        for s in &snap.sessions {
            if !self.track.contains_key(&s.id) {
                pending.push((
                    s.id.clone(),
                    EventKind::SessionAppeared,
                    format!("session observed ({} pane(s))", s.pane_count),
                ));
            }
            let tr = self.track.entry(s.id.clone()).or_insert_with(|| Track {
                name: s.name.clone(),
                ..Default::default()
            });
            tr.name = s.name.clone();

            // CPU threshold crossings.
            if let Some(c) = s.cpu_pct {
                match tr.prev_cpu {
                    Some(p) => {
                        if !tr.high_cpu && p < t.pressure_cpu && c >= t.pressure_cpu {
                            tr.high_cpu = true;
                            pending.push((
                                s.id.clone(),
                                EventKind::CpuUp,
                                format!("CPU increased to {:.0}% of one core", c),
                            ));
                        } else if tr.high_cpu && c < t.idle_cpu {
                            tr.high_cpu = false;
                            pending.push((
                                s.id.clone(),
                                EventKind::CpuDown,
                                format!("CPU decreased to {:.0}% of one core", c),
                            ));
                        }
                    }
                    None => tr.high_cpu = c >= t.pressure_cpu,
                }
                tr.prev_cpu = Some(c);
            }

            // Summed-RSS pressure.
            let pressure = s
                .rss_bytes
                .map(|r| r >= t.pressure_rss_bytes)
                .unwrap_or(false);
            if pressure != tr.pressure {
                tr.pressure = pressure;
                pending.push((
                    s.id.clone(),
                    if pressure {
                        EventKind::PressureOn
                    } else {
                        EventKind::PressureOff
                    },
                    format!(
                        "summed RSS {} threshold {}",
                        if pressure { "above" } else { "below" },
                        fmt_bytes_long(t.pressure_rss_bytes)
                    ),
                ));
            }

            // Silent resource holder (high RSS, low CPU).
            let silent = s
                .rss_bytes
                .map(|r| r >= t.silent_rss_bytes)
                .unwrap_or(false)
                && s.cpu_pct.map(|c| c < t.idle_cpu).unwrap_or(false);
            if silent != tr.silent {
                tr.silent = silent;
                pending.push((
                    s.id.clone(),
                    if silent {
                        EventKind::SilentHolderOn
                    } else {
                        EventKind::SilentHolderOff
                    },
                    if silent {
                        format!(
                            "high memory with low CPU ({} RSS)",
                            s.rss_bytes.map(fmt_bytes_long).unwrap_or_default()
                        )
                    } else {
                        "no longer silent (CPU or memory changed)".to_string()
                    },
                ));
            }

            // GPU memory changes (only when GPU data is available).
            if let Some(v) = s.vram_bytes {
                if let Some(pv) = tr.vram {
                    if v >= pv.saturating_add(GPU_STEP_BYTES) {
                        pending.push((
                            s.id.clone(),
                            EventKind::GpuMemUp,
                            format!("GPU memory increased to {}", fmt_bytes_long(v)),
                        ));
                    } else if pv >= v.saturating_add(GPU_STEP_BYTES) {
                        pending.push((
                            s.id.clone(),
                            EventKind::GpuMemDown,
                            format!("GPU memory decreased to {}", fmt_bytes_long(v)),
                        ));
                    }
                }
                tr.vram = Some(v);
            }
        }

        // Sessions that disappeared since the last snapshot.
        let present: HashSet<&str> = snap.sessions.iter().map(|s| s.id.as_str()).collect();
        let gone: Vec<String> = self
            .track
            .keys()
            .filter(|id| !present.contains(id.as_str()))
            .cloned()
            .collect();
        for id in gone {
            let name = self.track.remove(&id).map(|t| t.name).unwrap_or_default();
            pending.push((
                id.clone(),
                EventKind::SessionDisappeared,
                format!("session '{name}' is no longer present"),
            ));
        }

        for (id, kind, msg) in pending {
            self.push(now, &id, kind, msg);
        }

        // Session ids can be reused after a server restart; drop dedupe state
        // for sessions that are gone.
        let tracked: HashSet<String> = self.track.keys().cloned().collect();
        self.last_emit.retain(|(sid, _), _| tracked.contains(sid));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::SessionStats;

    const GIB: u64 = 1024 * 1024 * 1024;

    fn session(id: &str, cpu: Option<f32>, rss_gib: Option<u64>) -> SessionStats {
        SessionStats {
            id: id.to_string(),
            name: format!("name{id}"),
            cpu_pct: cpu,
            rss_bytes: rss_gib.map(|g| g * GIB),
            pane_count: 1,
            ..Default::default()
        }
    }

    fn snap(ts: u64, sessions: Vec<SessionStats>) -> Snapshot {
        Snapshot {
            sample_ts_ms: ts,
            sessions,
            ..Default::default()
        }
    }

    fn kinds(log: &EventLog, session_id: &str) -> Vec<EventKind> {
        log.events_for_session(session_id, 100)
            .into_iter()
            .map(|e| e.kind)
            .collect()
    }

    #[test]
    fn sparkline_is_bounded_and_monotonic() {
        let s = sparkline(&[0.0, 50.0, 100.0], 100.0, 3);
        assert_eq!(s.chars().count(), 3);
        assert_eq!(s, "▁▅█");
        let s = sparkline(&[1.0, 2.0, 3.0], 3.0, 2);
        assert_eq!(s, "▆█");
        assert_eq!(sparkline(&[], 1.0, 5), "");
        assert_eq!(sparkline(&[1.0], 1.0, 0), "");
    }

    #[test]
    fn history_is_bounded_per_session_and_drops_dead_sessions() {
        let mut store = HistoryStore::new();
        for i in 0..200u64 {
            store.record(&snap(i, vec![session("$1", Some(10.0), Some(1))]));
        }
        let h = store.get("$1").unwrap();
        assert_eq!(h.len(), HISTORY_LEN);
        assert_eq!(h.samples.back().unwrap().ts_ms, 199);
        assert_eq!(h.cpu_sparkline(10).chars().count(), 10);
        assert_eq!(h.rss_sparkline(10).chars().count(), 10);
        // Session disappears -> history dropped.
        store.record(&snap(300, vec![]));
        assert!(store.get("$1").is_none());
    }

    #[test]
    fn session_history_tracks_new_sessions_and_keeps_existing_ones() {
        let mut store = HistoryStore::new();
        store.record(&snap(1, vec![session("$1", Some(1.0), None)]));
        store.record(&snap(
            2,
            vec![
                session("$1", Some(2.0), None),
                session("$2", Some(3.0), None),
            ],
        ));
        assert_eq!(store.get("$1").unwrap().len(), 2);
        assert_eq!(store.get("$2").unwrap().len(), 1);
    }

    #[test]
    fn events_track_appearance_cpu_transitions_and_disappearance() {
        let t = Thresholds::default();
        let mut log = EventLog::new();
        log.observe_snapshot(&snap(1_000, vec![session("$1", Some(10.0), Some(0))]), &t);
        log.observe_snapshot(&snap(2_000, vec![session("$1", Some(250.0), Some(0))]), &t);
        log.observe_snapshot(&snap(3_000, vec![session("$1", Some(250.0), Some(0))]), &t);
        log.observe_snapshot(&snap(4_000, vec![session("$1", Some(1.0), Some(0))]), &t);
        let k = kinds(&log, "$1");
        assert_eq!(
            k,
            vec![
                EventKind::CpuDown,
                EventKind::CpuUp,
                EventKind::SessionAppeared
            ]
        );
        // Events are returned newest first.
        let recent = log.events_for_session("$1", 2);
        assert_eq!(recent[0].kind, EventKind::CpuDown);
        assert_eq!(recent[0].ts_ms, 4_000);

        log.observe_snapshot(&snap(5_000, vec![]), &t);
        assert_eq!(kinds(&log, "$1")[0], EventKind::SessionDisappeared);
        assert_eq!(log.events_for_session("$1", 1)[0].ts_ms, 5_000);
    }

    #[test]
    fn repeated_observations_are_deduplicated() {
        let mut log = EventLog::new();
        log.push(1_000, "$1", EventKind::OutputChanged, "a".into());
        log.push(2_000, "$1", EventKind::OutputChanged, "b".into());
        assert_eq!(log.events_for_session("$1", 100).len(), 1);
        log.push(12_000, "$1", EventKind::OutputChanged, "c".into());
        assert_eq!(log.events_for_session("$1", 100).len(), 2);
        // Different session or kind is not deduplicated.
        log.push(12_100, "$2", EventKind::OutputChanged, "d".into());
        log.push(12_200, "$1", EventKind::PossibleError, "e".into());
        assert_eq!(log.events_for_session("$1", 100).len(), 3);
        assert_eq!(log.events_for_session("$2", 100).len(), 1);
    }

    #[test]
    fn memory_events_cover_silent_holder_and_pressure() {
        let t = Thresholds::default();
        let mut log = EventLog::new();
        log.observe_snapshot(&snap(1_000, vec![session("$1", Some(5.0), Some(0))]), &t);
        log.observe_snapshot(&snap(2_000, vec![session("$1", Some(0.5), Some(2))]), &t);
        log.observe_snapshot(&snap(3_000, vec![session("$1", Some(0.5), Some(5))]), &t);
        let k = kinds(&log, "$1");
        assert!(k.contains(&EventKind::SilentHolderOn));
        assert!(k.contains(&EventKind::PressureOn));
        assert!(!k.contains(&EventKind::CpuUp));
    }

    #[test]
    fn event_log_is_bounded() {
        let mut log = EventLog::new();
        for i in 0..(MAX_EVENTS as u64 + 100) {
            log.push(i * 100_000, "$1", EventKind::OutputChanged, "x".into());
        }
        let all = log.events_for_session("$1", MAX_EVENTS + 500);
        assert_eq!(all.len(), MAX_EVENTS);
        assert_eq!(all[0].ts_ms, (MAX_EVENTS as u64 + 99) * 100_000);
    }

    #[test]
    fn gpu_memory_events_need_a_meaningful_change() {
        let t = Thresholds::default();
        let mut log = EventLog::new();
        let mk = |vram_gib: u64| -> Snapshot {
            let mut s = session("$1", Some(1.0), Some(1));
            s.vram_bytes = Some(vram_gib * GIB);
            snap(1_000, vec![s])
        };
        log.observe_snapshot(&mk(1), &t);
        log.observe_snapshot(&mk(2), &t); // +1 GiB -> event
        assert!(kinds(&log, "$1").contains(&EventKind::GpuMemUp));
        let mut log2 = EventLog::new();
        log2.observe_snapshot(&mk(1), &t);
        let mut small = mk(1);
        small.sessions[0].vram_bytes = Some(GIB + 16 * 1024 * 1024); // +16 MiB
        log2.observe_snapshot(&small, &t);
        assert!(!kinds(&log2, "$1").contains(&EventKind::GpuMemUp));
    }
}
