//! End-to-end tests for the agentless SSH collector.
//!
//! No network access and no real SSH server are involved: a fake `ssh`
//! executable (first in `PATH`) records the exact arguments muxito passes and
//! executes the streamed remote command locally, with a wrapper `tmux` that
//! points at an isolated tmux server socket. Optional remote tools
//! (`nvidia-smi`) are faked in the same way.
//!
//! Each test creates its own isolated tmux servers on private sockets under
//! the system temp directory and removes them again; the user's tmux sessions
//! are never touched.
//!
//! Because the fake `ssh` runs the streamed remote collector script on the
//! machine running the tests, and that script reads Linux `/proc`, assertions
//! that need remote *process* data (process counts, RSS, GPU attribution) are
//! compiled for Linux only. Session discovery, id namespacing, previews, the
//! SSH command line and the cleanup are checked on every Unix platform, so the
//! macOS job exercises the same transport code path.

#![cfg(unix)]
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use serde_json::Value;

const BIN: &str = env!("CARGO_BIN_EXE_muxito");
static COUNTER: AtomicU32 = AtomicU32::new(0);

fn tmux_available() -> bool {
    Command::new("tmux")
        .arg("-V")
        .output()
        .map(|o| o.status.success())
        .unwrap_or(false)
}

fn real_program(name: &str) -> Option<PathBuf> {
    let path = std::env::var_os("PATH")?;
    for dir in std::env::split_paths(&path) {
        let cand = dir.join(name);
        if cand.is_file() {
            return Some(cand);
        }
    }
    None
}

fn unique_dir(tag: &str) -> PathBuf {
    let n = COUNTER.fetch_add(1, Ordering::Relaxed);
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.subsec_nanos())
        .unwrap_or(0);
    std::env::temp_dir().join(format!(
        "muxito-ssh-{tag}-{}-{n}-{nanos}",
        std::process::id()
    ))
}

fn write_exec(path: &Path, content: &str) {
    fs::write(path, content).expect("write helper script");
    let mut perms = fs::metadata(path).expect("stat").permissions();
    perms.set_mode(0o755);
    fs::set_permissions(path, perms).expect("chmod");
}

const FAKE_SSH: &str = r##"#!/bin/sh
# Fake OpenSSH client for muxito tests: logs argv and runs the remote command
# locally (used only with isolated tmux sockets).
LOG="$MUXITO_TEST_SSH_LOG"
printf '%s\n' "$*" >> "$LOG"
OP=""
DEST=""
while [ $# -gt 0 ]; do
  case "$1" in
    -o) shift 2 ;;
    -p) shift 2 ;;
    -S) shift 2 ;;
    -O) OP="$2"; shift 2 ;;
    -T) shift ;;
    -*) shift ;;
    *) DEST="$1"; shift; break ;;
  esac
done
if [ -n "$OP" ]; then
  if [ "$OP" = "check" ]; then exit 1; fi
  exit 0
fi
if [ $# -eq 0 ]; then exit 0; fi
if [ "$1" = "true" ]; then exit 0; fi
case "$DEST" in
  bad@*)
    echo "ssh: connect to host badhost port 22: Connection refused" >&2
    exit 255
    ;;
esac
PATH="$MUXITO_TEST_REMOTE_BIN:$PATH"
export PATH
exec "$@"
"##;

/// Isolated tmux servers + fake `ssh` / remote tool wrappers.
struct Harness {
    tmux: PathBuf,
    dir: PathBuf,
    local_sock: PathBuf,
    remote_sock: PathBuf,
    ssh_bin: PathBuf,
    remote_bin: PathBuf,
    log: PathBuf,
    runtime: PathBuf,
    started: bool,
}

impl Harness {
    fn new(tag: &str) -> Option<Self> {
        if !tmux_available() {
            eprintln!("skipping: tmux is not installed");
            return None;
        }
        let tmux = real_program("tmux")?;
        let dir = unique_dir(tag);
        fs::create_dir_all(dir.join("sshbin")).expect("mkdir sshbin");
        fs::create_dir_all(dir.join("remotebin")).expect("mkdir remotebin");
        fs::create_dir_all(dir.join("run")).expect("mkdir run");
        let local_sock = dir.join("local.sock");
        let remote_sock = dir.join("remote.sock");
        let log = dir.join("ssh.log");
        fs::write(&log, "").expect("create log");
        // Remote `tmux` wrapper: every tmux call executed "remotely" is
        // redirected to the isolated remote server socket.
        write_exec(
            &dir.join("remotebin/tmux"),
            &format!(
                "#!/bin/sh\nexec \"{}\" -S \"{}\" \"$@\"\n",
                tmux.display(),
                remote_sock.display()
            ),
        );
        write_exec(&dir.join("sshbin/ssh"), FAKE_SSH);
        let start = |sock: &Path, name: &str| -> bool {
            Command::new(&tmux)
                .arg("-S")
                .arg(sock)
                .args(["new-session", "-d", "-s", name, "sleep", "120"])
                .output()
                .map(|o| o.status.success())
                .unwrap_or(false)
        };
        if !start(&remote_sock, "remote-bootstrap") || !start(&local_sock, "local-bootstrap") {
            eprintln!("skipping: could not start isolated tmux servers");
            let _ = Command::new(&tmux)
                .arg("-S")
                .arg(&remote_sock)
                .args(["kill-server"])
                .output();
            let _ = Command::new(&tmux)
                .arg("-S")
                .arg(&local_sock)
                .args(["kill-server"])
                .output();
            let _ = fs::remove_dir_all(&dir);
            return None;
        }
        Some(Self {
            tmux,
            ssh_bin: dir.join("sshbin"),
            remote_bin: dir.join("remotebin"),
            runtime: dir.join("run"),
            dir,
            local_sock,
            remote_sock,
            log,
            started: true,
        })
    }

    fn remote_tmux(&self, args: &[&str]) -> Output {
        Command::new(&self.tmux)
            .arg("-S")
            .arg(&self.remote_sock)
            .args(args)
            .output()
            .expect("run remote tmux")
    }

    fn run(&self, args: &[&str]) -> Output {
        let path = format!(
            "{}:{}",
            self.ssh_bin.display(),
            std::env::var("PATH").unwrap_or_default()
        );
        Command::new(BIN)
            .env("PATH", path)
            .env("XDG_RUNTIME_DIR", &self.runtime)
            .env("MUXITO_TEST_SSH_LOG", &self.log)
            .env("MUXITO_TEST_REMOTE_BIN", &self.remote_bin)
            .args(args)
            .output()
            .expect("run muxito")
    }

    fn ssh_log(&self) -> String {
        fs::read_to_string(&self.log).unwrap_or_default()
    }
}

impl Drop for Harness {
    fn drop(&mut self) {
        if self.started {
            let _ = Command::new(&self.tmux)
                .arg("-S")
                .arg(&self.remote_sock)
                .args(["kill-server"])
                .output();
            let _ = Command::new(&self.tmux)
                .arg("-S")
                .arg(&self.local_sock)
                .args(["kill-server"])
                .output();
            let _ = fs::remove_dir_all(&self.dir);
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
    serde_json::from_str(&text).unwrap_or_else(|e| panic!("invalid JSON ({e}):\n{text}"))
}

#[test]
fn remote_host_monitoring_end_to_end() {
    let Some(h) = Harness::new("e2e") else { return };
    assert!(h
        .remote_tmux(&["new-session", "-d", "-s", "remote-alpha", "sleep", "60"])
        .status
        .success());
    assert!(h
        .remote_tmux(&["new-session", "-d", "-s", "remote-beta", "sleep", "60"])
        .status
        .success());

    let out = h.run(&[
        "--host",
        "user@fakehost",
        "--port",
        "54322",
        "--no-gpu",
        "list",
        "--json",
    ]);
    assert!(out.status.success(), "stderr: {}", stderr_of(&out));
    assert!(
        stderr_of(&out).contains("connecting to user@fakehost:54322 over ssh"),
        "stderr: {}",
        stderr_of(&out)
    );
    let v = json_of(&out);
    let sessions = v["sessions"].as_array().expect("sessions array");
    let names: Vec<&str> = sessions.iter().filter_map(|s| s["name"].as_str()).collect();
    assert!(names.contains(&"remote-alpha"), "{names:?}");
    assert!(names.contains(&"remote-beta"), "{names:?}");
    let alpha = sessions
        .iter()
        .find(|s| s["name"] == "remote-alpha")
        .expect("remote-alpha session");
    assert_eq!(alpha["host_key"], "user@fakehost:54322");
    let id = alpha["id"].as_str().unwrap();
    assert!(id.starts_with("user@fakehost:54322|$"), "id: {id}");
    assert!(alpha["id_raw"].as_str().unwrap().starts_with('$'));
    assert!(!alpha["host"].as_str().unwrap().is_empty());
    assert!(alpha["pane_count"].as_u64().unwrap() >= 1);
    // The simulated remote host is this machine and the remote script reads
    // Linux `/proc`, so process and RSS records only exist on Linux (see the
    // module comment).
    #[cfg(target_os = "linux")]
    {
        assert!(alpha["process_count"].as_u64().unwrap() >= 1);
        assert!(alpha["rss_bytes"].as_u64().unwrap() > 0);
    }
    let hosts = v["hosts"].as_array().unwrap();
    assert_eq!(hosts.len(), 1);
    assert_eq!(hosts[0]["key"], "user@fakehost:54322");
    assert_eq!(hosts[0]["destination"], "user@fakehost:54322");
    assert_eq!(hosts[0]["is_remote"], true);
    assert!(hosts[0]["error"].is_null());
    assert_eq!(v["is_remote"], true);
    // 1 bootstrap session + 2 named sessions on the remote server.
    assert!(sessions.len() >= 3, "sessions: {}", sessions.len());

    // SSH usage: interactive-capable master setup with the custom port,
    // non-interactive multiplexed workers, and cleanup on exit.
    let log = h.ssh_log();
    assert!(
        log.lines().any(|l| l.contains("ControlMaster=yes")
            && l.contains("-p 54322")
            && l.ends_with(" true")),
        "log:\n{log}"
    );
    assert!(
        log.lines().any(|l| l.contains("BatchMode=yes")
            && l.contains("-p 54322")
            && l.contains("sh -s --")),
        "log:\n{log}"
    );
    assert!(
        log.lines()
            .any(|l| l.contains("-O exit") && l.contains("-p 54322")),
        "log:\n{log}"
    );
    assert!(!log.contains("StrictHostKeyChecking"), "log:\n{log}");
    assert!(
        !h.runtime.join("muxito-control").exists(),
        "control socket directory should be cleaned up"
    );
}

/// The fake remote host is this machine: attributing the PID the fake
/// `nvidia-smi` reports to its pane needs the process table the remote script
/// reads from Linux `/proc`, so this test only runs on Linux.
#[cfg(target_os = "linux")]
#[test]
fn remote_gpu_metrics_via_nvidia_smi() {
    let Some(h) = Harness::new("gpu") else { return };
    assert!(h
        .remote_tmux(&["new-session", "-d", "-s", "trainer", "sleep", "60"])
        .status
        .success());
    // Find the pane PID of the remote session so the fake nvidia-smi can
    // attribute VRAM to it.
    let panes = h.remote_tmux(&[
        "list-panes",
        "-a",
        "-F",
        "#{pane_id}\t#{pane_pid}\t#{session_name}",
    ]);
    let text = String::from_utf8_lossy(&panes.stdout).into_owned();
    let pid = text
        .lines()
        .find(|l| l.ends_with("\ttrainer"))
        .and_then(|l| l.split('\t').nth(1))
        .expect("trainer pane pid")
        .to_string();
    write_exec(
        &h.remote_bin.join("nvidia-smi"),
        &format!(
            "#!/bin/sh\ncase \"$*\" in\n  *--query-gpu=*) printf '0, Fake GPU 4090, 42, 1024, 24576, 55, 123.5\\n' ;;\n  *--query-compute-apps=*) printf '{pid}, 512\\n' ;;\n  *--query-graphics-apps=*) exit 1 ;;\nesac\n"
        ),
    );

    let out = h.run(&["--host", "u@gpuhost", "--port", "2222", "all", "--json"]);
    assert!(out.status.success(), "stderr: {}", stderr_of(&out));
    let v = json_of(&out);
    assert_eq!(v["gpu"]["state"], "ready");
    let devs = v["gpu"]["devices"].as_array().expect("gpu devices");
    assert_eq!(devs[0]["name"], "Fake GPU 4090");
    assert_eq!(devs[0]["util_pct"], 42);
    assert_eq!(
        devs[0]["mem_total_bytes"].as_u64().unwrap(),
        24576 * 1_048_576
    );

    let sessions = v["sessions"].as_array().unwrap();
    let trainer = sessions
        .iter()
        .find(|s| s["name"] == "trainer")
        .expect("trainer session");
    let tid = trainer["id"].as_str().unwrap();
    assert!(
        trainer["vram_bytes"].as_u64().unwrap() >= 512 * 1_048_576,
        "trainer: {trainer}"
    );
    let panes = v["panes"].as_array().unwrap();
    let tpane = panes
        .iter()
        .find(|p| {
            p["session_ids"]
                .as_array()
                .map(|ids| ids.iter().any(|s| s.as_str() == Some(tid)))
                .unwrap_or(false)
        })
        .expect("trainer pane");
    assert_eq!(
        tpane["vram_bytes"].as_u64().unwrap(),
        512 * 1_048_576,
        "pane: {tpane}"
    );
    assert!(h
        .ssh_log()
        .lines()
        .any(|l| l.contains("sh -s --") && l.contains("+gpu")));
}

#[test]
fn multi_host_merges_local_and_remote() {
    let Some(h) = Harness::new("multi") else {
        return;
    };
    assert!(h
        .remote_tmux(&["new-session", "-d", "-s", "remote-one", "sleep", "60"])
        .status
        .success());
    Command::new(&h.tmux)
        .arg("-S")
        .arg(&h.local_sock)
        .args(["new-session", "-d", "-s", "local-one", "sleep", "60"])
        .output()
        .expect("local tmux");

    let out = h.run(&[
        "--hosts",
        "localhost,user@fakehost",
        "--port",
        "2222",
        "--socket",
        h.local_sock.to_str().unwrap(),
        "--no-gpu",
        "list",
        "--json",
    ]);
    assert!(out.status.success(), "stderr: {}", stderr_of(&out));
    let v = json_of(&out);
    let sessions = v["sessions"].as_array().unwrap();
    let names: Vec<&str> = sessions.iter().filter_map(|s| s["name"].as_str()).collect();
    assert!(names.contains(&"local-one"), "{names:?}");
    assert!(names.contains(&"remote-one"), "{names:?}");
    let local = sessions
        .iter()
        .find(|s| s["name"] == "local-one")
        .expect("local session");
    let remote = sessions
        .iter()
        .find(|s| s["name"] == "remote-one")
        .expect("remote session");
    // Local ids stay native; remote ids are namespaced by the host tag.
    assert_eq!(local["host_key"], "local");
    assert_eq!(local["id"], local["id_raw"]);
    assert_eq!(remote["host_key"], "user@fakehost:2222");
    let rid = remote["id"].as_str().unwrap();
    assert!(rid.starts_with("user@fakehost:2222|$"), "id: {rid}");
    assert!(remote["id_raw"].as_str().unwrap().starts_with('$'));
    let hosts = v["hosts"].as_array().unwrap();
    assert_eq!(hosts.len(), 2);
    assert_eq!(hosts[0]["key"], "local");
    assert_eq!(hosts[0]["is_remote"], false);
    assert_eq!(hosts[1]["key"], "user@fakehost:2222");
    assert_eq!(hosts[1]["is_remote"], true);
    assert!(hosts[1]["error"].is_null());
    // 2 bootstrap sessions + 2 named sessions across both hosts.
    assert_eq!(sessions.len(), 4);
    assert_eq!(v["host_key"], "multi");

    // The text report shows both hosts in the HOST column.
    let out = h.run(&[
        "--hosts",
        "localhost,user@fakehost",
        "--port",
        "2222",
        "--socket",
        h.local_sock.to_str().unwrap(),
        "--no-gpu",
        "list",
    ]);
    assert!(out.status.success(), "stderr: {}", stderr_of(&out));
    let text = stdout_of(&out);
    assert!(text.contains("HOST"), "output:\n{text}");
    assert!(text.contains("local-one"), "output:\n{text}");
    assert!(text.contains("remote-one"), "output:\n{text}");
}

#[test]
fn remote_failure_is_isolated() {
    let Some(h) = Harness::new("bad") else { return };
    Command::new(&h.tmux)
        .arg("-S")
        .arg(&h.local_sock)
        .args(["new-session", "-d", "-s", "local-two", "sleep", "60"])
        .output()
        .expect("local tmux");
    let out = h.run(&[
        "--hosts",
        "localhost,bad@badhost",
        "--port",
        "2222",
        "--socket",
        h.local_sock.to_str().unwrap(),
        "--no-gpu",
        "list",
        "--json",
    ]);
    assert!(out.status.success(), "stderr: {}", stderr_of(&out));
    let err = stderr_of(&out);
    assert!(err.contains("warning"), "stderr: {err}");
    assert!(err.contains("Connection refused"), "stderr: {err}");
    let v = json_of(&out);
    let sessions = v["sessions"].as_array().unwrap();
    let names: Vec<&str> = sessions.iter().filter_map(|s| s["name"].as_str()).collect();
    assert!(names.contains(&"local-two"), "{names:?}");
    let hosts = v["hosts"].as_array().unwrap();
    let bad = hosts
        .iter()
        .find(|e| e["is_remote"] == true)
        .expect("remote host entry");
    assert!(
        bad["error"]
            .as_str()
            .unwrap_or("")
            .contains("Connection refused"),
        "host entry: {bad}"
    );
    assert!(v["warnings"]
        .as_array()
        .unwrap()
        .iter()
        .any(|w| w.as_str().unwrap_or("").contains("Connection refused")));
}

#[test]
fn remote_preview_search_and_pane_inspection() {
    let Some(h) = Harness::new("search") else {
        return;
    };
    assert!(h
        .remote_tmux(&[
            "new-session",
            "-d",
            "-s",
            "talker",
            "sh",
            "-c",
            "echo hello-remote-marker; sleep 60",
        ])
        .status
        .success());
    std::thread::sleep(std::time::Duration::from_millis(400));

    // `search` captures remote panes through the multiplexed SSH connection.
    let out = h.run(&[
        "--host",
        "u@searchhost",
        "--no-gpu",
        "search",
        "hello-remote-marker",
    ]);
    assert!(out.status.success(), "stderr: {}", stderr_of(&out));
    let text = stdout_of(&out);
    assert!(
        text.contains("hello-remote-marker"),
        "search output:\n{text}"
    );
    assert!(text.contains("match(es)"), "search output:\n{text}");
    assert!(text.contains("talker ($1) on "), "search output:\n{text}");
    assert!(text.contains("pane %"), "search output:\n{text}");
    let log = h.ssh_log();
    assert!(
        log.lines()
            .any(|l| l.contains("BatchMode=yes") && l.contains("tmux capture-pane -p -J -t %")),
        "log:\n{log}"
    );

    // `pane <unique id>` resolves a remote pane by its namespaced id.
    let out = h.run(&["--host", "u@searchhost", "--no-gpu", "all", "--json"]);
    assert!(out.status.success(), "stderr: {}", stderr_of(&out));
    let v = json_of(&out);
    let talker = v["sessions"]
        .as_array()
        .unwrap()
        .iter()
        .find(|s| s["name"] == "talker")
        .expect("talker session");
    let tid = talker["id"].as_str().unwrap();
    let pane_id = v["panes"]
        .as_array()
        .unwrap()
        .iter()
        .find(|p| {
            p["session_ids"]
                .as_array()
                .map(|ids| ids.iter().any(|s| s.as_str() == Some(tid)))
                .unwrap_or(false)
        })
        .map(|p| p["id"].as_str().unwrap().to_string())
        .expect("talker pane");
    assert!(pane_id.starts_with("u@searchhost|%"));
    let out = h.run(&[
        "--host",
        "u@searchhost",
        "--no-gpu",
        "pane",
        &pane_id,
        "--json",
    ]);
    assert!(out.status.success(), "stderr: {}", stderr_of(&out));
    let pv = json_of(&out);
    assert_eq!(pv["id"], pane_id.as_str());
    // Process attribution for the simulated remote host needs Linux `/proc`.
    #[cfg(target_os = "linux")]
    assert!(pv["process_count"].as_u64().unwrap() >= 1);
    assert_eq!(pv["host_key"], "u@searchhost");
}
