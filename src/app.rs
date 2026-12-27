//! Interactive application: state, worker threads, event loop and key handling.
//!
//! Threading model (deliberately tiny, one set of workers per monitored host):
//! * one collector thread per host sampling at `interval_ms` and publishing the
//!   latest snapshot through a bounded (capacity 1) channel, dropping samples
//!   the UI did not consume yet;
//! * one preview thread per host running `tmux capture-pane` (locally or over
//!   the host's multiplexed SSH connection) for at most a couple of requested
//!   panes, fed through a bounded (capacity 2) request channel;
//! * the UI thread merges the latest per-host snapshots (`merge_snapshots`) and
//!   never blocks on any worker, so a slow or unreachable host cannot freeze
//!   the dashboard.
//!
//! Keyboard handling is decoupled from crossterm events (see [`AppAction`]) so
//! navigation, sorting and filtering can be unit-tested.

use std::collections::{HashMap, HashSet};
use std::io::{self, Stdout};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, Sender, SyncSender, TrySendError};
use std::sync::Arc;
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use ratatui::backend::CrosstermBackend;
use ratatui::crossterm::cursor::{Hide, Show};
use ratatui::crossterm::event::{self, Event, KeyCode, KeyEvent, KeyEventKind, KeyModifiers};
use ratatui::crossterm::execute;
use ratatui::crossterm::terminal::{
    disable_raw_mode, enable_raw_mode, EnterAlternateScreen, LeaveAlternateScreen,
};
use ratatui::Terminal;

use crate::cli::{HostTarget, Settings, BIN};
use crate::collector::local::{CollectorConfig, LocalCollector};
use crate::collector::ssh::{cleanup_control_dir, SshCollector, SshCollectorConfig, SshTarget};
use crate::collector::tmux::TmuxClient;
use crate::collector::Collector;
use crate::engine::activity::{classify, scan_lines_for_error, Signals};
use crate::engine::history::{EventKind, EventLog, HistoryStore};
use crate::model::{merge_snapshots, now_ms, PaneStats, SessionStats, Snapshot};
use crate::sanitize::{sanitize_text, DEFAULT_MAX_LINE_CHARS};
use crate::ui;

/// Upper bound on cached pane previews.
pub const MAX_PREVIEWS: usize = 32;
/// Upper bound on pinned sessions.
pub const MAX_PINNED: usize = 16;
/// Lines requested per grid card.
pub const GRID_PREVIEW_LINES: usize = 16;
/// Lines requested for the overview preview panel.
pub const OVERVIEW_PREVIEW_LINES: usize = 80;
/// Maximum concurrent preview requests in flight.
const MAX_IN_FLIGHT: usize = 3;
/// Preview requests older than this are considered lost.
const PREVIEW_TIMEOUT: Duration = Duration::from_secs(10);
/// UI loop poll timeout.
const POLL_MS: u64 = 50;
/// Minimum time between two draws.
const DRAW_INTERVAL_MS: u64 = 60;
/// Periodic redraw (updates sample ages even without new data). Matches the
/// default 1 s sampling interval so idle redraws stay minimal.
const CLOCK_REDRAW_MS: u64 = 1000;
/// Grid previews are refreshed at most this often.
const GRID_PREVIEW_INTERVAL_MS: u64 = 1500;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum View {
    Overview,
    Grid,
    Inspector,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SortKey {
    Cpu,
    Mem,
    Gpu,
    Name,
}

impl SortKey {
    pub fn label(self) -> &'static str {
        match self {
            SortKey::Cpu => "CPU",
            SortKey::Mem => "RAM",
            SortKey::Gpu => "VRAM",
            SortKey::Name => "NAME",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InputMode {
    Filter,
    PaneSearch,
}

/// A cached, sanitized pane preview.
#[derive(Debug, Clone)]
pub struct PreviewEntry {
    pub lines: Vec<String>,
    pub ts_ms: u64,
    pub requested_lines: usize,
    pub error: Option<String>,
}

/// Terminal observation of one pane used for activity heuristics.
#[derive(Debug, Clone, Default)]
struct PaneObservation {
    last_hash: Option<u64>,
    last_change_ms: u64,
    error_ms: u64,
    captures: u32,
}

#[derive(Debug, Clone)]
pub struct PreviewJob {
    pub pane_id: String,
    pub lines: usize,
    pub scrollback: usize,
}

#[derive(Debug, Clone)]
pub struct PreviewDone {
    pub pane_id: String,
    /// Lines requested from the worker (for cache sufficiency checks).
    pub requested: usize,
    pub lines: Vec<String>,
    pub ts_ms: u64,
    pub error: Option<String>,
}

/// User-intent level actions derived from key events.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AppAction {
    Quit,
    ToggleHelp,
    SetView(View),
    NextView,
    Refresh,
    Sort(SortKey),
    BeginFilter,
    BeginPaneSearch,
    Pin,
    Freeze,
    Expand,
    Back,
    Up,
    Down,
    Left,
    Right,
    PageUp,
    PageDown,
    Enter,
    Columns(i8),
}

/// Worker channels for one monitored host.
pub struct HostLink {
    /// Stable host key ("local" or a remote destination tag).
    pub key: String,
    pub rx_snapshot: Receiver<Snapshot>,
    pub refresh: Arc<AtomicBool>,
    pub tx_preview: SyncSender<PreviewJob>,
}

pub struct App {
    pub settings: Settings,
    pub snapshot: Option<Snapshot>,
    pub view: View,
    pub expanded: bool,
    pub selected_session: Option<String>,
    pub selected_pane: Option<String>,
    pub sort: SortKey,
    pub sort_desc: bool,
    pub filter: String,
    pub filter_input: String,
    pub input: Option<InputMode>,
    pub search_input: String,
    pub pane_search: Option<String>,
    pub pinned: Vec<String>,
    pub grid_cols: usize,
    pub grid_page: usize,
    pub grid_selected: usize,
    pub grid_geometry: (usize, usize),
    pub frozen_pane: Option<String>,
    pub show_help: bool,
    pub status: Option<(String, Instant)>,
    pub history: HistoryStore,
    pub events: EventLog,
    pub previews: HashMap<String, PreviewEntry>,
    pub term_size: (u16, u16),
    pub overview_scroll: usize,
    pub overview_page_rows: usize,
    pub quit: bool,
    pub dirty: bool,
    observations: HashMap<String, PaneObservation>,
    filter_backup: String,
    /// Per-host worker links, in CLI order (local first when selected).
    hosts: Vec<HostLink>,
    /// Latest snapshot received from each host (parallel to `hosts`).
    latest: Vec<Option<Snapshot>>,
    rx_preview: Receiver<PreviewDone>,
    pending_requests: HashMap<String, Instant>,
    last_request: HashMap<String, Instant>,
    last_draw: Instant,
    last_clock_draw: Instant,
}

impl App {
    pub fn new(
        settings: Settings,
        hosts: Vec<HostLink>,
        rx_preview: Receiver<PreviewDone>,
    ) -> Self {
        let latest = vec![None; hosts.len()];
        Self {
            settings,
            snapshot: None,
            view: View::Overview,
            expanded: false,
            selected_session: None,
            selected_pane: None,
            sort: SortKey::Cpu,
            sort_desc: true,
            filter: String::new(),
            filter_input: String::new(),
            input: None,
            search_input: String::new(),
            pane_search: None,
            pinned: Vec::new(),
            grid_cols: 2,
            grid_page: 0,
            grid_selected: 0,
            grid_geometry: (2, 1),
            frozen_pane: None,
            show_help: false,
            status: None,
            history: HistoryStore::new(),
            events: EventLog::new(),
            previews: HashMap::new(),
            term_size: (80, 24),
            overview_scroll: 0,
            overview_page_rows: 10,
            quit: false,
            dirty: true,
            observations: HashMap::new(),
            filter_backup: String::new(),
            hosts,
            latest,
            rx_preview,
            pending_requests: HashMap::new(),
            last_request: HashMap::new(),
            last_draw: Instant::now(),
            last_clock_draw: Instant::now(),
        }
    }

    pub fn set_status(&mut self, msg: impl Into<String>) {
        self.status = Some((msg.into(), Instant::now()));
        self.dirty = true;
    }

    /// Filter + sort the sessions of a snapshot (stable, id-based results).
    pub fn filtered_sorted<'a>(
        snap: &'a Snapshot,
        filter: &str,
        sort: SortKey,
        desc: bool,
    ) -> Vec<&'a SessionStats> {
        let needle = filter.trim().to_lowercase();
        let mut out: Vec<&SessionStats> = snap
            .sessions
            .iter()
            .filter(|s| {
                needle.is_empty()
                    || s.name.to_lowercase().contains(&needle)
                    || s.id.to_lowercase().contains(&needle)
            })
            .collect();
        out.sort_by(|a, b| {
            let ord = match sort {
                SortKey::Cpu => cmp_opt(a.cpu_pct, b.cpu_pct, desc),
                SortKey::Mem => cmp_opt(a.rss_bytes, b.rss_bytes, desc),
                SortKey::Gpu => cmp_opt(a.vram_bytes, b.vram_bytes, desc),
                SortKey::Name => {
                    let o = a.name.to_lowercase().cmp(&b.name.to_lowercase());
                    if desc {
                        o.reverse()
                    } else {
                        o
                    }
                }
            };
            ord.then_with(|| a.id.cmp(&b.id))
        });
        out
    }

    /// Session ids displayed as cards: pinned sessions when any are pinned,
    /// otherwise every visible session.
    pub fn grid_cards_from(
        snap: &Snapshot,
        pinned: &[String],
        filter: &str,
        sort: SortKey,
        desc: bool,
    ) -> Vec<String> {
        if pinned.is_empty() {
            return Self::filtered_sorted(snap, filter, sort, desc)
                .into_iter()
                .map(|s| s.id.clone())
                .collect();
        }
        let needle = filter.trim().to_lowercase();
        pinned
            .iter()
            .filter(|id| {
                snap.session(id)
                    .map(|s| {
                        needle.is_empty()
                            || s.name.to_lowercase().contains(&needle)
                            || s.id.to_lowercase().contains(&needle)
                    })
                    .unwrap_or(false)
            })
            .cloned()
            .collect()
    }

    /// Session ids currently shown in the overview table (filtered + sorted).
    pub fn visible_session_ids(&self) -> Vec<String> {
        match &self.snapshot {
            Some(snap) => Self::filtered_sorted(snap, &self.filter, self.sort, self.sort_desc)
                .into_iter()
                .map(|s| s.id.clone())
                .collect(),
            None => Vec::new(),
        }
    }

    pub fn grid_cards(&self) -> Vec<String> {
        match &self.snapshot {
            Some(snap) => {
                Self::grid_cards_from(snap, &self.pinned, &self.filter, self.sort, self.sort_desc)
            }
            None => Vec::new(),
        }
    }

    /// Cards visible per grid page (columns x rows).
    pub fn grid_page_size(&self) -> usize {
        (self.grid_geometry.0.max(1) * self.grid_geometry.1.max(1)).max(1)
    }

    /// Pane shown for the process list and previews.
    pub fn current_pane(&self) -> Option<&PaneStats> {
        let snap = self.snapshot.as_ref()?;
        if let Some(p) = self.selected_pane.as_ref().and_then(|id| snap.pane(id)) {
            return Some(p);
        }
        let sid = self.selected_session.as_ref()?;
        snap.active_pane_of_session(sid)
    }

    /// Pane whose preview the current view wants to show.
    pub fn preview_pane(&self) -> Option<&PaneStats> {
        let snap = self.snapshot.as_ref()?;
        self.preview_target_pane(snap)
    }

    /// Pane whose preview the current view needs (if any).
    fn preview_target_pane<'a>(&self, snap: &'a Snapshot) -> Option<&'a PaneStats> {
        if self.view == View::Inspector || self.expanded {
            if let Some(p) = self.selected_pane.as_ref().and_then(|id| snap.pane(id)) {
                return Some(p);
            }
        }
        self.selected_session
            .as_ref()
            .and_then(|sid| snap.active_pane_of_session(sid))
    }

    pub fn is_pinned(&self, session_id: &str) -> bool {
        self.pinned.iter().any(|p| p == session_id)
    }

    /// Age of the newest successful sample, or `None` when no sample has been
    /// received yet.
    ///
    /// `sample_ts_ms == 0` means "nothing collected" (a fresh error snapshot
    /// from a host that never answered), not "collected at the Unix epoch": the
    /// age must never be computed from it.
    pub fn snapshot_age_ms(&self) -> Option<u64> {
        self.snapshot
            .as_ref()
            .filter(|s| s.sample_ts_ms > 0)
            .map(|s| now_ms().saturating_sub(s.sample_ts_ms))
    }

    /// True once at least one successful sample has arrived.
    pub fn has_sample(&self) -> bool {
        self.snapshot
            .as_ref()
            .map(|s| s.sample_ts_ms > 0)
            .unwrap_or(false)
    }

    /// First connection error reported by a host, if any.
    ///
    /// This is the collector's original error message (for SSH: the OpenSSH
    /// exit status and its diagnostics), kept in the host entries and in the
    /// warnings of the snapshot.
    pub fn connection_error(&self) -> Option<String> {
        let snap = self.snapshot.as_ref()?;
        snap.hosts.iter().find_map(|h| h.error.clone())
    }

    /// True when more than one host is being monitored.
    pub fn is_multi_host(&self) -> bool {
        self.snapshot
            .as_ref()
            .map(|s| s.is_multi_host())
            .unwrap_or(false)
    }

    /// Error or staleness note for a host, if any (used to flag the HOST
    /// column and the header warning line).
    pub fn host_issue(&self, host_key: &str) -> Option<String> {
        let snap = self.snapshot.as_ref()?;
        let e = snap.host_entry(host_key)?;
        if let Some(err) = &e.error {
            return Some(err.clone());
        }
        if e.sample_ts_ms == 0 {
            return Some("waiting for first sample".to_string());
        }
        let age = now_ms().saturating_sub(e.sample_ts_ms);
        if age > self.settings.interval_ms.saturating_mul(3) {
            return Some(format!(
                "stale data ({} ago)",
                crate::format::fmt_age_ms(age)
            ));
        }
        None
    }

    /// Feed a snapshot for the first host (used by single-host tests).
    pub fn ingest_snapshot(&mut self, snap: Snapshot) {
        self.ingest_host_snapshot(0, snap);
    }

    /// Feed the latest snapshot of one host, rebuild the merged snapshot and
    /// update histories, events, selection and caches.
    pub fn ingest_host_snapshot(&mut self, index: usize, snap: Snapshot) {
        if index >= self.latest.len() {
            return;
        }
        self.latest[index] = Some(snap);
        self.rebuild_and_ingest();
    }

    /// Drain all per-host snapshot channels (non-blocking). Returns true when
    /// at least one new snapshot arrived.
    pub fn poll_hosts(&mut self) -> bool {
        let mut got = false;
        for (i, h) in self.hosts.iter().enumerate() {
            while let Ok(snap) = h.rx_snapshot.try_recv() {
                self.latest[i] = Some(snap);
                got = true;
            }
        }
        if got {
            self.rebuild_and_ingest();
        }
        got
    }

    fn rebuild_and_ingest(&mut self) {
        let snaps: Vec<Snapshot> = self.latest.iter().filter_map(|s| s.clone()).collect();
        if let Some(merged) = merge_snapshots(&snaps) {
            self.ingest_merged(merged);
        }
    }

    /// Accept a new (merged) snapshot: update histories, events, selection
    /// and caches.
    fn ingest_merged(&mut self, snap: Snapshot) {
        self.history.record(&snap);
        self.events
            .observe_snapshot(&snap, &self.settings.thresholds);

        let live: HashSet<String> = snap.sessions.iter().map(|s| s.id.clone()).collect();
        self.pinned.retain(|id| live.contains(id));

        // Preserve the selection by stable session id; fall back gracefully.
        let selection_alive = self
            .selected_session
            .as_ref()
            .map(|id| live.contains(id))
            .unwrap_or(false);
        if !selection_alive {
            let ids = Self::filtered_sorted(&snap, &self.filter, self.sort, self.sort_desc);
            self.selected_session = ids.first().map(|s| s.id.clone());
            self.selected_pane = None;
        }

        // Keep the selected pane inside the selected session (stable by id).
        let pane_in_session = match (&self.selected_session, &self.selected_pane) {
            (Some(sid), Some(pid)) => snap.panes_of_session(sid).iter().any(|p| p.id == *pid),
            _ => false,
        };
        if !pane_in_session {
            self.selected_pane = self
                .selected_session
                .as_ref()
                .and_then(|sid| snap.active_pane_of_session(sid))
                .map(|p| p.id.clone());
        }

        // Bound all per-pane bookkeeping to panes that still exist.
        let pane_ids: HashSet<String> = snap.panes.iter().map(|p| p.id.clone()).collect();
        self.pending_requests.retain(|p, _| pane_ids.contains(p));
        self.last_request.retain(|p, _| pane_ids.contains(p));
        self.observations.retain(|p, _| pane_ids.contains(p));
        self.previews.retain(|p, _| pane_ids.contains(p));
        if let Some(fp) = &self.frozen_pane {
            if !pane_ids.contains(fp) {
                self.frozen_pane = None;
            }
        }

        // Clamp grid pagination.
        let cards =
            Self::grid_cards_from(&snap, &self.pinned, &self.filter, self.sort, self.sort_desc);
        let page_size = self.grid_page_size();
        let pages = cards.len().div_ceil(page_size);
        if self.grid_page >= pages {
            self.grid_page = pages.saturating_sub(1);
        }
        if cards.is_empty() {
            self.grid_page = 0;
            self.grid_selected = 0;
        } else if self.grid_selected >= page_size {
            self.grid_selected = page_size - 1;
        }

        self.snapshot = Some(snap);
        self.dirty = true;
    }

    /// Store a preview, evicting the oldest unprotected entry when full.
    fn store_preview(&mut self, pane_id: String, entry: PreviewEntry) {
        if self.previews.len() >= MAX_PREVIEWS && !self.previews.contains_key(&pane_id) {
            let mut victim: Option<String> = None;
            let mut victim_ts = u64::MAX;
            for (id, e) in &self.previews {
                if self.selected_pane.as_deref() == Some(id.as_str())
                    || self.frozen_pane.as_deref() == Some(id.as_str())
                {
                    continue;
                }
                if e.ts_ms < victim_ts {
                    victim_ts = e.ts_ms;
                    victim = Some(id.clone());
                }
            }
            if let Some(v) = victim {
                self.previews.remove(&v);
            }
        }
        self.previews.insert(pane_id, entry);
    }

    /// Handle a completed (or failed) preview capture.
    pub fn on_preview(&mut self, done: PreviewDone) {
        self.pending_requests.remove(&done.pane_id);
        let now = done.ts_ms;

        // Terminal observation for activity heuristics and the event timeline.
        let hash = fnv1a_lines(&done.lines);
        let (output_changed, new_error, error_line) = {
            let obs = self.observations.entry(done.pane_id.clone()).or_default();
            let first = obs.last_hash.is_none();
            let changed = !first && obs.last_hash != Some(hash);
            if obs.last_hash != Some(hash) {
                obs.last_hash = Some(hash);
                obs.last_change_ms = now;
            }
            obs.captures = obs.captures.saturating_add(1);
            let hit = scan_lines_for_error(&done.lines, 25);
            let mut new_error = false;
            if hit.is_some() {
                let window = self.settings.thresholds.error_window_ms;
                if obs.error_ms == 0 || now.saturating_sub(obs.error_ms) > window {
                    new_error = true;
                }
                obs.error_ms = now;
            }
            (changed, new_error, hit)
        };

        if output_changed || new_error {
            let sid = self.snapshot.as_ref().and_then(|snap| {
                let pane = snap.pane(&done.pane_id)?;
                let sid = pane.session_ids.first()?.clone();
                snap.session(&sid)?;
                Some(sid)
            });
            if let Some(sid) = sid {
                if output_changed {
                    self.events.push(
                        now,
                        &sid,
                        EventKind::OutputChanged,
                        "terminal output changed".to_string(),
                    );
                }
                if new_error {
                    let msg = format!(
                        "possible error pattern observed: {}",
                        error_line
                            .as_deref()
                            .map(|l| crate::format::truncate(l, 80))
                            .unwrap_or_default()
                    );
                    self.events.push(now, &sid, EventKind::PossibleError, msg);
                }
            }
        }

        self.store_preview(
            done.pane_id.clone(),
            PreviewEntry {
                lines: done.lines,
                ts_ms: done.ts_ms,
                requested_lines: done.requested,
                error: done.error,
            },
        );
        self.dirty = true;
    }

    /// Periodic UI work: status expiry, stuck-request cleanup, preview
    /// scheduling and periodic redraw.
    pub fn tick(&mut self) {
        let now = Instant::now();
        if let Some((_, t)) = &self.status {
            if now.duration_since(*t) > Duration::from_secs(4) {
                self.status = None;
                self.dirty = true;
            }
        }
        self.pending_requests
            .retain(|_, t| now.duration_since(*t) < PREVIEW_TIMEOUT);
        self.schedule_previews();
        if self.last_clock_draw.elapsed() >= Duration::from_millis(CLOCK_REDRAW_MS) {
            self.dirty = true;
        }
    }

    /// Panes the current view wants previews for, in priority order:
    /// `(host_key, pane_id, lines_needed, min_interval_ms)`.
    fn wanted_previews(&self) -> Vec<(String, String, usize, u64)> {
        let Some(snap) = &self.snapshot else {
            return Vec::new();
        };
        let pi = self.settings.preview_interval_ms;
        let full = self.settings.preview_lines.max(1);
        let mk = |p: &PaneStats, lines: usize, interval: u64| {
            (p.host_key.clone(), p.id.clone(), lines, interval)
        };
        if self.expanded {
            return self
                .preview_target_pane(snap)
                .map(|p| vec![mk(p, full, pi)])
                .unwrap_or_default();
        }
        match self.view {
            View::Inspector => self
                .preview_target_pane(snap)
                .map(|p| vec![mk(p, full, pi)])
                .unwrap_or_default(),
            View::Overview => {
                let mut v = Vec::new();
                if let Some(sid) = &self.selected_session {
                    if let Some(p) = snap.active_pane_of_session(sid) {
                        v.push(mk(p, OVERVIEW_PREVIEW_LINES.min(full), pi.max(1000)));
                    }
                }
                v
            }
            View::Grid => {
                let mut v = Vec::new();
                for sid in self.grid_cards() {
                    if let Some(p) = snap.active_pane_of_session(&sid) {
                        v.push(mk(p, GRID_PREVIEW_LINES, GRID_PREVIEW_INTERVAL_MS));
                    }
                }
                v
            }
        }
    }

    /// Enqueue preview requests for visible panes, routing each request to the
    /// preview worker of the pane's host. Respects intervals and bounded
    /// channels; never blocks.
    pub fn schedule_previews(&mut self) {
        if self.snapshot.is_none() {
            return;
        }
        let now = Instant::now();
        let wall = now_ms();
        let wanted = self.wanted_previews();
        let mut sent = 0usize;
        for (host_key, pane_id, lines, interval_ms) in wanted {
            if sent >= MAX_IN_FLIGHT || self.pending_requests.len() >= MAX_IN_FLIGHT {
                break;
            }
            if self.frozen_pane.as_deref() == Some(pane_id.as_str()) {
                continue;
            }
            if self.pending_requests.contains_key(&pane_id) {
                continue;
            }
            if let Some(last) = self.last_request.get(&pane_id) {
                if (now.duration_since(*last).as_millis() as u64) < interval_ms {
                    continue;
                }
            }
            if let Some(entry) = self.previews.get(&pane_id) {
                let fresh = wall.saturating_sub(entry.ts_ms) < interval_ms;
                if entry.error.is_none() && fresh && entry.requested_lines >= lines {
                    continue;
                }
            }
            let Some(host) = self.hosts.iter().find(|h| h.key == host_key) else {
                continue;
            };
            let job = PreviewJob {
                pane_id: pane_id.clone(),
                lines,
                scrollback: if lines > 30 {
                    self.settings.preview_lines
                } else {
                    0
                },
            };
            match host.tx_preview.try_send(job) {
                Ok(()) => {
                    self.last_request.insert(pane_id.clone(), now);
                    self.pending_requests.insert(pane_id, now);
                    sent += 1;
                }
                Err(TrySendError::Full(_)) => break,
                Err(TrySendError::Disconnected(_)) => continue,
            }
        }
    }

    /// Apply a user-intent action.
    pub fn handle_action(&mut self, action: AppAction) {
        match action {
            AppAction::Quit => self.quit = true,
            AppAction::ToggleHelp => {
                self.show_help = !self.show_help;
                self.dirty = true;
            }
            AppAction::SetView(v) => self.set_view(v),
            AppAction::NextView => {
                let next = match self.view {
                    View::Overview => View::Grid,
                    View::Grid => View::Inspector,
                    View::Inspector => View::Overview,
                };
                self.set_view(next);
            }
            AppAction::Refresh => {
                for h in &self.hosts {
                    h.refresh.store(true, Ordering::Relaxed);
                }
                self.set_status("refresh requested");
            }
            AppAction::Sort(k) => {
                if self.sort == k {
                    self.sort_desc = !self.sort_desc;
                } else {
                    self.sort = k;
                    self.sort_desc = k != SortKey::Name;
                }
                self.set_status(format!(
                    "sorted by {} ({})",
                    self.sort.label(),
                    if self.sort_desc { "desc" } else { "asc" }
                ));
                self.after_reorder();
            }
            AppAction::BeginFilter => {
                self.input = Some(InputMode::Filter);
                self.filter_backup = self.filter.clone();
                self.filter_input = self.filter.clone();
                self.dirty = true;
            }
            AppAction::BeginPaneSearch => {
                if self.view == View::Inspector {
                    self.input = Some(InputMode::PaneSearch);
                    self.search_input = self.pane_search.clone().unwrap_or_default();
                    self.dirty = true;
                } else {
                    self.set_status("preview search is available in the inspector ([3])");
                }
            }
            AppAction::Pin => self.toggle_pin(),
            AppAction::Freeze => self.toggle_freeze(),
            AppAction::Expand => {
                if self.view == View::Grid {
                    self.set_status("expand is available in the overview and inspector");
                } else if self.view == View::Inspector || self.preview_pane().is_some() {
                    self.expanded = !self.expanded;
                    self.dirty = true;
                } else {
                    self.set_status("no pane selected to expand");
                }
            }
            AppAction::Back => self.go_back(),
            AppAction::Up => self.navigate(0, -1),
            AppAction::Down => self.navigate(0, 1),
            AppAction::Left => self.navigate(-1, 0),
            AppAction::Right => self.navigate(1, 0),
            AppAction::PageUp => self.page(-1),
            AppAction::PageDown => self.page(1),
            AppAction::Enter => self.open_inspector(),
            AppAction::Columns(d) => {
                let c = (self.grid_cols as i32 + d as i32).clamp(1, 4) as usize;
                if c != self.grid_cols {
                    self.grid_cols = c;
                    self.grid_page = 0;
                    self.grid_selected = 0;
                    self.set_status(format!("grid columns: {c}"));
                    self.dirty = true;
                }
            }
        }
    }

    fn set_view(&mut self, view: View) {
        if view == View::Inspector && self.view != View::Inspector {
            self.selected_pane = self
                .snapshot
                .as_ref()
                .and_then(|snap| {
                    self.selected_session
                        .as_ref()
                        .and_then(|sid| snap.active_pane_of_session(sid))
                })
                .map(|p| p.id.clone());
        }
        if view != View::Inspector {
            self.pane_search = None;
        }
        if view == View::Overview {
            self.expanded = false;
        }
        self.view = view;
        self.dirty = true;
    }

    /// Re-clamp selection after sorting or filtering changed the visible list.
    fn after_reorder(&mut self) {
        let ids = self.visible_session_ids();
        let still_visible = self
            .selected_session
            .as_ref()
            .map(|s| ids.contains(s))
            .unwrap_or(false);
        if !still_visible {
            self.selected_session = ids.first().cloned();
            self.selected_pane = None;
            if self.view == View::Inspector {
                if let Some(snap) = &self.snapshot {
                    self.selected_pane = self
                        .selected_session
                        .as_ref()
                        .and_then(|sid| snap.active_pane_of_session(sid))
                        .map(|p| p.id.clone());
                }
            }
        }
        self.grid_page = 0;
        self.grid_selected = 0;
        self.dirty = true;
    }

    pub fn move_selection(&mut self, delta: i64) {
        let ids = self.visible_session_ids();
        if ids.is_empty() {
            self.selected_session = None;
            return;
        }
        let idx = match self
            .selected_session
            .as_ref()
            .and_then(|s| ids.iter().position(|i| i == s))
        {
            Some(i) => (i as i64 + delta).clamp(0, ids.len() as i64 - 1) as usize,
            None => {
                if delta >= 0 {
                    0
                } else {
                    ids.len() - 1
                }
            }
        };
        self.selected_session = Some(ids[idx].clone());
        self.selected_pane = None;
        if self.view == View::Inspector {
            if let Some(snap) = &self.snapshot {
                self.selected_pane = snap.active_pane_of_session(&ids[idx]).map(|p| p.id.clone());
            }
        }
        self.dirty = true;
    }

    fn grid_selected_session(&self) -> Option<String> {
        let cards = self.grid_cards();
        let idx = self.grid_page * self.grid_page_size() + self.grid_selected;
        cards.get(idx).cloned()
    }

    fn grid_navigate(&mut self, dx: i8, dy: i8) {
        let cards = self.grid_cards();
        let (cols, rows) = (self.grid_geometry.0.max(1), self.grid_geometry.1.max(1));
        let page_size = cols * rows;
        if cards.is_empty() {
            self.grid_selected = 0;
            return;
        }
        let page_start = self.grid_page * page_size;
        let on_page = cards.len().saturating_sub(page_start).min(page_size);
        if on_page == 0 {
            self.grid_selected = 0;
            return;
        }
        let cur = self.grid_selected.min(on_page - 1);
        let mut row = (cur / cols) as i32 + dy as i32;
        let mut col = (cur % cols) as i32 + dx as i32;
        if col < 0 {
            if row > 0 {
                row -= 1;
                col = cols as i32 - 1;
            } else {
                col = 0;
            }
        } else if col >= cols as i32 {
            row += 1;
            col = 0;
        }
        if row < 0 {
            row = 0;
            col = 0;
        }
        let mut idx = row as usize * cols + col as usize;
        if idx >= on_page {
            idx = on_page - 1;
        }
        if idx != self.grid_selected {
            self.grid_selected = idx;
            self.dirty = true;
        }
        if let Some(sid) = cards.get(page_start + self.grid_selected) {
            self.selected_session = Some(sid.clone());
        }
    }

    fn grid_page_move(&mut self, dir: i64) {
        let cards = self.grid_cards();
        let page_size = self.grid_page_size();
        let pages = cards.len().div_ceil(page_size).max(1) as i64;
        let next = (self.grid_page as i64 + dir).clamp(0, pages - 1) as usize;
        if next != self.grid_page {
            self.grid_page = next;
            self.grid_selected = 0;
            self.dirty = true;
        }
        if pages > 1 {
            self.set_status(format!("grid page {}/{}", self.grid_page + 1, pages));
        }
    }

    fn inspector_pane_ids(&self) -> Vec<String> {
        let Some(snap) = &self.snapshot else {
            return Vec::new();
        };
        let Some(sid) = &self.selected_session else {
            return Vec::new();
        };
        snap.panes_of_session(sid)
            .iter()
            .map(|p| p.id.clone())
            .collect()
    }

    fn inspector_move_pane(&mut self, delta: i64) {
        let ids = self.inspector_pane_ids();
        if ids.is_empty() {
            return;
        }
        let cur = self
            .selected_pane
            .as_ref()
            .and_then(|p| ids.iter().position(|i| i == p))
            .unwrap_or(0);
        let idx = (cur as i64 + delta).clamp(0, ids.len() as i64 - 1) as usize;
        if self.selected_pane.as_deref() != Some(ids[idx].as_str()) {
            self.selected_pane = Some(ids[idx].clone());
            self.dirty = true;
        }
    }

    fn inspector_move_window(&mut self, dir: i8) {
        let target = {
            let Some(snap) = &self.snapshot else {
                return;
            };
            let Some(sid) = &self.selected_session else {
                return;
            };
            let windows = snap.windows_of_session(sid);
            if windows.is_empty() {
                return;
            }
            let cur_win = self
                .selected_pane
                .as_ref()
                .and_then(|pid| snap.pane(pid))
                .map(|p| p.window_id.clone());
            let cur_idx = match &cur_win {
                Some(w) => windows.iter().position(|x| &x.id == w).unwrap_or(0),
                None => 0,
            };
            let next = (cur_idx as i32 + dir as i32).clamp(0, windows.len() as i32 - 1) as usize;
            let wid = windows[next].id.clone();
            snap.panes_of_session(sid)
                .into_iter()
                .find(|p| p.window_id == wid)
                .map(|p| p.id.clone())
        };
        if let Some(pid) = target {
            if self.selected_pane.as_deref() != Some(pid.as_str()) {
                self.selected_pane = Some(pid);
                self.dirty = true;
            }
        }
    }

    fn navigate(&mut self, dx: i8, dy: i8) {
        match self.view {
            View::Overview => {
                if dy != 0 {
                    self.move_selection(dy as i64);
                }
            }
            View::Grid => self.grid_navigate(dx, dy),
            View::Inspector => {
                if dy != 0 {
                    self.inspector_move_pane(dy as i64);
                }
                if dx != 0 {
                    self.inspector_move_window(dx);
                }
            }
        }
    }

    fn page(&mut self, dir: i64) {
        match self.view {
            View::Overview => {
                let step = self.overview_page_rows.max(1) as i64;
                self.move_selection(dir * step);
            }
            View::Grid => self.grid_page_move(dir),
            View::Inspector => self.inspector_move_pane(dir * 8),
        }
    }

    fn open_inspector(&mut self) {
        match self.view {
            View::Grid => {
                if let Some(sid) = self.grid_selected_session() {
                    self.selected_session = Some(sid);
                    self.set_view(View::Inspector);
                }
            }
            View::Overview => {
                if self.selected_session.is_some() {
                    self.set_view(View::Inspector);
                }
            }
            View::Inspector => {}
        }
    }

    fn go_back(&mut self) {
        if self.show_help {
            self.show_help = false;
            self.dirty = true;
            return;
        }
        if self.expanded {
            self.expanded = false;
            self.dirty = true;
            return;
        }
        if self.view != View::Overview {
            self.set_view(View::Overview);
            return;
        }
        if !self.filter.is_empty() {
            self.filter.clear();
            self.filter_input.clear();
            self.after_reorder();
            self.set_status("filter cleared");
        }
    }

    fn session_name(&self, sid: &str) -> Option<String> {
        self.snapshot.as_ref()?.session(sid).map(|s| s.name.clone())
    }

    /// Session the current view is pointing at: the grid cursor in the Live
    /// Grid, the highlighted session everywhere else. (`grid_selected_session`
    /// alone would act on the first card, which in the Overview is not
    /// necessarily the highlighted row once something is pinned.)
    fn view_selected_session(&self) -> Option<String> {
        match self.view {
            View::Grid => self.grid_selected_session(),
            _ => self
                .selected_session
                .clone()
                .or_else(|| self.grid_selected_session()),
        }
    }

    fn toggle_pin(&mut self) {
        let Some(sid) = self.view_selected_session() else {
            self.set_status("no session selected");
            return;
        };
        let name = self.session_name(&sid).unwrap_or_else(|| sid.clone());
        if let Some(pos) = self.pinned.iter().position(|p| p == &sid) {
            self.pinned.remove(pos);
            self.set_status(format!("unpinned {name}"));
        } else if self.pinned.len() >= MAX_PINNED {
            self.set_status(format!("pin limit reached ({MAX_PINNED} sessions)"));
        } else {
            self.pinned.push(sid.clone());
            self.set_status(format!("pinned {name}"));
        }
        let cards = self.grid_cards();
        let page_size = self.grid_page_size();
        if cards.is_empty() {
            self.grid_page = 0;
            self.grid_selected = 0;
        } else if self.grid_selected >= page_size {
            self.grid_selected = page_size - 1;
        }
        self.dirty = true;
    }

    fn toggle_freeze(&mut self) {
        let target = match self.view {
            View::Inspector => self.current_pane().map(|p| p.id.clone()),
            _ => self.view_selected_session().and_then(|sid| {
                self.snapshot
                    .as_ref()
                    .and_then(|s| s.active_pane_of_session(&sid))
                    .map(|p| p.id.clone())
            }),
        };
        match target {
            Some(pid) => {
                if self.frozen_pane.as_deref() == Some(pid.as_str()) {
                    self.frozen_pane = None;
                    self.set_status("preview resumed");
                } else {
                    self.frozen_pane = Some(pid.clone());
                    self.set_status(format!("preview frozen for {pid} (Space resumes)"));
                }
            }
            None => self.set_status("no pane to freeze"),
        }
        self.dirty = true;
    }

    /// Recompute pane and session activity indicators from the latest
    /// snapshot plus observed terminal changes and error observations.
    pub fn recompute_activity(&mut self) {
        let Some(snap) = self.snapshot.as_mut() else {
            return;
        };
        let now = now_ms();
        let t = &self.settings.thresholds;
        for p in snap.panes.iter_mut() {
            let obs = self.observations.get(&p.id);
            let observed = obs.map(|o| o.captures > 0).unwrap_or(false);
            let sig = Signals {
                cpu_pct: p.cpu_pct,
                rss_bytes: p.rss_bytes,
                output_observed: observed,
                secs_since_change: obs
                    .filter(|_| observed)
                    .map(|o| now.saturating_sub(o.last_change_ms) / 1000),
                error_secs_ago: obs
                    .and_then(|o| (o.error_ms > 0).then(|| now.saturating_sub(o.error_ms) / 1000)),
            };
            p.activity = classify(&sig, t);
        }

        // Per-window aggregates of observed output signals.
        let mut win: HashMap<String, (bool, Option<u64>, Option<u64>)> = HashMap::new();
        for p in &snap.panes {
            let obs = self.observations.get(&p.id);
            let e = win
                .entry(p.window_id.clone())
                .or_insert((false, None, None));
            if let Some(o) = obs {
                if o.captures > 0 {
                    e.0 = true;
                    let since = now.saturating_sub(o.last_change_ms) / 1000;
                    e.1 = Some(e.1.map(|v| v.min(since)).unwrap_or(since));
                    if o.error_ms > 0 {
                        let ago = now.saturating_sub(o.error_ms) / 1000;
                        e.2 = Some(e.2.map(|v| v.min(ago)).unwrap_or(ago));
                    }
                }
            }
        }

        let mut sigs: Vec<(String, Signals)> = Vec::with_capacity(snap.sessions.len());
        for s in &snap.sessions {
            let mut observed = false;
            let mut since: Option<u64> = None;
            let mut err: Option<u64> = None;
            for w in snap.windows.iter().filter(|w| w.session_id == s.id) {
                if let Some((o, cs, ce)) = win.get(&w.id) {
                    observed |= *o;
                    if let Some(v) = cs {
                        since = Some(since.map(|m: u64| m.min(*v)).unwrap_or(*v));
                    }
                    if let Some(v) = ce {
                        err = Some(err.map(|m: u64| m.min(*v)).unwrap_or(*v));
                    }
                }
            }
            sigs.push((
                s.id.clone(),
                Signals {
                    cpu_pct: s.cpu_pct,
                    rss_bytes: s.rss_bytes,
                    output_observed: observed,
                    secs_since_change: since,
                    error_secs_ago: err,
                },
            ));
        }
        for (id, sig) in sigs {
            if let Some(s) = snap.session_mut(&id) {
                s.activity = classify(&sig, t);
            }
        }
    }

    /// Translate a key press into an action (works while no text input is open).
    pub fn map_key(&self, key: KeyEvent) -> Option<AppAction> {
        let a = match key.code {
            KeyCode::Char('q') => AppAction::Quit,
            KeyCode::Char('?') => AppAction::ToggleHelp,
            KeyCode::Char('1') => AppAction::SetView(View::Overview),
            KeyCode::Char('2') => AppAction::SetView(View::Grid),
            KeyCode::Char('3') => AppAction::SetView(View::Inspector),
            KeyCode::Tab => AppAction::NextView,
            KeyCode::Char('r') => AppAction::Refresh,
            KeyCode::Char('c') => AppAction::Sort(SortKey::Cpu),
            KeyCode::Char('m') => AppAction::Sort(SortKey::Mem),
            KeyCode::Char('g') => AppAction::Sort(SortKey::Gpu),
            KeyCode::Char('n') => AppAction::Sort(SortKey::Name),
            KeyCode::Char('/') => {
                if self.view == View::Inspector {
                    AppAction::BeginPaneSearch
                } else {
                    AppAction::BeginFilter
                }
            }
            KeyCode::Char('p') => AppAction::Pin,
            KeyCode::Char(' ') => AppAction::Freeze,
            KeyCode::Char('z') => AppAction::Expand,
            KeyCode::Esc => AppAction::Back,
            KeyCode::Up | KeyCode::Char('k') => AppAction::Up,
            KeyCode::Down | KeyCode::Char('j') => AppAction::Down,
            KeyCode::Left | KeyCode::Char('h') => AppAction::Left,
            KeyCode::Right | KeyCode::Char('l') => AppAction::Right,
            KeyCode::PageUp => AppAction::PageUp,
            KeyCode::PageDown => AppAction::PageDown,
            KeyCode::Enter => AppAction::Enter,
            KeyCode::Char('[') => AppAction::Columns(-1),
            KeyCode::Char(']') => AppAction::Columns(1),
            _ => return None,
        };
        Some(a)
    }

    /// Raw key event entry point (called from the event loop).
    pub fn on_key(&mut self, key: KeyEvent) {
        if key.modifiers.contains(KeyModifiers::CONTROL)
            && matches!(key.code, KeyCode::Char('c') | KeyCode::Char('C'))
        {
            self.quit = true;
            return;
        }
        if self.show_help {
            self.show_help = false;
            self.dirty = true;
            if matches!(key.code, KeyCode::Char('q')) {
                self.quit = true;
            }
            return;
        }
        if self.input.is_some() {
            self.on_input_key(key);
            return;
        }
        if let Some(action) = self.map_key(key) {
            self.handle_action(action);
        }
    }

    fn on_input_key(&mut self, key: KeyEvent) {
        let Some(mode) = self.input else { return };
        match key.code {
            KeyCode::Char(c) => {
                match mode {
                    InputMode::Filter => {
                        self.filter_input.push(c);
                        self.filter = self.filter_input.clone();
                    }
                    InputMode::PaneSearch => self.search_input.push(c),
                }
                self.dirty = true;
            }
            KeyCode::Backspace => {
                match mode {
                    InputMode::Filter => {
                        self.filter_input.pop();
                        self.filter = self.filter_input.clone();
                    }
                    InputMode::PaneSearch => {
                        self.search_input.pop();
                    }
                }
                self.dirty = true;
            }
            KeyCode::Enter => {
                match mode {
                    InputMode::Filter => {
                        self.filter = self.filter_input.trim().to_string();
                        self.after_reorder();
                        if self.filter.is_empty() {
                            self.set_status("filter cleared");
                        } else {
                            self.set_status(format!("filter: {}", self.filter));
                        }
                    }
                    InputMode::PaneSearch => {
                        let s = self.search_input.trim().to_string();
                        self.pane_search = if s.is_empty() { None } else { Some(s) };
                        self.dirty = true;
                    }
                }
                self.input = None;
            }
            KeyCode::Esc => {
                if mode == InputMode::Filter {
                    self.filter = self.filter_backup.clone();
                    self.after_reorder();
                }
                self.input = None;
                self.dirty = true;
            }
            _ => {}
        }
    }

    /// Main UI loop: poll keys, drain worker channels, tick, draw.
    fn event_loop(&mut self, terminal: &mut Terminal<CrosstermBackend<Stdout>>) -> io::Result<()> {
        let mut last_tick = Instant::now();
        loop {
            if event::poll(Duration::from_millis(POLL_MS))? {
                match event::read()? {
                    Event::Key(key) if key.kind == KeyEventKind::Press => self.on_key(key),
                    Event::Resize(_, _) => self.dirty = true,
                    _ => {}
                }
            }
            self.poll_hosts();
            while let Ok(done) = self.rx_preview.try_recv() {
                self.on_preview(done);
            }
            if last_tick.elapsed() >= Duration::from_millis(100) {
                last_tick = Instant::now();
                self.tick();
            }
            if self.dirty && self.last_draw.elapsed() >= Duration::from_millis(DRAW_INTERVAL_MS) {
                self.recompute_activity();
                terminal.draw(|f| ui::draw(f, self))?;
                self.dirty = false;
                self.last_draw = Instant::now();
                self.last_clock_draw = Instant::now();
            }
            if self.quit {
                break;
            }
        }
        Ok(())
    }
}

/// Order two optional metric values; `None` always sorts last.
fn cmp_opt<T: PartialOrd>(a: Option<T>, b: Option<T>, desc: bool) -> std::cmp::Ordering {
    use std::cmp::Ordering;
    match (a, b) {
        (Some(x), Some(y)) => {
            let o = x.partial_cmp(&y).unwrap_or(Ordering::Equal);
            if desc {
                o.reverse()
            } else {
                o
            }
        }
        (Some(_), None) => Ordering::Less,
        (None, Some(_)) => Ordering::Greater,
        (None, None) => Ordering::Equal,
    }
}

/// 64-bit FNV-1a over preview lines (cheap content-change detection).
fn fnv1a_lines(lines: &[String]) -> u64 {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for line in lines {
        for b in line.as_bytes() {
            h ^= *b as u64;
            h = h.wrapping_mul(0x0000_0100_0000_01b3);
        }
        h ^= 0xff;
        h = h.wrapping_mul(0x0000_0100_0000_01b3);
    }
    h
}

/// Restore the terminal as far as possible (used by the panic hook).
pub fn restore_terminal_best_effort() {
    let _ = disable_raw_mode();
    let mut out = io::stdout();
    let _ = execute!(out, LeaveAlternateScreen, Show);
}

/// RAII guard for the alternate screen and raw mode.
struct TerminalSession {
    terminal: Terminal<CrosstermBackend<Stdout>>,
}

impl TerminalSession {
    fn enter() -> io::Result<Self> {
        enable_raw_mode()?;
        let mut stdout = io::stdout();
        if let Err(e) = execute!(stdout, EnterAlternateScreen, Hide) {
            let _ = disable_raw_mode();
            return Err(e);
        }
        let backend = CrosstermBackend::new(stdout);
        let terminal = match Terminal::new(backend) {
            Ok(t) => t,
            Err(e) => {
                restore_terminal_best_effort();
                return Err(e);
            }
        };
        // `Terminal::clear` is intentionally not used: it queries the cursor
        // position, which some terminals and pseudo-terminals (CI, `script`,
        // minimal consoles) do not answer. Entering the alternate screen has
        // already cleared it, and the first draw repaints every cell.
        Ok(Self { terminal })
    }
}

impl Drop for TerminalSession {
    fn drop(&mut self) {
        let _ = disable_raw_mode();
        let _ = execute!(self.terminal.backend_mut(), LeaveAlternateScreen, Show);
        let _ = self.terminal.show_cursor();
    }
}

/// Backend of one host collector thread.
enum CollectorBackend {
    Local(CollectorConfig),
    Ssh(SshCollectorConfig),
}

impl CollectorBackend {
    fn interval_ms(&self) -> u64 {
        match self {
            CollectorBackend::Local(c) => c.interval_ms,
            CollectorBackend::Ssh(c) => c.interval_ms,
        }
    }

    fn build(&self) -> Box<dyn Collector> {
        match self {
            CollectorBackend::Local(c) => Box::new(LocalCollector::new(c.clone())),
            CollectorBackend::Ssh(c) => Box::new(SshCollector::new(c.clone())),
        }
    }
}

/// Spawn the sampling thread of one host. Snapshots are published through a
/// bounded (capacity 1) channel: the newest sample wins and the UI is never
/// blocked.
fn spawn_host_collector(
    backend: CollectorBackend,
    stop: Arc<AtomicBool>,
) -> (Receiver<Snapshot>, Arc<AtomicBool>, JoinHandle<()>) {
    let (tx, rx) = mpsc::sync_channel::<Snapshot>(1);
    let refresh = Arc::new(AtomicBool::new(false));
    let refresh_thread = refresh.clone();
    let stop_thread = stop.clone();
    let interval_ms = backend.interval_ms().max(50);
    let handle = thread::Builder::new()
        .name("muxito-collect".into())
        .spawn(move || {
            let mut collector = backend.build();
            // Warm-up sample: establishes CPU baselines so the first delivered
            // snapshot already contains counter differences.
            let _ = collector.sample();
            let mut due = Instant::now() + Duration::from_millis(150);
            loop {
                loop {
                    if stop_thread.load(Ordering::Relaxed) {
                        return;
                    }
                    let now = Instant::now();
                    if now >= due {
                        break;
                    }
                    if refresh_thread.swap(false, Ordering::Relaxed) {
                        break;
                    }
                    let remaining = due - now;
                    thread::sleep(remaining.min(Duration::from_millis(25)));
                }
                if stop_thread.load(Ordering::Relaxed) {
                    return;
                }
                let snap = collector.sample();
                let _ = tx.try_send(snap); // drop if the UI is behind
                due = Instant::now() + Duration::from_millis(interval_ms);
            }
        })
        .expect("failed to spawn collector thread");
    (rx, refresh, handle)
}

/// Preview capture backend of one host.
enum PreviewBackend {
    Local(TmuxClient),
    Ssh(SshTarget),
}

impl PreviewBackend {
    fn capture(&self, pane_id: &str, scrollback: usize) -> Result<String, String> {
        match self {
            PreviewBackend::Local(tmux) => tmux
                .capture_pane(pane_id, scrollback)
                .map_err(|e| e.to_string()),
            PreviewBackend::Ssh(target) => target.capture_pane(pane_id, scrollback),
        }
    }
}

/// Spawn the preview worker of one host. Requests are bounded (capacity 2,
/// `try_send`); results are sent to the shared result channel that the UI
/// drains every loop turn.
fn spawn_preview_worker(
    backend: PreviewBackend,
    stop: Arc<AtomicBool>,
    done_tx: Sender<PreviewDone>,
) -> (SyncSender<PreviewJob>, JoinHandle<()>) {
    let (tx, rx) = mpsc::sync_channel::<PreviewJob>(2);
    let handle = thread::Builder::new()
        .name("muxito-preview".into())
        .spawn(move || loop {
            let job = match rx.recv_timeout(Duration::from_millis(200)) {
                Ok(j) => j,
                Err(mpsc::RecvTimeoutError::Timeout) => {
                    if stop.load(Ordering::Relaxed) {
                        break;
                    }
                    continue;
                }
                Err(mpsc::RecvTimeoutError::Disconnected) => break,
            };
            if stop.load(Ordering::Relaxed) {
                break;
            }
            let result = backend.capture(&job.pane_id, job.scrollback);
            let done = match result {
                Ok(text) => PreviewDone {
                    pane_id: job.pane_id,
                    requested: job.lines,
                    lines: sanitize_text(&text, job.lines, DEFAULT_MAX_LINE_CHARS),
                    ts_ms: now_ms(),
                    error: None,
                },
                Err(e) => PreviewDone {
                    pane_id: job.pane_id,
                    requested: job.lines,
                    lines: Vec::new(),
                    ts_ms: now_ms(),
                    error: Some(e),
                },
            };
            if done_tx.send(done).is_err() {
                break;
            }
        })
        .expect("failed to spawn preview thread");
    (tx, handle)
}

/// Run the interactive dashboard until the user quits.
pub fn run(settings: Settings) -> Result<(), String> {
    let stop = Arc::new(AtomicBool::new(false));
    let (done_tx, done_rx) = mpsc::channel::<PreviewDone>();
    let mut links: Vec<HostLink> = Vec::new();
    let mut collectors: Vec<JoinHandle<()>> = Vec::new();
    let mut previews: Vec<JoinHandle<()>> = Vec::new();
    let mut ssh_targets: Vec<SshTarget> = Vec::new();

    for target in &settings.targets {
        match target {
            HostTarget::Local => {
                let cfg = CollectorConfig {
                    socket: settings.socket.clone(),
                    interval_ms: settings.interval_ms,
                    topology_interval_ms: settings.topology_interval_ms,
                    gpu_interval_ms: settings.gpu_interval_ms,
                    enable_gpu: settings.enable_gpu,
                    thresholds: settings.thresholds.clone(),
                };
                let (rx, refresh, h) =
                    spawn_host_collector(CollectorBackend::Local(cfg), stop.clone());
                let tmux = TmuxClient::new(settings.socket.clone());
                let (txp, h2) = spawn_preview_worker(
                    PreviewBackend::Local(tmux),
                    stop.clone(),
                    done_tx.clone(),
                );
                links.push(HostLink {
                    key: "local".to_string(),
                    rx_snapshot: rx,
                    refresh,
                    tx_preview: txp,
                });
                collectors.push(h);
                previews.push(h2);
            }
            HostTarget::Ssh {
                destination,
                port,
                tag,
                display,
            } => {
                let t = SshTarget::new(destination.clone(), *port, tag.clone(), display.clone());
                // Interactive authentication (password / passphrase / host key
                // confirmation) happens here, on the user's terminal, before
                // the dashboard takes over the screen.
                eprintln!("{BIN}: connecting to {} over ssh ...", t.display);
                if let Err(e) = t.ensure_master() {
                    eprintln!("{BIN}: warning: {e}");
                }
                let cfg = SshCollectorConfig {
                    target: t.clone(),
                    interval_ms: settings.interval_ms,
                    topology_interval_ms: settings.topology_interval_ms,
                    gpu_interval_ms: settings.gpu_interval_ms,
                    enable_gpu: settings.enable_gpu,
                    thresholds: settings.thresholds.clone(),
                };
                let (rx, refresh, h) =
                    spawn_host_collector(CollectorBackend::Ssh(cfg), stop.clone());
                let (txp, h2) = spawn_preview_worker(
                    PreviewBackend::Ssh(t.clone()),
                    stop.clone(),
                    done_tx.clone(),
                );
                links.push(HostLink {
                    key: t.tag.clone(),
                    rx_snapshot: rx,
                    refresh,
                    tx_preview: txp,
                });
                collectors.push(h);
                previews.push(h2);
                ssh_targets.push(t);
            }
        }
    }
    drop(done_tx);

    let mut app = App::new(settings, links, done_rx);

    // Restore the terminal on panic as well as on normal exit.
    let default_hook = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        restore_terminal_best_effort();
        default_hook(info);
    }));

    let mut session =
        TerminalSession::enter().map_err(|e| format!("failed to initialise terminal: {e}"))?;
    let result = app.event_loop(&mut session.terminal);
    drop(session); // leaves the alternate screen and disables raw mode
    stop.store(true, Ordering::Relaxed);
    for h in collectors {
        let _ = h.join();
    }
    for h in previews {
        let _ = h.join();
    }
    // Close only the SSH master connections (and control sockets) muxito owns.
    for t in &ssh_targets {
        t.close_master();
    }
    cleanup_control_dir();
    result.map_err(|e| format!("terminal error: {e}"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cli::Settings;
    use crate::engine::activity::Thresholds;
    use crate::model::{SessionStats, TmuxWindow};
    use ratatui::crossterm::event::{KeyCode, KeyEvent, KeyModifiers};

    fn test_settings() -> Settings {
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

    fn session(id: &str, name: &str, cpu: Option<f32>) -> SessionStats {
        SessionStats {
            id: id.to_string(),
            name: name.to_string(),
            cpu_pct: cpu,
            rss_bytes: Some(1024 * 1024),
            created: 0,
            ..Default::default()
        }
    }

    /// Build a synthetic snapshot with one window and `panes_per_session`
    /// panes per session (ids derived from the index).
    fn snapshot(sessions: Vec<SessionStats>, panes_per_session: usize) -> Snapshot {
        let mut windows = Vec::new();
        let mut panes = Vec::new();
        let mut out_sessions = Vec::new();
        for (i, mut s) in sessions.into_iter().enumerate() {
            let win_id = format!("@{i}");
            windows.push(TmuxWindow {
                id: win_id.clone(),
                session_id: s.id.clone(),
                index: 0,
                name: "main".into(),
                active: true,
                pane_count: panes_per_session,
            });
            let mut first_pane = None;
            for j in 0..panes_per_session {
                let pid = format!("%{}", i * 10 + j);
                if j == 0 {
                    first_pane = Some(pid.clone());
                }
                panes.push(PaneStats {
                    id: pid,
                    window_id: win_id.clone(),
                    session_ids: vec![s.id.clone()],
                    index: j as u32,
                    pid: Some(1000 + (i * 10 + j) as u32),
                    command: format!("cmd{j}"),
                    active: j == 0,
                    activity: crate::model::Activity::Quiet,
                    ..Default::default()
                });
            }
            s.window_count = 1;
            s.pane_count = panes_per_session;
            s.active_pane = first_pane;
            out_sessions.push(s);
        }
        Snapshot {
            sample_ts_ms: 1,
            sessions: out_sessions,
            panes,
            windows,
            ..Default::default()
        }
    }

    fn test_app(snap: Snapshot) -> App {
        let (_tx_snap, rx_snap) = mpsc::sync_channel::<Snapshot>(1);
        let (tx_prev, _rx_prev) = mpsc::sync_channel::<PreviewJob>(2);
        let (_tx_done, rx_done) = mpsc::channel::<PreviewDone>();
        let link = HostLink {
            key: "local".to_string(),
            rx_snapshot: rx_snap,
            refresh: Arc::new(AtomicBool::new(false)),
            tx_preview: tx_prev,
        };
        let mut app = App::new(test_settings(), vec![link], rx_done);
        app.ingest_snapshot(snap);
        app
    }

    fn key(code: KeyCode) -> KeyEvent {
        KeyEvent::new(code, KeyModifiers::NONE)
    }

    fn three_sessions() -> Snapshot {
        snapshot(
            vec![
                session("$1", "alpha", Some(10.0)),
                session("$2", "beta", Some(50.0)),
                session("$3", "gamma", Some(5.0)),
            ],
            2,
        )
    }

    #[test]
    fn default_sort_is_cpu_descending_and_selection_is_stable() {
        let mut app = test_app(three_sessions());
        assert_eq!(app.visible_session_ids(), vec!["$2", "$1", "$3"]);
        assert_eq!(app.selected_session.as_deref(), Some("$2"));

        // Move the cursor to alpha, then re-sort and refresh: alpha stays selected.
        app.handle_action(AppAction::Down);
        assert_eq!(app.selected_session.as_deref(), Some("$1"));
        app.handle_action(AppAction::Sort(SortKey::Name));
        assert_eq!(app.visible_session_ids(), vec!["$1", "$2", "$3"]);
        assert_eq!(app.selected_session.as_deref(), Some("$1"));

        let mut changed = three_sessions();
        changed.sessions[0].cpu_pct = Some(900.0);
        app.ingest_snapshot(changed);
        app.handle_action(AppAction::Sort(SortKey::Cpu));
        assert_eq!(app.visible_session_ids(), vec!["$1", "$2", "$3"]);
        assert_eq!(app.selected_session.as_deref(), Some("$1"));
    }

    #[test]
    fn unavailable_cpu_sorts_last_in_both_directions() {
        let snap = snapshot(
            vec![
                session("$1", "a", Some(10.0)),
                session("$2", "b", None),
                session("$3", "c", Some(5.0)),
            ],
            1,
        );
        let mut app = test_app(snap);
        assert_eq!(app.visible_session_ids(), vec!["$1", "$3", "$2"]);
        app.handle_action(AppAction::Sort(SortKey::Cpu)); // toggle to ascending
        assert_eq!(app.visible_session_ids(), vec!["$3", "$1", "$2"]);
    }

    #[test]
    fn filtering_narrows_the_list_and_esc_restores_it() {
        let mut app = test_app(three_sessions());
        app.handle_action(AppAction::BeginFilter);
        assert_eq!(app.input, Some(InputMode::Filter));
        app.on_key(key(KeyCode::Char('b')));
        app.on_key(key(KeyCode::Char('e')));
        app.on_key(key(KeyCode::Enter));
        assert_eq!(app.input, None);
        assert_eq!(app.filter, "be");
        assert_eq!(app.visible_session_ids(), vec!["$2"]);
        assert_eq!(app.selected_session.as_deref(), Some("$2"));

        // Esc clears the filter and the full list returns.
        app.on_key(key(KeyCode::Esc));
        assert!(app.filter.is_empty());
        assert_eq!(app.visible_session_ids().len(), 3);

        // Cancelling an edit restores the previous filter.
        app.handle_action(AppAction::BeginFilter);
        app.on_key(key(KeyCode::Char('g')));
        assert_eq!(app.visible_session_ids(), vec!["$3"]);
        app.on_key(key(KeyCode::Esc));
        assert!(app.filter.is_empty());
        assert_eq!(app.input, None);
    }

    #[test]
    fn pinning_controls_grid_cards_and_is_bounded() {
        let mut app = test_app(three_sessions());
        app.handle_action(AppAction::Pin); // pins the selected session ($2 beta)
        assert_eq!(app.pinned, vec!["$2".to_string()]);
        assert_eq!(app.grid_cards(), vec!["$2"]);
        app.handle_action(AppAction::Pin); // unpin
        assert!(app.pinned.is_empty());
        assert_eq!(app.grid_cards(), vec!["$2", "$1", "$3"]);
    }

    #[test]
    fn pin_and_freeze_follow_the_overview_selection() {
        let mut app = test_app(three_sessions());
        app.handle_action(AppAction::Down);
        let first = app.selected_session.clone().expect("selection");
        assert_ne!(first, app.grid_selected_session().expect("card"));
        app.handle_action(AppAction::Pin);
        assert_eq!(app.pinned, vec![first.clone()]);
        // Moving on and pinning again adds the newly selected session instead
        // of toggling the first card.
        app.handle_action(AppAction::Down);
        let second = app.selected_session.clone().expect("selection");
        assert_ne!(first, second);
        app.handle_action(AppAction::Pin);
        assert_eq!(app.pinned.len(), 2);
        assert!(app.pinned.contains(&second));
        // Freeze targets the highlighted session's pane, not the first card.
        app.handle_action(AppAction::Freeze);
        let pane = app.preview_pane().map(|p| p.id.clone());
        assert!(pane.is_some());
        assert_eq!(app.frozen_pane, pane);
    }

    #[test]
    fn expand_works_in_the_overview_without_visiting_the_inspector() {
        let mut app = test_app(three_sessions());
        assert!(app.preview_pane().is_some());
        app.handle_action(AppAction::Expand);
        assert!(app.expanded, "z expands the overview preview");
        app.handle_action(AppAction::Back);
        assert!(!app.expanded);
    }

    #[test]
    fn freezing_toggles_the_preview_of_the_selected_pane() {
        let mut app = test_app(three_sessions());
        app.handle_action(AppAction::Freeze);
        assert_eq!(app.frozen_pane.as_deref(), Some("%10"));
        app.handle_action(AppAction::Freeze);
        assert_eq!(app.frozen_pane, None);
    }

    #[test]
    fn grid_paging_moves_pages_and_reports_status() {
        let snap = snapshot(
            vec![
                session("$1", "s1", Some(5.0)),
                session("$2", "s2", Some(4.0)),
                session("$3", "s3", Some(3.0)),
                session("$4", "s4", Some(2.0)),
                session("$5", "s5", Some(1.0)),
            ],
            1,
        );
        let mut app = test_app(snap);
        // Default grid geometry is 2 columns x 1 row -> 2 cards per page.
        app.grid_geometry = (2, 1);
        app.handle_action(AppAction::SetView(View::Grid));
        assert_eq!(app.grid_page_size(), 2);
        assert_eq!(app.grid_page, 0);
        app.handle_action(AppAction::PageDown);
        assert_eq!(app.grid_page, 1);
        assert_eq!(app.grid_selected, 0);
        assert_eq!(
            app.status.as_ref().map(|(m, _)| m.as_str()),
            Some("grid page 2/3")
        );
        app.handle_action(AppAction::PageDown);
        assert_eq!(app.grid_page, 2);
        app.handle_action(AppAction::PageDown); // clamped on the last page
        assert_eq!(app.grid_page, 2);
        app.handle_action(AppAction::PageUp);
        assert_eq!(app.grid_page, 1);
    }

    #[test]
    fn inspector_navigates_panes_without_attaching() {
        let mut app = test_app(three_sessions());
        app.handle_action(AppAction::SetView(View::Inspector));
        assert_eq!(app.view, View::Inspector);
        assert_eq!(app.selected_pane.as_deref(), Some("%10"));
        app.handle_action(AppAction::Down);
        assert_eq!(app.selected_pane.as_deref(), Some("%11"));
        app.handle_action(AppAction::Down);
        assert_eq!(app.selected_pane.as_deref(), Some("%11")); // clamped
        app.handle_action(AppAction::Up);
        assert_eq!(app.selected_pane.as_deref(), Some("%10"));
    }

    #[test]
    fn disappearing_session_moves_selection_and_prunes_state() {
        let mut app = test_app(three_sessions());
        app.handle_action(AppAction::Pin);
        app.ingest_snapshot(snapshot(vec![session("$1", "alpha", Some(1.0))], 1));
        assert_eq!(app.selected_session.as_deref(), Some("$1"));
        assert!(app.pinned.is_empty(), "pins of gone sessions are pruned");
        assert_eq!(app.grid_cards(), vec!["$1"]);
    }

    #[test]
    fn preview_cache_is_bounded_and_evicts_oldest_entries() {
        let mut app = test_app(three_sessions());
        for i in 0..(MAX_PREVIEWS as u64 + 8) {
            app.on_preview(PreviewDone {
                pane_id: format!("%{}", 100 + i),
                requested: 10,
                lines: vec![format!("line {i}")],
                ts_ms: 1_000 + i,
                error: None,
            });
        }
        assert_eq!(app.previews.len(), MAX_PREVIEWS);
        assert!(app
            .previews
            .contains_key(&format!("%{}", 100 + MAX_PREVIEWS + 7)));
    }

    #[test]
    fn preview_observations_drive_output_change_and_error_events() {
        let mut app = test_app(three_sessions());
        let pane = "%0".to_string();
        app.on_preview(PreviewDone {
            pane_id: pane.clone(),
            requested: 10,
            lines: vec!["starting".into()],
            ts_ms: 1_000,
            error: None,
        });
        // The first capture is only a baseline: no output-change/error event.
        let first: Vec<EventKind> = app
            .events
            .events_for_session("$1", 10)
            .into_iter()
            .map(|e| e.kind)
            .collect();
        assert!(!first.contains(&EventKind::OutputChanged));
        assert!(!first.contains(&EventKind::PossibleError));

        app.on_preview(PreviewDone {
            pane_id: pane,
            requested: 10,
            lines: vec!["starting".into(), "error: boom".into()],
            ts_ms: 2_000,
            error: None,
        });
        let kinds: Vec<EventKind> = app
            .events
            .events_for_session("$1", 10)
            .into_iter()
            .map(|e| e.kind)
            .collect();
        assert!(kinds.contains(&EventKind::OutputChanged));
        assert!(kinds.contains(&EventKind::PossibleError));
    }

    #[test]
    fn key_map_covers_documented_controls() {
        let app = test_app(three_sessions());
        let mapped = |code| app.map_key(key(code));
        assert_eq!(mapped(KeyCode::Char('q')), Some(AppAction::Quit));
        assert_eq!(mapped(KeyCode::Char('?')), Some(AppAction::ToggleHelp));
        assert_eq!(
            mapped(KeyCode::Char('1')),
            Some(AppAction::SetView(View::Overview))
        );
        assert_eq!(
            mapped(KeyCode::Char('2')),
            Some(AppAction::SetView(View::Grid))
        );
        assert_eq!(
            mapped(KeyCode::Char('3')),
            Some(AppAction::SetView(View::Inspector))
        );
        assert_eq!(
            mapped(KeyCode::Char('c')),
            Some(AppAction::Sort(SortKey::Cpu))
        );
        assert_eq!(
            mapped(KeyCode::Char('m')),
            Some(AppAction::Sort(SortKey::Mem))
        );
        assert_eq!(
            mapped(KeyCode::Char('g')),
            Some(AppAction::Sort(SortKey::Gpu))
        );
        assert_eq!(
            mapped(KeyCode::Char('n')),
            Some(AppAction::Sort(SortKey::Name))
        );
        assert_eq!(mapped(KeyCode::Char('/')), Some(AppAction::BeginFilter));
        assert_eq!(mapped(KeyCode::Char('p')), Some(AppAction::Pin));
        assert_eq!(mapped(KeyCode::Char(' ')), Some(AppAction::Freeze));
        assert_eq!(mapped(KeyCode::Char('r')), Some(AppAction::Refresh));
        assert_eq!(mapped(KeyCode::Char('j')), Some(AppAction::Down));
        assert_eq!(mapped(KeyCode::Char('k')), Some(AppAction::Up));
        assert_eq!(mapped(KeyCode::Up), Some(AppAction::Up));
        assert_eq!(mapped(KeyCode::Enter), Some(AppAction::Enter));
        assert_eq!(mapped(KeyCode::Esc), Some(AppAction::Back));
        assert_eq!(mapped(KeyCode::PageDown), Some(AppAction::PageDown));
        assert_eq!(mapped(KeyCode::Char('x')), None);
    }

    #[test]
    fn help_and_ctrl_c_behave() {
        let mut app = test_app(three_sessions());
        app.on_key(key(KeyCode::Char('?')));
        assert!(app.show_help);
        app.on_key(key(KeyCode::Char('x')));
        assert!(!app.show_help);
        app.on_key(KeyEvent::new(KeyCode::Char('c'), KeyModifiers::CONTROL));
        assert!(app.quit);
    }

    #[test]
    fn multi_host_ingest_merges_hosts_and_routes_previews() {
        use crate::model::HostEntry;
        let now = now_ms();
        let mut local = snapshot(vec![session("$0", "alpha", Some(10.0))], 1);
        local.sample_ts_ms = now;
        local.combined.cpu_pct = 10.0;
        local.host_key = "local".into();
        local.host_label = "laptop".into();
        local.hosts = vec![HostEntry {
            key: "local".into(),
            label: "laptop".into(),
            destination: None,
            error: None,
            sample_ts_ms: now,
            is_remote: false,
        }];
        for s in local.sessions.iter_mut() {
            s.host_key = "local".into();
            s.host_label = "laptop".into();
        }
        for p in local.panes.iter_mut() {
            p.host_key = "local".into();
            p.host_label = "laptop".into();
        }

        let mut remote = snapshot(vec![session("hpc|$0", "beta", Some(50.0))], 1);
        remote.sample_ts_ms = now;
        remote.combined.cpu_pct = 50.0;
        remote.host_key = "hpc".into();
        remote.host_label = "hpc-node".into();
        remote.is_remote = true;
        remote.hosts = vec![HostEntry {
            key: "hpc".into(),
            label: "hpc-node".into(),
            destination: Some("u@hpc:22".into()),
            error: None,
            sample_ts_ms: now,
            is_remote: true,
        }];
        remote.sessions[0].host_key = "hpc".into();
        remote.sessions[0].host_label = "hpc-node".into();
        remote.sessions[0].active_pane = Some("hpc|%0".into());
        remote.panes[0].id = "hpc|%0".into();
        remote.panes[0].host_key = "hpc".into();
        remote.panes[0].host_label = "hpc-node".into();

        let (_tx_l, rx_l) = mpsc::sync_channel::<Snapshot>(1);
        let (tx_prev_l, rx_prev_l) = mpsc::sync_channel::<PreviewJob>(2);
        let (_tx_r, rx_r) = mpsc::sync_channel::<Snapshot>(1);
        let (tx_prev_r, rx_prev_r) = mpsc::sync_channel::<PreviewJob>(2);
        let (_tx_done, rx_done) = mpsc::channel::<PreviewDone>();
        let links = vec![
            HostLink {
                key: "local".into(),
                rx_snapshot: rx_l,
                refresh: Arc::new(AtomicBool::new(false)),
                tx_preview: tx_prev_l,
            },
            HostLink {
                key: "hpc".into(),
                rx_snapshot: rx_r,
                refresh: Arc::new(AtomicBool::new(false)),
                tx_preview: tx_prev_r,
            },
        ];
        let mut app = App::new(test_settings(), links, rx_done);
        app.ingest_host_snapshot(0, local);
        app.ingest_host_snapshot(1, remote);

        let snap = app.snapshot.as_ref().unwrap();
        assert!(snap.is_multi_host());
        assert_eq!(snap.hosts.len(), 2);
        assert!(snap.session("$0").is_some());
        assert!(snap.session("hpc|$0").is_some());
        assert_eq!(snap.sessions.len(), 2);
        assert!((snap.combined.cpu_pct - 60.0).abs() < 0.01);
        // Ingesting a second host keeps the previously selected session.
        assert_eq!(app.selected_session.as_deref(), Some("$0"));
        // The remote session has the highest CPU and is first in the list.
        app.move_selection(-1);
        assert_eq!(app.selected_session.as_deref(), Some("hpc|$0"));
        // Preview requests are routed to the preview worker of that host.
        app.schedule_previews();
        let job = rx_prev_r
            .recv_timeout(Duration::from_millis(200))
            .expect("remote preview job");
        assert_eq!(job.pane_id, "hpc|%0");
        assert!(rx_prev_l.try_recv().is_err());
        // Moving the selection to the local session routes previews locally.
        app.move_selection(1);
        assert_eq!(app.selected_session.as_deref(), Some("$0"));
        app.last_request.clear();
        app.pending_requests.clear();
        app.schedule_previews();
        let job = rx_prev_l
            .recv_timeout(Duration::from_millis(200))
            .expect("local preview job");
        assert_eq!(job.pane_id, "%0");
        assert_eq!(app.host_issue("hpc"), None);
    }

    #[test]
    fn host_errors_are_reported_per_host() {
        use crate::model::HostEntry;
        let now = now_ms();
        let mut local = snapshot(vec![session("$0", "alpha", Some(10.0))], 1);
        local.sample_ts_ms = now;
        local.host_key = "local".into();
        local.host_label = "laptop".into();
        local.hosts = vec![HostEntry {
            key: "local".into(),
            label: "laptop".into(),
            destination: None,
            error: None,
            sample_ts_ms: now,
            is_remote: false,
        }];
        let remote = Snapshot {
            host_key: "hpc".into(),
            host_label: "hpc-node".into(),
            is_remote: true,
            hosts: vec![HostEntry {
                key: "hpc".into(),
                label: "hpc-node".into(),
                destination: Some("u@hpc:22".into()),
                error: Some("ssh: connection refused".into()),
                sample_ts_ms: 0,
                is_remote: true,
            }],
            warnings: vec!["hpc-node: ssh: connection refused".into()],
            sample_ts_ms: 1,
            ..Snapshot::default()
        };
        let (_tx_l, rx_l) = mpsc::sync_channel::<Snapshot>(1);
        let (tx_prev_l, _rx_prev_l) = mpsc::sync_channel::<PreviewJob>(2);
        let (_tx_r, rx_r) = mpsc::sync_channel::<Snapshot>(1);
        let (tx_prev_r, _rx_prev_r) = mpsc::sync_channel::<PreviewJob>(2);
        let (_tx_done, rx_done) = mpsc::channel::<PreviewDone>();
        let links = vec![
            HostLink {
                key: "local".into(),
                rx_snapshot: rx_l,
                refresh: Arc::new(AtomicBool::new(false)),
                tx_preview: tx_prev_l,
            },
            HostLink {
                key: "hpc".into(),
                rx_snapshot: rx_r,
                refresh: Arc::new(AtomicBool::new(false)),
                tx_preview: tx_prev_r,
            },
        ];
        let mut app = App::new(test_settings(), links, rx_done);
        app.ingest_host_snapshot(0, local);
        app.ingest_host_snapshot(1, remote);
        let snap = app.snapshot.as_ref().unwrap();
        assert!(snap.is_multi_host());
        assert_eq!(snap.sessions.len(), 1, "local sessions keep working");
        assert!(app
            .host_issue("hpc")
            .unwrap()
            .contains("connection refused"));
        assert_eq!(app.host_issue("local"), None);
        assert!(snap
            .warnings
            .iter()
            .any(|w| w.contains("connection refused")));
    }
}
