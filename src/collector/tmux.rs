//! tmux topology discovery and read-only pane previews.
//!
//! Only read-only tmux commands are used (`list-*`, `capture-pane`, `-V`).
//! Nothing here attaches to a session or sends input to a pane.
//! `capture-pane` uses plain `-p` output (no `-e`), so tmux does not emit
//! colour/escape sequences; captured text is sanitized again by
//! [`crate::sanitize`] before it reaches the UI.

use std::fmt;
use std::path::PathBuf;
use std::process::{Command, Stdio};

use crate::model::{now_ms, TmuxPane, TmuxSession, TmuxWindow, Topology};

const FMT_SESSIONS: &str =
    "#{session_id}\u{1f}#{session_name}\u{1f}#{session_created}\u{1f}#{session_attached}";
const FMT_WINDOWS: &str = "#{window_id}\u{1f}#{session_id}\u{1f}#{window_index}\u{1f}#{window_name}\u{1f}#{window_active}\u{1f}#{window_panes}";
const FMT_PANES: &str = "#{pane_id}\u{1f}#{window_id}\u{1f}#{session_id}\u{1f}#{pane_index}\u{1f}#{pane_pid}\u{1f}#{pane_current_command}\u{1f}#{pane_current_path}\u{1f}#{pane_active}\u{1f}#{pane_width}\u{1f}#{pane_height}\u{1f}#{pane_in_mode}\u{1f}#{pane_dead}\u{1f}#{pane_title}";

/// Maximum number of scrollback lines requested from `capture-pane`.
pub const MAX_SCROLLBACK: usize = 2000;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TmuxError {
    /// The `tmux` executable is not available.
    NotFound,
    /// No tmux server is running on the selected socket (not an error for
    /// discovery: it simply means zero sessions).
    NoServer,
    /// The command failed for another reason.
    Command { code: Option<i32>, stderr: String },
    /// Spawning the process failed.
    Io(String),
    /// Output could not be parsed.
    Parse(String),
}

impl fmt::Display for TmuxError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            TmuxError::NotFound => write!(f, "tmux executable not found in PATH"),
            TmuxError::NoServer => write!(f, "no tmux server running"),
            TmuxError::Command { code, stderr } => {
                let msg = stderr.trim();
                match code {
                    Some(c) => write!(f, "tmux failed (exit {c}): {msg}"),
                    None => write!(f, "tmux failed: {msg}"),
                }
            }
            TmuxError::Io(e) => write!(f, "failed to run tmux: {e}"),
            TmuxError::Parse(e) => write!(f, "could not parse tmux output: {e}"),
        }
    }
}

impl std::error::Error for TmuxError {}

/// Classify a tmux stderr message as "no server" (normal empty state).
fn is_no_server(stderr: &str) -> bool {
    let s = stderr.to_ascii_lowercase();
    s.contains("no server running")
        || s.contains("error connecting to")
        || s.contains("no sessions")
        || s.contains("no current session")
}

/// Client for one tmux server (default socket, or an explicit socket path).
#[derive(Debug, Clone)]
pub struct TmuxClient {
    socket: Option<PathBuf>,
}

impl TmuxClient {
    pub fn new(socket: Option<PathBuf>) -> Self {
        Self { socket }
    }

    /// Human readable server identity ("default" or the socket path).
    pub fn label(&self) -> String {
        match &self.socket {
            Some(p) => p.display().to_string(),
            None => {
                // Inside tmux, $TMUX is "socket_path,server_pid,session_index".
                let env = std::env::var("TMUX").unwrap_or_default();
                match env.split(',').next() {
                    Some(p) if !p.is_empty() => p.to_string(),
                    _ => "default".to_string(),
                }
            }
        }
    }

    fn command(&self) -> Command {
        let mut cmd = Command::new("tmux");
        if let Some(sock) = &self.socket {
            cmd.arg("-S").arg(sock);
        }
        cmd.stdin(Stdio::null());
        cmd
    }

    /// Run a read-only tmux command and return its stdout.
    fn run(&self, args: &[&str]) -> Result<String, TmuxError> {
        let out = self.command().args(args).output().map_err(|e| {
            if e.kind() == std::io::ErrorKind::NotFound {
                TmuxError::NotFound
            } else {
                TmuxError::Io(e.to_string())
            }
        })?;
        if out.status.success() {
            return Ok(String::from_utf8_lossy(&out.stdout).into_owned());
        }
        let stderr = String::from_utf8_lossy(&out.stderr).into_owned();
        if is_no_server(&stderr) {
            return Err(TmuxError::NoServer);
        }
        Err(TmuxError::Command {
            code: out.status.code(),
            stderr,
        })
    }

    /// `tmux -V` output without the leading `tmux ` prefix (e.g. `3.6`), if
    /// tmux is available.
    pub fn version(&self) -> Option<String> {
        self.run(&["-V"])
            .ok()
            .map(|s| s.trim().trim_start_matches("tmux ").to_string())
    }

    /// Discover sessions, windows and panes in three read-only calls.
    ///
    /// A missing server yields an empty (but successful) topology. A missing
    /// tmux executable or an unexpected error is returned to the caller.
    pub fn discover(&self) -> Result<Topology, TmuxError> {
        let sessions_raw = match self.run(&["list-sessions", "-F", FMT_SESSIONS]) {
            Ok(s) => s,
            Err(TmuxError::NoServer) => {
                return Ok(Topology {
                    ts_ms: now_ms(),
                    ..Topology::default()
                })
            }
            Err(e) => return Err(e),
        };
        let sessions = parse_sessions(&sessions_raw)?;
        if sessions.is_empty() {
            return Ok(Topology {
                ts_ms: now_ms(),
                ..Topology::default()
            });
        }
        let windows = match self.run(&["list-windows", "-a", "-F", FMT_WINDOWS]) {
            Ok(s) => parse_windows(&s)?,
            Err(TmuxError::NoServer) => Vec::new(),
            Err(e) => return Err(e),
        };
        let panes = match self.run(&["list-panes", "-a", "-F", FMT_PANES]) {
            Ok(s) => parse_panes(&s)?,
            Err(TmuxError::NoServer) => Vec::new(),
            Err(e) => return Err(e),
        };
        Ok(Topology {
            ts_ms: now_ms(),
            sessions,
            windows,
            panes,
        })
    }

    /// Capture the visible content plus up to `scrollback` history lines of a
    /// pane. Read-only: `capture-pane -p` never modifies the pane.
    pub fn capture_pane(&self, pane_id: &str, scrollback: usize) -> Result<String, TmuxError> {
        let scrollback = scrollback.min(MAX_SCROLLBACK);
        let start = format!("-{}", scrollback);
        let args: Vec<&str> = if scrollback == 0 {
            vec!["capture-pane", "-p", "-t", pane_id]
        } else {
            vec![
                "capture-pane",
                "-p",
                "-J",
                "-t",
                pane_id,
                "-S",
                start.as_str(),
            ]
        };
        self.run(&args)
    }
}

/// Parse `tmux list-sessions -F FMT_SESSIONS` output.
pub fn parse_sessions(raw: &str) -> Result<Vec<TmuxSession>, TmuxError> {
    let mut out = Vec::new();
    for line in raw.lines().filter(|l| !l.trim().is_empty()) {
        let f: Vec<&str> = line.split('\u{1f}').collect();
        if f.len() != 4 {
            return Err(TmuxError::Parse(format!(
                "session line with {} fields (expected 4): {line:?}",
                f.len()
            )));
        }
        out.push(TmuxSession {
            id: f[0].to_string(),
            name: f[1].to_string(),
            created: f[2].parse().unwrap_or(0),
            attached: f[3].trim() == "1",
        });
    }
    Ok(out)
}

/// Parse `tmux list-windows -a -F FMT_WINDOWS` output (one entry per
/// session/window link).
pub fn parse_windows(raw: &str) -> Result<Vec<TmuxWindow>, TmuxError> {
    let mut out = Vec::new();
    for line in raw.lines().filter(|l| !l.trim().is_empty()) {
        let f: Vec<&str> = line.split('\u{1f}').collect();
        if f.len() != 6 {
            return Err(TmuxError::Parse(format!(
                "window line with {} fields (expected 6): {line:?}",
                f.len()
            )));
        }
        out.push(TmuxWindow {
            id: f[0].to_string(),
            session_id: f[1].to_string(),
            index: f[2].parse().unwrap_or(0),
            name: f[3].to_string(),
            active: f[4].trim() == "1",
            pane_count: f[5].parse().unwrap_or(0),
        });
    }
    Ok(out)
}

/// Parse `tmux list-panes -a -F FMT_PANES` output.
pub fn parse_panes(raw: &str) -> Result<Vec<TmuxPane>, TmuxError> {
    let mut out = Vec::new();
    for line in raw.lines().filter(|l| !l.trim().is_empty()) {
        let f: Vec<&str> = line.split('\u{1f}').collect();
        if f.len() != 13 {
            return Err(TmuxError::Parse(format!(
                "pane line with {} fields (expected 13): {line:?}",
                f.len()
            )));
        }
        let pid = f[4].trim().parse::<u32>().ok().filter(|p| *p != 0);
        out.push(TmuxPane {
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
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn line(fields: &[&str]) -> String {
        fields.join("\u{1f}")
    }

    #[test]
    fn parses_sessions() {
        let raw = format!(
            "{}\n{}\n",
            line(&["$0", "work", "1700000000", "1"]),
            line(&["$1", "with space", "1700000100", "0"]),
        );
        let s = parse_sessions(&raw).unwrap();
        assert_eq!(s.len(), 2);
        assert_eq!(s[0].id, "$0");
        assert_eq!(s[0].name, "work");
        assert_eq!(s[0].created, 1700000000);
        assert!(s[0].attached);
        assert_eq!(s[1].name, "with space");
        assert!(!s[1].attached);
    }

    #[test]
    fn parses_empty_session_list() {
        assert!(parse_sessions("").unwrap().is_empty());
        assert!(parse_sessions("\n\n").unwrap().is_empty());
        assert!(parse_windows("").unwrap().is_empty());
        assert!(parse_panes("").unwrap().is_empty());
    }

    #[test]
    fn rejects_malformed_lines() {
        assert!(parse_sessions("garbage").is_err());
        assert!(parse_windows("a\u{1f}b").is_err());
        assert!(parse_panes("a\u{1f}b").is_err());
    }

    #[test]
    fn parses_window_links_including_shared_windows() {
        let raw = format!(
            "{}\n{}\n",
            line(&["@0", "$0", "0", "editor", "1", "2"]),
            line(&["@0", "$1", "0", "editor", "0", "2"]),
        );
        let w = parse_windows(&raw).unwrap();
        assert_eq!(w.len(), 2);
        assert_eq!(w[0].id, "@0");
        assert_eq!(w[0].session_id, "$0");
        assert!(w[0].active);
        assert_eq!(w[1].session_id, "$1");
        assert!(!w[1].active);
    }

    #[test]
    fn parses_panes_with_spaces_in_command_and_title() {
        let raw = line(&[
            "%3",
            "@0",
            "$0",
            "1",
            "4242",
            "python3 train.py",
            "/home/user/my project",
            "1",
            "120",
            "40",
            "0",
            "0",
            "title (with parens)",
        ]);
        let p = parse_panes(&raw).unwrap();
        assert_eq!(p.len(), 1);
        let p = &p[0];
        assert_eq!(p.id, "%3");
        assert_eq!(p.window_id, "@0");
        assert_eq!(p.index, 1);
        assert_eq!(p.pid, Some(4242));
        assert_eq!(p.command, "python3 train.py");
        assert_eq!(p.path, "/home/user/my project");
        assert!(p.active);
        assert_eq!((p.width, p.height), (120, 40));
        assert!(!p.in_mode);
        assert!(!p.dead);
        assert_eq!(p.title, "title (with parens)");
    }

    #[test]
    fn pane_pid_zero_is_unavailable() {
        let raw = line(&[
            "%0", "@0", "$0", "0", "0", "bash", "/", "1", "80", "24", "0", "1", "",
        ]);
        let p = parse_panes(&raw).unwrap();
        assert_eq!(p[0].pid, None);
        assert!(p[0].dead);
    }

    #[test]
    fn no_server_messages_are_classified() {
        assert!(is_no_server(
            "no server running on /tmp/tmux-1000/default\n"
        ));
        assert!(is_no_server(
            "error connecting to /tmp/x (No such file or directory)"
        ));
        assert!(!is_no_server("unknown command: foo"));
    }

    #[test]
    fn topology_detects_shared_windows_and_pane_owners() {
        let topo = Topology {
            ts_ms: 1,
            sessions: Vec::new(),
            windows: vec![
                TmuxWindow {
                    id: "@0".into(),
                    session_id: "$0".into(),
                    index: 1,
                    ..Default::default()
                },
                TmuxWindow {
                    id: "@1".into(),
                    session_id: "$0".into(),
                    index: 0,
                    ..Default::default()
                },
                TmuxWindow {
                    id: "@1".into(),
                    session_id: "$1".into(),
                    index: 0,
                    ..Default::default()
                },
            ],
            panes: vec![
                TmuxPane {
                    id: "%0".into(),
                    window_id: "@0".into(),
                    index: 0,
                    ..Default::default()
                },
                TmuxPane {
                    id: "%1".into(),
                    window_id: "@1".into(),
                    index: 1,
                    ..Default::default()
                },
            ],
        };
        assert_eq!(
            topo.sessions_of_pane("%1"),
            vec!["$0".to_string(), "$1".to_string()]
        );
        assert_eq!(topo.sessions_of_pane("%0"), vec!["$0".to_string()]);
        assert!(topo.sessions_of_pane("%9").is_empty());
    }
}
