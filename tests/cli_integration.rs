//! End-to-end CLI tests.
//!
//! Every test that needs a real tmux server creates an isolated server on a
//! private socket under the system temp directory and cleans it up again, so
//! the user's own tmux sessions are never touched. Tests that need `tmux`
//! skip gracefully when it is not installed.

// Local monitoring (and with it a local tmux server) only exists on Linux and
// macOS; on Windows muxito is remote-only, so these tests are compiled out there.
#![cfg(any(target_os = "linux", target_os = "macos"))]
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use serde_json::Value;

const BIN: &str = env!("CARGO_BIN_EXE_muxito");

static COUNTER: AtomicU32 = AtomicU32::new(0);

fn unique_socket(tag: &str) -> PathBuf {
    let n = COUNTER.fetch_add(1, Ordering::Relaxed);
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.subsec_nanos())
        .unwrap_or(0);
    std::env::temp_dir().join(format!(
        "muxito-it-{tag}-{}-{n}-{nanos}.sock",
        std::process::id()
    ))
}

fn tmux_available() -> bool {
    Command::new("tmux")
        .arg("-V")
        .output()
        .map(|o| o.status.success())
        .unwrap_or(false)
}

/// An isolated tmux server that is killed when the guard is dropped.
struct IsolatedServer {
    socket: PathBuf,
    started: bool,
}

impl IsolatedServer {
    fn start(tag: &str) -> Option<Self> {
        if !tmux_available() {
            eprintln!("skipping: tmux is not installed");
            return None;
        }
        let socket = unique_socket(tag);
        // The tmux server exits when its last session closes, so a bootstrap
        // session keeps it alive for the duration of the test.
        let out = Command::new("tmux")
            .arg("-S")
            .arg(&socket)
            .args([
                "new-session",
                "-d",
                "-s",
                "bootstrap",
                "-x",
                "80",
                "-y",
                "24",
                "sleep",
                "120",
            ])
            .output()
            .ok()?;
        if !out.status.success() {
            eprintln!(
                "skipping: could not start isolated tmux server: {}",
                String::from_utf8_lossy(&out.stderr)
            );
            return None;
        }
        Some(Self {
            socket,
            started: true,
        })
    }

    fn tmux(&mut self, args: &[&str]) -> Output {
        Command::new("tmux")
            .arg("-S")
            .arg(&self.socket)
            .args(args)
            .output()
            .expect("tmux command")
    }

    fn run(&self, args: &[&str]) -> Output {
        Command::new(BIN)
            .arg("--socket")
            .arg(&self.socket)
            .args(["--no-gpu"])
            .args(args)
            .output()
            .expect("muxito command")
    }
}

impl Drop for IsolatedServer {
    fn drop(&mut self) {
        if self.started {
            let _ = Command::new("tmux")
                .arg("-S")
                .arg(&self.socket)
                .args(["kill-server"])
                .output();
            // tmux can leave the socket file behind after `kill-server`.
            let _ = std::fs::remove_file(&self.socket);
        }
    }
}

fn stdout_of(out: &Output) -> String {
    String::from_utf8_lossy(&out.stdout).into_owned()
}

fn stderr_of(out: &Output) -> String {
    String::from_utf8_lossy(&out.stderr).into_owned()
}

fn json_of(out: &Output) -> Value {
    let text = stdout_of(out);
    serde_json::from_str(&text)
        .unwrap_or_else(|e| panic!("invalid JSON ({e}): output was:\n{text}"))
}

fn path_without_tmux() -> PathBuf {
    Path::new("/nonexistent-muxito-test-bin").to_path_buf()
}

#[test]
fn help_and_version_are_available() {
    let out = Command::new(BIN)
        .arg("--help")
        .output()
        .expect("run muxito");
    assert!(out.status.success());
    let text = stdout_of(&out);
    assert!(text.contains("read-only"), "help text:\n{text}");
    assert!(text.contains("--socket"), "help text:\n{text}");
    assert!(text.contains("all") && text.contains("search"));

    let out = Command::new(BIN)
        .arg("--version")
        .output()
        .expect("run muxito");
    assert!(out.status.success());
    assert_eq!(
        stdout_of(&out).trim(),
        format!("muxito {}", env!("CARGO_PKG_VERSION"))
    );
    assert!(text.contains("--host") && text.contains("--hosts") && text.contains("--port"));
}

#[test]
fn invalid_arguments_fail_with_clear_errors() {
    let out = Command::new(BIN)
        .args(["--interval", "1", "list"])
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(1));
    assert!(stderr_of(&out).contains("--interval"));

    let out = Command::new(BIN).arg("--nope").output().unwrap();
    assert_eq!(out.status.code(), Some(2), "clap usage errors exit with 2");
    assert!(!stderr_of(&out).is_empty());

    let out = Command::new(BIN).arg("--json").output().unwrap();
    assert_eq!(out.status.code(), Some(1));
    assert!(stderr_of(&out).contains("--json"));
}

#[test]
fn missing_tmux_is_reported_but_not_fatal() {
    let socket = unique_socket("notmux");
    let out = Command::new(BIN)
        .env("PATH", path_without_tmux())
        .arg("--socket")
        .arg(&socket)
        .args(["--no-gpu", "list"])
        .output()
        .unwrap();
    assert!(out.status.success(), "stderr: {}", stderr_of(&out));
    assert!(stdout_of(&out).contains("No tmux sessions"));
    assert!(
        stderr_of(&out).contains("tmux"),
        "expected a tmux warning, got: {}",
        stderr_of(&out)
    );
}

#[test]
fn empty_socket_reports_no_sessions_and_graceful_gpu_state() {
    let socket = unique_socket("empty");
    let out = Command::new(BIN)
        .arg("--socket")
        .arg(&socket)
        .args(["--no-gpu", "list", "--json"])
        .output()
        .unwrap();
    assert!(out.status.success(), "stderr: {}", stderr_of(&out));
    let v = json_of(&out);
    assert_eq!(v["kind"], "list");
    assert_eq!(v["sessions"].as_array().map(|a| a.len()), Some(0));

    // Without --no-gpu the GPU state must be one of the graceful states.
    let out = Command::new(BIN)
        .arg("--socket")
        .arg(&socket)
        .args(["all", "--json"])
        .output()
        .unwrap();
    assert!(out.status.success(), "stderr: {}", stderr_of(&out));
    let v = json_of(&out);
    let state = v["gpu"]["state"].as_str().unwrap_or("");
    assert!(
        matches!(state, "disabled" | "unavailable" | "ready"),
        "unexpected gpu state: {state}"
    );
    assert_eq!(v["combined"]["session_count"], 0);
}

#[test]
fn isolated_server_discovery_lifecycle_and_accounting() {
    let Some(mut server) = IsolatedServer::start("life") else {
        return;
    };
    // A session whose pane keeps two child processes alive for a while.
    let out = server.tmux(&[
        "new-session",
        "-d",
        "-s",
        "alpha",
        "sh",
        "-c",
        "echo hello-from-muxito; sleep 120 & sleep 120 & wait",
    ]);
    assert!(
        out.status.success(),
        "tmux new-session failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );

    let out = server.run(&["list", "--json"]);
    assert!(out.status.success(), "stderr: {}", stderr_of(&out));
    let v = json_of(&out);
    let sessions = v["sessions"].as_array().expect("sessions array");
    assert_eq!(sessions.len(), 2, "bootstrap session + alpha");
    let alpha = sessions
        .iter()
        .find(|s| s["name"].as_str() == Some("alpha"))
        .expect("alpha session must be discovered");
    let sid = alpha["id"].as_str().unwrap().to_string();
    assert!(sid.starts_with('$'), "session id: {sid}");

    // `all --json` includes host metrics, panes and the combined total.
    let out = server.run(&["all", "--json"]);
    assert!(out.status.success(), "stderr: {}", stderr_of(&out));
    let v = json_of(&out);
    let panes = v["panes"].as_array().expect("panes array");
    let pane = panes
        .iter()
        .find(|p| {
            p["session_ids"]
                .as_array()
                .map(|ids| ids.iter().any(|s| s.as_str() == Some(sid.as_str())))
                .unwrap_or(false)
        })
        .expect("pane of the alpha session");
    let pane_id = pane["id"].as_str().unwrap().to_string();
    assert!(pane_id.starts_with('%'), "pane id: {pane_id}");
    assert!(pane["pid"].as_u64().unwrap() > 0);
    assert!(
        pane["process_count"].as_u64().unwrap() >= 3,
        "expected root + 2 children, got {pane}"
    );
    assert!(pane["rss_bytes"].as_u64().unwrap() > 0);
    assert!(pane["cpu_pct"].is_number() || pane["cpu_pct"].is_null());
    assert!(v["host_metrics"]["mem_total_kb"].as_u64().unwrap() > 0);
    let combined = &v["combined"];
    assert_eq!(combined["session_count"], 2);
    assert!(combined["pane_count"].as_u64().unwrap() >= 2);
    assert!(combined["process_count"].as_u64().unwrap() >= 4);
    assert_eq!(v["gpu"]["state"], "disabled");
    assert!(v["excluded_processes"].as_u64().is_some());

    // `session <name>` and `session $id` resolve to the same session.
    let out = server.run(&["session", "alpha", "--json"]);
    assert!(out.status.success(), "stderr: {}", stderr_of(&out));
    let sv = json_of(&out);
    assert_eq!(sv["name"], "alpha");
    assert_eq!(sv["panes"].as_array().unwrap().len(), 1);
    assert_eq!(sv["windows"].as_array().unwrap().len(), 1);
    let out = server.run(&["session", &sid, "--json"]);
    assert!(out.status.success(), "stderr: {}", stderr_of(&out));
    assert_eq!(json_of(&out)["id"], sid.as_str());

    // `pane %N` resolves and lists attributed processes.
    let out = server.run(&["pane", &pane_id, "--json"]);
    assert!(out.status.success(), "stderr: {}", stderr_of(&out));
    let pv = json_of(&out);
    assert_eq!(pv["id"], pane_id.as_str());
    assert!(pv["processes"].as_array().unwrap().len() >= 2);

    // Text reports render.
    let out = server.run(&["all"]);
    assert!(out.status.success());
    let text = stdout_of(&out);
    assert!(text.contains("TMUX WORKLOAD"), "output:\n{text}");
    assert!(text.contains("alpha"), "output:\n{text}");
    assert!(text.contains("HOST CPU"), "output:\n{text}");

    let out = server.run(&["tree"]);
    assert!(out.status.success());
    assert!(stdout_of(&out).contains("window 0"));

    let out = server.run(&["list"]);
    assert!(out.status.success());
    assert!(stdout_of(&out).contains("alpha"));

    // Search captured pane output (literal, case-insensitive).
    let out = server.run(&["search", "HELLO-FROM-MUXITO"]);
    assert!(out.status.success(), "stderr: {}", stderr_of(&out));
    let text = stdout_of(&out);
    assert!(text.contains("hello-from-muxito"), "search output:\n{text}");
    assert!(text.contains("match(es)"), "search output:\n{text}");

    // Dynamic session creation and termination are picked up.
    let out = server.tmux(&["new-session", "-d", "-s", "beta", "sleep", "60"]);
    assert!(out.status.success());
    let out = server.run(&["list", "--json"]);
    assert!(out.status.success());
    assert_eq!(json_of(&out)["sessions"].as_array().unwrap().len(), 3);
    let out = server.tmux(&["kill-session", "-t", "beta"]);
    assert!(out.status.success());
    let out = server.run(&["list", "--json"]);
    assert!(out.status.success());
    let v = json_of(&out);
    let names: Vec<&str> = v["sessions"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|s| s["name"].as_str())
        .collect();
    assert_eq!(names.len(), 2);
    assert!(names.contains(&"alpha"), "sessions: {names:?}");
    assert!(!names.contains(&"beta"), "sessions: {names:?}");

    // Unknown targets produce a helpful error and exit code 1.
    let out = server.run(&["session", "does-not-exist"]);
    assert_eq!(out.status.code(), Some(1));
    assert!(stderr_of(&out).contains("no session matches"));
    let out = server.run(&["pane", "%99999"]);
    assert_eq!(out.status.code(), Some(1));
    assert!(stderr_of(&out).contains("no pane matches"));
}
