//! Agentless SSH collector.
//!
//! Muxito never installs anything on remote hosts. It runs the user's own
//! OpenSSH client (`ssh`) and streams a small read-only POSIX `sh` script to
//! the remote shell over stdin (`ssh … sh -s -- [+topo] [+gpu]`). The script
//! prints a plain-text payload with tmux topology, `/proc` data and — when an
//! existing `nvidia-smi` is available — GPU data. Parsing, attribution,
//! aggregation and activity classification all run locally on the shared
//! engine, so remote and local hosts render through the same code path.
//!
//! Connection handling:
//! * All commands reuse one multiplexed OpenSSH connection per target
//!   (`ControlMaster=auto`, `ControlPath`, `ControlPersist=300`).
//! * The master connection is established *before* the dashboard enters raw
//!   mode / the alternate screen (see [`SshTarget::ensure_master`]), so
//!   OpenSSH can prompt interactively for a password, key passphrase or host
//!   key confirmation on the user's terminal. Passwords are never stored or
//!   passed through muxito.
//! * Every subsequent worker call uses `BatchMode=yes`, so a broken or
//!   unauthenticated connection fails fast instead of prompting behind the
//!   dashboard's back. Host-key verification is never disabled.
//! * All subprocess output is bounded and timed; failures only affect this
//!   host (`Snapshot` keeps the last good data and records the error).

use std::collections::HashSet;
#[cfg(unix)]
use std::io::{Read, Write};
#[cfg(unix)]
use std::path::PathBuf;
#[cfg(unix)]
use std::process::Command;
#[cfg(unix)]
use std::process::Stdio;
#[cfg(not(unix))]
use std::sync::{Arc, Mutex};
#[cfg(unix)]
use std::thread;
use std::time::{Duration, Instant};

#[cfg(not(unix))]
use crate::collector::ssh_persistent::PersistentTransport;

use crate::collector::payload::{parse_payload, MAX_PAYLOAD_BYTES};
use crate::collector::platform::{self, CpuTimes, ProcBaselines};
use crate::collector::Collector;
use crate::engine::activity::{apply_basic_activity, Thresholds};
use crate::engine::aggregation::{aggregate, build_metrics};
use crate::engine::attribution::attribute;
use crate::model::{
    display_id, now_ms, prefixed_id, GpuState, HostEntry, HostInfo, HostMetrics, Snapshot,
    TmuxPane, TmuxSession, TmuxWindow, Topology,
};

/// Name of the SSH executable to run. Can be overridden with `MUXITO_SSH` for
/// testing; the value is used as a program path, never via a shell.
pub fn ssh_program() -> String {
    std::env::var("MUXITO_SSH")
        .ok()
        .filter(|v| !v.is_empty())
        .unwrap_or_else(|| "ssh".to_string())
}

#[cfg(unix)]
fn fnv1a(text: &str) -> u64 {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for b in text.as_bytes() {
        h ^= *b as u64;
        h = h.wrapping_mul(0x0000_0100_0000_01b3);
    }
    h
}

#[cfg(unix)]
extern "C" {
    fn getuid() -> u32;
}

#[cfg(unix)]
fn current_uid() -> u32 {
    // SAFETY: getuid is a pure libc query with no pointer arguments.
    unsafe { getuid() }
}

/// Directory holding muxito's own SSH control sockets (private, 0700).
#[cfg(unix)]
pub fn control_dir() -> PathBuf {
    if let Ok(dir) = std::env::var("XDG_RUNTIME_DIR") {
        if !dir.is_empty() {
            return PathBuf::from(dir).join("muxito-control");
        }
    }
    std::env::temp_dir().join(format!("muxito-{}", current_uid()))
}

#[cfg(unix)]
fn ensure_control_dir() -> std::io::Result<PathBuf> {
    let dir = control_dir();
    if !dir.exists() {
        use std::os::unix::fs::DirBuilderExt;
        let mut b = std::fs::DirBuilder::new();
        b.mode(0o700);
        b.create(&dir)?;
    }
    Ok(dir)
}

/// Remove muxito's control-socket directory if it is empty. Only muxito's
/// own directory is touched.
#[cfg(unix)]
pub fn cleanup_control_dir() {
    let _ = std::fs::remove_dir(control_dir());
}

/// Platforms without OpenSSH multiplexing keep no control sockets.
#[cfg(not(unix))]
pub fn cleanup_control_dir() {}

/// The ephemeral remote collector script.
///
/// It is streamed to `ssh <target> sh -s -- <flags>` over stdin and never
/// written to the remote filesystem. Only read-only commands are used:
/// `tmux -V`, `tmux list-*`, `/proc` reads and `nvidia-smi --query-*`.
/// Output is line oriented and bounded by the client (see
/// [`crate::collector::payload`]).
pub const REMOTE_SCRIPT: &str = r##"# muxito remote collector - read-only; streamed via stdin; writes no files.
MODE_TOPO=0
MODE_GPU=0
for arg in "$@"; do
  case "$arg" in
    +topo) MODE_TOPO=1 ;;
    +gpu) MODE_GPU=1 ;;
    +all) MODE_TOPO=1; MODE_GPU=1 ;;
  esac
done
TAB=$(printf '\t')
printf '#muxito-payload 1\n'

hn=''
if [ -r /proc/sys/kernel/hostname ]; then
  IFS= read -r hn < /proc/sys/kernel/hostname
fi
if [ -z "$hn" ]; then
  hn=$(uname -n 2>/dev/null)
fi
printf '#host %s\n' "$hn"

if [ -r /proc/sys/kernel/osrelease ]; then
  IFS= read -r krel < /proc/sys/kernel/osrelease && printf '#kernel %s\n' "$krel"
fi
if [ -r /etc/os-release ]; then
  while IFS= read -r l; do
    case "$l" in
      PRETTY_NAME=*) printf '#os %s\n' "${l#PRETTY_NAME=}" ;;
    esac
  done < /etc/os-release
fi

clk=100
pgsz=4096
if command -v getconf >/dev/null 2>&1; then
  c=$(getconf CLK_TCK 2>/dev/null) || c=''
  [ -n "$c" ] && clk=$c
  p=$(getconf PAGESIZE 2>/dev/null) || p=''
  [ -n "$p" ] && pgsz=$p
fi
printf '#clk %s %s\n' "$clk" "$pgsz"

if command -v tmux >/dev/null 2>&1; then
  tv=$(tmux -V 2>/dev/null) || tv=''
  [ -n "$tv" ] && printf '#tmux %s\n' "$tv"
  if [ "$MODE_TOPO" = 1 ]; then
    tmux list-sessions -F "#{session_id}${TAB}#{session_name}${TAB}#{session_created}${TAB}#{session_attached}" 2>/dev/null | while IFS= read -r line; do printf '#session %s\n' "$line"; done
    tmux list-windows -a -F "#{window_id}${TAB}#{session_id}${TAB}#{window_index}${TAB}#{window_name}${TAB}#{window_active}${TAB}#{window_panes}" 2>/dev/null | while IFS= read -r line; do printf '#window %s\n' "$line"; done
    tmux list-panes -a -F "#{pane_id}${TAB}#{window_id}${TAB}#{session_id}${TAB}#{pane_index}${TAB}#{pane_pid}${TAB}#{pane_current_command}${TAB}#{pane_current_path}${TAB}#{pane_active}${TAB}#{pane_width}${TAB}#{pane_height}${TAB}#{pane_in_mode}${TAB}#{pane_dead}${TAB}#{pane_title}" 2>/dev/null | while IFS= read -r line; do printf '#pane %s\n' "$line"; done
  fi
else
  printf '#warn tmux not found on remote host\n'
fi

if [ -r /proc/stat ]; then
  while IFS= read -r sline; do
    case "$sline" in
      "cpu "*)
        set -- ${sline#cpu}
        u=${1:-0}; n=${2:-0}; s=${3:-0}; id=${4:-0}; io=${5:-0}; irq=${6:-0}; sirq=${7:-0}; st=${8:-0}
        printf '#cpuagg %s %s\n' "$((u + n + s + id + io + irq + sirq + st))" "$((id + io))"
        ;;
      cpu[0-9]*)
        rest=${sline#cpu}
        idx=${rest%% *}
        set -- ${rest#* }
        u=${1:-0}; n=${2:-0}; s=${3:-0}; id=${4:-0}; io=${5:-0}; irq=${6:-0}; sirq=${7:-0}; st=${8:-0}
        printf '#cpucore %s %s %s\n' "$idx" "$((u + n + s + id + io + irq + sirq + st))" "$((id + io))"
        ;;
      *) break ;;
    esac
  done < /proc/stat
fi

if [ -r /proc/meminfo ]; then
  while read -r key val mrest; do
    case "$key" in
      MemTotal:|MemAvailable:|MemFree:|SwapTotal:|SwapFree:)
        printf '#mem %s %s\n' "${key%:}" "$val" ;;
    esac
  done < /proc/meminfo
fi

if [ -r /proc/loadavg ]; then
  IFS= read -r la lb lc lrest < /proc/loadavg
  printf '#load %s %s %s\n' "$la" "$lb" "$lc"
fi

for d in /proc/[0-9]*; do
  [ -r "$d/stat" ] || continue
  IFS= read -r line < "$d/stat" || continue
  pid=${d#/proc/}
  rest=${line##*) }
  comm=${line%%)*}; comm=${comm#*(}
  set -- $rest
  [ $# -ge 22 ] || continue
  printf '#proc %s\t%s\t%s\t%s\t%s\t%s\t%s\t%s\t%s\n' "$pid" "${2}" "${20}" "${1}" "${12}" "${13}" "${18}" "${22}" "$comm"
done

if [ "$MODE_GPU" = 1 ] && command -v nvidia-smi >/dev/null 2>&1; then
  nvidia-smi --query-gpu=index,name,utilization.gpu,memory.used,memory.total,temperature.gpu,power.draw --format=csv,noheader,nounits 2>/dev/null | while IFS= read -r line; do printf '#gpudev %s\n' "$line"; done
  nvidia-smi --query-compute-apps=pid,used_memory --format=csv,noheader,nounits 2>/dev/null | while IFS= read -r line; do printf '#gpuproc %s\n' "$line"; done
  nvidia-smi --query-graphics-apps=pid,used_memory --format=csv,noheader,nounits 2>/dev/null | while IFS= read -r line; do printf '#gpuproc %s\n' "$line"; done
fi

printf '#end\n'
"##;

/// A remote SSH target (destination + optional port) with muxito's own
/// multiplexing control socket.
#[derive(Debug, Clone)]
pub struct SshTarget {
    /// `user@host` (or `host`) passed to `ssh`; never contains the port.
    pub destination: String,
    pub port: Option<u16>,
    /// Unique tag used to prefix remote tmux ids and to key per-host state.
    pub tag: String,
    /// Human readable form: `user@host[:port]`.
    pub display: String,
    /// Control socket of the multiplexing master (OpenSSH on Unix).
    #[cfg(unix)]
    pub control_path: PathBuf,
    /// Persistent authenticated session (platforms without OpenSSH
    /// multiplexing, i.e. native Windows).
    #[cfg(not(unix))]
    session: Arc<Mutex<Option<PersistentTransport>>>,
    /// Why the session could not be established, if it could not.
    ///
    /// Kept so later requests report the original connection failure (for
    /// example OpenSSH's "Permission denied" with its exit status) instead of
    /// a secondary "no ssh session yet" message that hides it.
    #[cfg(not(unix))]
    connect_error: Arc<Mutex<Option<String>>>,
}

impl SshTarget {
    pub fn new(destination: String, port: Option<u16>, tag: String, display: String) -> Self {
        #[cfg(unix)]
        {
            let dir = ensure_control_dir().unwrap_or_else(|_| std::env::temp_dir());
            let control_path = dir.join(format!("c-{:016x}", fnv1a(&display)));
            Self {
                destination,
                port,
                tag,
                display,
                control_path,
            }
        }
        #[cfg(not(unix))]
        {
            Self {
                destination,
                port,
                tag,
                display,
                session: Arc::new(Mutex::new(None)),
                connect_error: Arc::new(Mutex::new(None)),
            }
        }
    }

    fn port_args(port: Option<u16>) -> Vec<String> {
        match port {
            Some(p) => vec!["-p".to_string(), p.to_string()],
            None => Vec::new(),
        }
    }

    /// Arguments for the persistent `ssh -T` session used where OpenSSH has no
    /// `ControlMaster` (native Windows): server-alive options, the custom port
    /// when one is set, and then the destination `[user@]host`.
    ///
    /// The destination must be the display-only `user@host:port` *without* the
    /// port suffix: OpenSSH parses the first non-option argument as the
    /// hostname, so `user@host:2222` (or, worse, a missing destination that
    /// lets the remote command take its place) fails with "hostname contains
    /// invalid characters". The port travels in `-p`. The quoted remote
    /// command is appended by `PersistentTransport::connect`.
    #[cfg(any(not(unix), test))]
    fn persistent_session_args(destination: &str, port: Option<u16>) -> Vec<String> {
        let mut a = vec![
            "-T".to_string(),
            "-o".to_string(),
            "ServerAliveInterval=30".to_string(),
            "-o".to_string(),
            "ServerAliveCountMax=3".to_string(),
            "-o".to_string(),
            "ConnectTimeout=10".to_string(),
        ];
        a.extend(Self::port_args(port));
        a.push(destination.to_string());
        a
    }

    /// Arguments for worker calls (metrics cycle, pane previews): non
    /// interactive (`BatchMode=yes`) and multiplexed through the master.
    #[cfg(unix)]
    fn worker_args(&self) -> Vec<String> {
        let mut a = vec![
            "-T".to_string(),
            "-o".to_string(),
            "BatchMode=yes".to_string(),
            "-o".to_string(),
            "ControlMaster=auto".to_string(),
            "-o".to_string(),
            format!("ControlPath={}", self.control_path.display()),
            "-o".to_string(),
            "ControlPersist=300".to_string(),
            "-o".to_string(),
            "ConnectTimeout=5".to_string(),
        ];
        a.extend(Self::port_args(self.port));
        a
    }

    /// True (exit 0) when a usable multiplexing master already exists.
    #[cfg(unix)]
    fn master_alive(&self) -> bool {
        Command::new(ssh_program())
            .arg("-S")
            .arg(&self.control_path)
            .arg("-O")
            .arg("check")
            .args(Self::port_args(self.port))
            .arg(&self.destination)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .map(|s| s.success())
            .unwrap_or(false)
    }

    /// Establish the multiplexed master connection for this target.
    ///
    /// Must be called on the user's terminal *before* the dashboard enters raw
    /// mode: OpenSSH then prompts interactively for a password, key
    /// passphrase or host-key confirmation if needed (muxito never sees or
    /// stores the secret). Subsequent worker calls reuse the authenticated
    /// connection via `control_path` without prompting.
    #[cfg(unix)]
    pub fn ensure_master(&self) -> Result<(), String> {
        if self.master_alive() {
            return Ok(());
        }
        let _ = ensure_control_dir();
        let status = Command::new(ssh_program())
            .arg("-T")
            .arg("-o")
            .arg("ControlMaster=yes")
            .arg("-o")
            .arg(format!("ControlPath={}", self.control_path.display()))
            .arg("-o")
            .arg("ControlPersist=300")
            .arg("-o")
            .arg("ConnectTimeout=10")
            .args(Self::port_args(self.port))
            .arg(&self.destination)
            .arg("true")
            .status()
            .map_err(|e| format!("failed to run {}: {e}", ssh_program()))?;
        if status.success() {
            Ok(())
        } else {
            Err(format!(
                "ssh connection to {} failed (ssh exit status {})",
                self.display,
                status.code().unwrap_or(-1)
            ))
        }
    }

    /// Close the multiplexing master connection owned by muxito (if any).
    #[cfg(unix)]
    pub fn close_master(&self) {
        let _ = Command::new(ssh_program())
            .arg("-S")
            .arg(&self.control_path)
            .arg("-O")
            .arg("exit")
            .args(Self::port_args(self.port))
            .arg(&self.destination)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status();
    }

    /// Run one batched metrics cycle: stream [`REMOTE_SCRIPT`] over stdin to
    /// the remote shell and return the raw payload.
    #[cfg(unix)]
    pub fn run_cycle(&self, flags: &[&str], timeout: Duration) -> Result<String, String> {
        let mut cmd = Command::new(ssh_program());
        cmd.args(self.worker_args())
            .arg(&self.destination)
            .arg("sh")
            .arg("-s")
            .arg("--")
            .args(flags);
        let out = run_with_timeout(
            cmd,
            Some(REMOTE_SCRIPT.as_bytes()),
            timeout,
            MAX_PAYLOAD_BYTES,
            256 * 1024,
        )?;
        if !out.success {
            return Err(self.ssh_error(&out.stderr, out.code));
        }
        if out.stdout_truncated {
            return Err(format!(
                "remote payload from {} exceeded {} bytes",
                self.display, MAX_PAYLOAD_BYTES
            ));
        }
        String::from_utf8(out.stdout)
            .map_err(|_| format!("remote payload from {} is not valid UTF-8", self.display))
    }

    /// Capture a pane preview over the multiplexed connection (read-only).
    #[cfg(unix)]
    pub fn capture_pane(&self, pane_id: &str, scrollback: usize) -> Result<String, String> {
        let raw = display_id(pane_id);
        if !valid_pane_id(raw) {
            return Err(format!("refusing invalid pane id '{raw}'"));
        }
        let scrollback = scrollback.min(crate::collector::tmux::MAX_SCROLLBACK);
        let mut cmd = Command::new(ssh_program());
        cmd.args(self.worker_args())
            .arg(&self.destination)
            .arg("tmux")
            .arg("capture-pane")
            .arg("-p")
            .arg("-J")
            .arg("-t")
            .arg(raw);
        if scrollback > 0 {
            cmd.arg("-S").arg(format!("-{scrollback}"));
        }
        let out = run_with_timeout(
            cmd,
            None,
            Duration::from_secs(5),
            2 * 1024 * 1024,
            64 * 1024,
        )?;
        if !out.success {
            return Err(self.ssh_error(&out.stderr, out.code));
        }
        if out.stdout_truncated {
            return Err("remote preview exceeded the size limit".to_string());
        }
        Ok(String::from_utf8_lossy(&out.stdout).into_owned())
    }

    #[cfg(unix)]
    fn ssh_error(&self, stderr: &[u8], code: i32) -> String {
        let text = String::from_utf8_lossy(stderr);
        let line = text
            .lines()
            .map(|l| l.trim())
            .find(|l| !l.is_empty())
            .unwrap_or("");
        if line.is_empty() {
            format!("ssh to {} failed (exit {})", self.display, code)
        } else {
            format!(
                "ssh to {}: {}",
                self.display,
                crate::format::truncate(line, 160)
            )
        }
    }
}

#[cfg(not(unix))]
impl SshTarget {
    /// Options, custom port and destination for the persistent session: `-T`
    /// (no pseudo-terminal) and server-alive probes; no `BatchMode` here
    /// because the first connection may need an interactive
    /// password/passphrase/host-key prompt, and no
    /// `ControlMaster`/`ControlPath` because native Windows OpenSSH has no
    /// multiplexing.
    fn session_args(&self) -> Vec<String> {
        Self::persistent_session_args(&self.destination, self.port)
    }

    fn transport(&self) -> Result<PersistentTransport, String> {
        let guard = self.session.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(t) = guard.as_ref() {
            return Ok(t.clone());
        }
        // No session: repeat the original connection failure when there is one,
        // so the host error in the dashboard, CLI and JSON is the real reason
        // (authentication refused, host key, refused port, ...) and not a
        // secondary "establish it with ensure_master first".
        let reason = self
            .connect_error
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone();
        Err(missing_session_error(&self.display, reason.as_deref()))
    }

    /// Remember (or clear) why the session could not be established.
    fn set_connect_error(&self, error: Option<String>) {
        let mut guard = self.connect_error.lock().unwrap_or_else(|e| e.into_inner());
        *guard = error;
    }

    /// Establish the persistent authenticated session for this target.
    ///
    /// Called on the user's terminal before the dashboard enters raw mode, so
    /// OpenSSH can prompt interactively if needed. That one session is reused
    /// for every sampling cycle and pane preview.
    pub fn ensure_master(&self) -> Result<(), String> {
        {
            let guard = self.session.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(existing) = guard.as_ref() {
                if existing.ping(Duration::from_secs(30)).is_ok() {
                    self.set_connect_error(None);
                    return Ok(());
                }
            }
        }
        let args = self.session_args();
        let transport = match PersistentTransport::connect(&ssh_program(), &args, &self.display) {
            Ok(t) => t,
            Err(e) => {
                let msg = format!("ssh connection to {} failed: {e}", self.display);
                self.set_connect_error(Some(msg.clone()));
                return Err(msg);
            }
        };
        // The first exchange may wait for an interactive password prompt.
        if let Err(e) = transport.ping(Duration::from_secs(120)) {
            let msg = format!("ssh connection to {} failed: {e}", self.display);
            transport.close();
            self.set_connect_error(Some(msg.clone()));
            return Err(msg);
        }
        let mut guard = self.session.lock().unwrap_or_else(|e| e.into_inner());
        *guard = Some(transport);
        self.set_connect_error(None);
        Ok(())
    }

    /// Close the session owned by muxito (if any).
    pub fn close_master(&self) {
        let mut guard = self.session.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(t) = guard.take() {
            t.close();
        }
    }

    /// Run one batched metrics cycle over the persistent session.
    pub fn run_cycle(&self, flags: &[&str], timeout: Duration) -> Result<String, String> {
        let transport = self.transport()?;
        transport.run_script(flags, REMOTE_SCRIPT, timeout, MAX_PAYLOAD_BYTES)
    }

    /// Capture a pane preview over the persistent session (read-only).
    pub fn capture_pane(&self, pane_id: &str, scrollback: usize) -> Result<String, String> {
        let raw = display_id(pane_id);
        if !valid_pane_id(raw) {
            return Err(format!("refusing invalid pane id '{raw}'"));
        }
        let scrollback = scrollback.min(crate::collector::tmux::MAX_SCROLLBACK);
        let transport = self.transport()?;
        transport.capture(raw, scrollback, Duration::from_secs(5))
    }
}

/// Error text for a request when there is no persistent session.
///
/// The original connection error wins: it says why the session could not be
/// established (OpenSSH exit status and diagnostics), which is what the
/// dashboard, CLI and JSON have to show. Only when there is no such error (the
/// session was never established) does the generic message appear.
#[cfg(any(not(unix), test))]
fn missing_session_error(display: &str, connect_error: Option<&str>) -> String {
    match connect_error {
        Some(err) => err.to_string(),
        None => format!("no ssh session to {display} yet"),
    }
}

/// Pane ids are always `%<digits>`; anything else is refused before it can be
/// passed to a remote command.
pub fn valid_pane_id(id: &str) -> bool {
    let mut chars = id.chars();
    matches!(chars.next(), Some('%'))
        && id.len() > 1
        && id.len() <= 12
        && chars.all(|c| c.is_ascii_digit())
}

/// Result of running a bounded child process.
#[cfg(unix)]
struct CmdOutput {
    success: bool,
    code: i32,
    stdout: Vec<u8>,
    stderr: Vec<u8>,
    stdout_truncated: bool,
}

#[cfg(unix)]
fn read_capped<R: Read>(mut r: R, cap: usize) -> (Vec<u8>, bool) {
    let mut buf = [0u8; 8192];
    let mut out: Vec<u8> = Vec::new();
    let mut truncated = false;
    loop {
        match r.read(&mut buf) {
            Ok(0) => break,
            Ok(n) => {
                if out.len() + n <= cap {
                    out.extend_from_slice(&buf[..n]);
                } else {
                    let room = cap.saturating_sub(out.len());
                    if room > 0 {
                        out.extend_from_slice(&buf[..room]);
                    }
                    truncated = true;
                }
            }
            Err(_) => break,
        }
    }
    (out, truncated)
}

/// Spawn `cmd`, optionally feed `stdin_data`, and collect stdout/stderr with
/// hard size caps and a wall-clock timeout. On timeout the child is killed.
#[cfg(unix)]
fn run_with_timeout(
    mut cmd: Command,
    stdin_data: Option<&[u8]>,
    timeout: Duration,
    max_stdout: usize,
    max_stderr: usize,
) -> Result<CmdOutput, String> {
    cmd.stdin(if stdin_data.is_some() {
        Stdio::piped()
    } else {
        Stdio::null()
    })
    .stdout(Stdio::piped())
    .stderr(Stdio::piped());
    let mut child = cmd
        .spawn()
        .map_err(|e| format!("failed to run {}: {e}", ssh_program()))?;
    if let Some(data) = stdin_data {
        if let Some(mut si) = child.stdin.take() {
            // Ignore write errors here: if the child exits early the wait
            // below reports the real failure.
            let _ = si.write_all(data);
        }
    }
    let out_handle = child
        .stdout
        .take()
        .map(|pipe| thread::spawn(move || read_capped(pipe, max_stdout)));
    let err_handle = child
        .stderr
        .take()
        .map(|pipe| thread::spawn(move || read_capped(pipe, max_stderr)));
    let deadline = Instant::now() + timeout;
    let status = loop {
        match child.try_wait() {
            Ok(Some(st)) => break st,
            Ok(None) => {
                if Instant::now() >= deadline {
                    let _ = child.kill();
                    let _ = child.wait();
                    if let Some(h) = out_handle {
                        let _ = h.join();
                    }
                    if let Some(h) = err_handle {
                        let _ = h.join();
                    }
                    return Err(format!("ssh timed out after {:.1}s", timeout.as_secs_f32()));
                }
                thread::sleep(Duration::from_millis(10));
            }
            Err(e) => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(format!("failed waiting for ssh: {e}"));
            }
        }
    };
    let (stdout, stdout_truncated) = out_handle
        .and_then(|h| h.join().ok())
        .unwrap_or_else(|| (Vec::new(), false));
    let (stderr, _) = err_handle
        .and_then(|h| h.join().ok())
        .unwrap_or_else(|| (Vec::new(), false));
    Ok(CmdOutput {
        success: status.success(),
        code: status.code().unwrap_or(-1),
        stdout,
        stderr,
        stdout_truncated,
    })
}

/// Configuration of an SSH host collector.
#[derive(Debug, Clone)]
pub struct SshCollectorConfig {
    pub target: SshTarget,
    pub interval_ms: u64,
    pub topology_interval_ms: u64,
    pub gpu_interval_ms: u64,
    pub enable_gpu: bool,
    pub thresholds: Thresholds,
}

/// Collector for one remote host. Mirrors [`crate::collector::local::LocalCollector`]:
/// samples through the multiplexed SSH connection, parses the payload and
/// runs the shared attribution/aggregation engine locally.
pub struct SshCollector {
    cfg: SshCollectorConfig,
    clk_tck: u64,
    topology: Option<Topology>,
    last_topology: Option<Instant>,
    last_gpu: Option<Instant>,
    prev_cpu: Option<CpuTimes>,
    prev_procs: ProcBaselines,
    prev_sample: Option<Instant>,
    gpu_state: GpuState,
    host_info: HostInfo,
    host_label: String,
    last_good: Option<Snapshot>,
    last_error: Option<String>,
    failures: u32,
    retry_at: Option<Instant>,
}

fn due(last: Option<Instant>, now: Instant, interval_ms: u64) -> bool {
    match last {
        None => true,
        Some(t) => now.duration_since(t).as_millis() as u64 >= interval_ms,
    }
}

impl SshCollector {
    pub fn new(cfg: SshCollectorConfig) -> Self {
        let gpu_state = if cfg.enable_gpu {
            GpuState::Unavailable("waiting for GPU sample".to_string())
        } else {
            GpuState::Disabled
        };
        let host_info = HostInfo {
            hostname: String::new(),
            kernel: String::new(),
            os: String::new(),
            cpu_count: 0,
            tmux_version: None,
            tmux_socket: cfg.target.display.clone(),
        };
        let host_label = cfg.target.display.clone();
        Self {
            cfg,
            clk_tck: 100,
            topology: None,
            last_topology: None,
            last_gpu: None,
            prev_cpu: None,
            prev_procs: ProcBaselines::new(),
            prev_sample: None,
            gpu_state,
            host_info,
            host_label,
            last_good: None,
            last_error: None,
            failures: 0,
            retry_at: None,
        }
    }

    pub fn target(&self) -> &SshTarget {
        &self.cfg.target
    }

    /// Snapshot describing a failed cycle: the last good snapshot (if any)
    /// with the host error attached, or an empty snapshot with the error.
    fn error_snapshot(&self, msg: &str) -> Snapshot {
        let entry = HostEntry {
            key: self.cfg.target.tag.clone(),
            label: self.host_label.clone(),
            destination: Some(self.cfg.target.display.clone()),
            error: Some(msg.to_string()),
            sample_ts_ms: self.last_good.as_ref().map(|s| s.sample_ts_ms).unwrap_or(0),
            is_remote: true,
        };
        let warning = format!("{}: {}", self.host_label, msg);
        match &self.last_good {
            Some(last) => {
                let mut s = last.clone();
                s.hosts = vec![entry];
                s.warnings = vec![warning];
                s
            }
            None => Snapshot {
                host_key: self.cfg.target.tag.clone(),
                host_label: self.host_label.clone(),
                is_remote: true,
                hosts: vec![entry],
                host: self.host_info.clone(),
                gpu: self.gpu_state.clone(),
                warnings: vec![warning],
                ..Snapshot::default()
            },
        }
    }

    fn record_failure(&mut self, now: Instant, msg: String) -> Snapshot {
        self.failures = self.failures.saturating_add(1);
        let delay_ms = 1000u64
            .saturating_mul(1u64 << self.failures.min(6))
            .clamp(2000, 60_000);
        self.retry_at = Some(now + Duration::from_millis(delay_ms));
        self.last_error = Some(msg.clone());
        self.error_snapshot(&msg)
    }

    /// Take one remote sample. Never panics; connection or protocol errors
    /// return the last good snapshot with the error attached and back off
    /// before the next attempt.
    pub fn sample(&mut self) -> Snapshot {
        let now = Instant::now();
        let ts = now_ms();
        if let Some(until) = self.retry_at {
            if now < until {
                let msg = self
                    .last_error
                    .clone()
                    .unwrap_or_else(|| "connection failed".to_string());
                return self.error_snapshot(&msg);
            }
            self.retry_at = None;
        }

        let want_topo =
            self.topology.is_none() || due(self.last_topology, now, self.cfg.topology_interval_ms);
        let want_gpu = self.cfg.enable_gpu && due(self.last_gpu, now, self.cfg.gpu_interval_ms);
        let mut flags: Vec<&str> = Vec::new();
        if want_topo {
            flags.push("+topo");
        }
        if want_gpu {
            flags.push("+gpu");
        }
        let timeout =
            Duration::from_millis(self.cfg.interval_ms.saturating_mul(3).clamp(2500, 10_000));
        let text = match self.cfg.target.run_cycle(&flags, timeout) {
            Ok(t) => t,
            Err(e) => return self.record_failure(now, e),
        };
        let payload = match parse_payload(&text) {
            Ok(p) => p,
            Err(e) => return self.record_failure(now, format!("protocol: {e}")),
        };

        if let Some(c) = payload.clk_tck {
            if c > 0 {
                self.clk_tck = c;
            }
        }
        if !payload.hostname.is_empty() {
            self.host_label = payload.hostname.clone();
            self.host_info.hostname = payload.hostname.clone();
        }
        self.host_info.kernel = payload.kernel.clone();
        self.host_info.os = payload.os.clone();
        self.host_info.tmux_version = payload.tmux_version.clone();
        if let Some(cpu) = &payload.cpu {
            self.host_info.cpu_count = cpu.per_core.len();
        }
        self.host_info.tmux_socket = self.cfg.target.display.clone();
        if want_topo {
            self.topology = Some(build_topology(&payload, &self.cfg.target.tag));
            self.last_topology = Some(now);
        }
        let topo = self.topology.clone().unwrap_or_default();

        // Host metrics from successive CPU counter samples.
        let (cpu_pct, per_core) = match (&self.prev_cpu, &payload.cpu) {
            (Some(prev), Some(cur)) => (
                platform::host_cpu_pct(prev, cur),
                platform::per_core_usage_pct(prev, cur),
            ),
            _ => (None, Vec::new()),
        };
        let host_metrics = HostMetrics {
            ts_ms: ts,
            cpu_pct,
            cpu_per_core: per_core,
            load1: payload.load.0,
            load5: payload.load.1,
            load15: payload.load.2,
            mem_total_kb: payload.mem.total_kb,
            mem_available_kb: payload.mem.available_kb,
            mem_used_kb: payload.mem.used_kb(),
            swap_total_kb: payload.mem.swap_total_kb,
            swap_used_kb: payload.mem.swap_used_kb(),
        };

        // Process CPU from counter differences over the actual elapsed time.
        let elapsed_secs = self
            .prev_sample
            .map(|p| now.duration_since(p).as_secs_f64())
            .unwrap_or(0.0);
        let procs = &payload.procs;
        let cpu_map =
            platform::compute_cpu_pct(procs, &self.prev_procs, elapsed_secs, self.clk_tck);
        self.prev_procs = platform::make_baselines(procs);

        if want_gpu {
            self.last_gpu = Some(now);
            self.gpu_state = match &payload.gpu_devices {
                Some(devs) if !devs.is_empty() => GpuState::Ready {
                    ts_ms: ts,
                    devices: devs.clone(),
                    processes: payload.gpu_processes.clone(),
                },
                _ => GpuState::Unavailable(
                    "no NVIDIA GPU data on remote host (nvidia-smi unavailable or no GPU)"
                        .to_string(),
                ),
            };
        }
        let metrics = build_metrics(procs, &cpu_map, &self.gpu_state);

        // Attribution and aggregation with the shared engine.
        let roots: Vec<(String, Option<u32>)> =
            topo.panes.iter().map(|p| (p.id.clone(), p.pid)).collect();
        let excluded: HashSet<u32> = HashSet::new();
        let attribution = attribute(&roots, procs, &excluded);
        let mut agg = aggregate(
            &topo,
            &attribution,
            &metrics,
            &self.gpu_state,
            &self.cfg.target.tag,
            &self.host_label,
        );
        apply_basic_activity(&mut agg.panes, &mut agg.sessions, &self.cfg.thresholds);

        let hosts = vec![HostEntry {
            key: self.cfg.target.tag.clone(),
            label: self.host_label.clone(),
            destination: Some(self.cfg.target.display.clone()),
            error: None,
            sample_ts_ms: ts,
            is_remote: true,
        }];
        let snap = Snapshot {
            host_key: self.cfg.target.tag.clone(),
            host_label: self.host_label.clone(),
            is_remote: true,
            hosts,
            host: self.host_info.clone(),
            host_metrics,
            gpu: self.gpu_state.clone(),
            sample_ts_ms: ts,
            topology_ts_ms: self.topology.as_ref().map(|t| t.ts_ms).unwrap_or(0),
            sessions: agg.sessions,
            panes: agg.panes,
            windows: topo.windows.clone(),
            combined: agg.combined,
            process_snapshot_count: procs.len(),
            excluded_processes: 0,
            unattributed_processes: attribution.unattributed_processes,
            warnings: payload.warnings.clone(),
        };
        self.prev_cpu = payload.cpu;
        self.prev_sample = Some(now);
        self.failures = 0;
        self.retry_at = None;
        self.last_error = None;
        self.last_good = Some(snap.clone());
        snap
    }
}

/// Prefix every tmux id in the remote topology with the host tag so ids stay
/// unique across hosts; cross references (window/session/pane links) are
/// prefixed as well.
fn build_topology(payload: &crate::collector::payload::RemotePayload, tag: &str) -> Topology {
    let raw = payload.topology();
    Topology {
        ts_ms: raw.ts_ms,
        sessions: raw
            .sessions
            .into_iter()
            .map(|s| TmuxSession {
                id: prefixed_id(tag, &s.id),
                ..s
            })
            .collect(),
        windows: raw
            .windows
            .into_iter()
            .map(|w| TmuxWindow {
                id: prefixed_id(tag, &w.id),
                session_id: prefixed_id(tag, &w.session_id),
                ..w
            })
            .collect(),
        panes: raw
            .panes
            .into_iter()
            .map(|p| TmuxPane {
                id: prefixed_id(tag, &p.id),
                session_id: prefixed_id(tag, &p.session_id),
                window_id: prefixed_id(tag, &p.window_id),
                ..p
            })
            .collect(),
    }
}

impl Collector for SshCollector {
    fn sample(&mut self) -> Snapshot {
        SshCollector::sample(self)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn remote_script_is_read_only_and_posix() {
        assert!(REMOTE_SCRIPT.contains("list-sessions -F"));
        assert!(REMOTE_SCRIPT.contains("list-windows -a -F"));
        assert!(REMOTE_SCRIPT.contains("list-panes -a -F"));
        assert!(REMOTE_SCRIPT.contains("tmux -V"));
        assert!(REMOTE_SCRIPT.contains("nvidia-smi --query-gpu="));
        assert!(REMOTE_SCRIPT.contains("nvidia-smi --query-compute-apps="));
        assert!(REMOTE_SCRIPT.contains("#muxito-payload 1"));
        assert!(REMOTE_SCRIPT.contains("#end"));
        for forbidden in [
            "send-keys",
            "kill-server",
            "kill-session",
            "kill-pane",
            "kill-window",
            "set-option",
            "resize-pane",
            "new-session",
            "new-window",
            "split-window",
            "attach-session",
            "detach-client",
            "sudo",
            "mktemp",
            "mkdir",
            "curl",
            "wget",
            "python",
            "[[",
            "bash",
            "rm ",
            "mv ",
            "cp ",
        ] {
            assert!(
                !REMOTE_SCRIPT.contains(forbidden),
                "remote script must not contain '{forbidden}'"
            );
        }
        // The only output redirections allowed are to /dev/null (suppressing
        // stderr of optional tools); nothing is written to remote files.
        for line in REMOTE_SCRIPT.lines() {
            if line.contains('>') {
                assert!(
                    line.contains("/dev/null"),
                    "unexpected redirection in remote script: {line}"
                );
            }
        }
    }

    #[test]
    fn pane_ids_are_validated_before_use() {
        assert!(valid_pane_id("%0"));
        assert!(valid_pane_id("%1234567890"));
        assert!(!valid_pane_id("%"));
        assert!(!valid_pane_id("0"));
        assert!(!valid_pane_id("%1a"));
        assert!(!valid_pane_id("%1; rm -rf /"));
        assert!(!valid_pane_id("host|%0"));
        assert!(!valid_pane_id("%1234567890123"));
        assert_eq!(display_id("user@host:22|%7"), "%7");
        assert_eq!(display_id("%7"), "%7");
    }

    #[cfg(unix)]
    #[test]
    fn target_arguments_are_safe_and_multiplexed() {
        let t = SshTarget::new(
            "user@host.example".to_string(),
            Some(54322),
            "user@host.example:54322".to_string(),
            "user@host.example:54322".to_string(),
        );
        assert_eq!(t.destination, "user@host.example");
        assert_eq!(t.port, Some(54322));
        let args = t.worker_args();
        let joined = args.join(" ");
        assert!(joined.contains("BatchMode=yes"));
        assert!(joined.contains("ControlMaster=auto"));
        assert!(joined.contains("ControlPath="));
        assert!(joined.contains("ControlPersist=300"));
        assert!(joined.contains("-p 54322"));
        assert!(!joined.contains("StrictHostKeyChecking"));
        assert!(!args.contains(&t.destination));
        assert!(t.control_path.to_string_lossy().contains("c-"));

        let no_port = SshTarget::new(
            "workstation".to_string(),
            None,
            "workstation".to_string(),
            "workstation".to_string(),
        );
        assert!(!no_port.worker_args().contains(&"-p".to_string()));
        assert_ne!(no_port.control_path, t.control_path);
    }

    #[test]
    fn failures_back_off_and_keep_the_last_good_snapshot() {
        let target = SshTarget::new(
            "user@unreachable".to_string(),
            None,
            "user@unreachable".to_string(),
            "user@unreachable".to_string(),
        );
        let mut c = SshCollector::new(SshCollectorConfig {
            target,
            interval_ms: 1000,
            topology_interval_ms: 5000,
            gpu_interval_ms: 2000,
            enable_gpu: false,
            thresholds: Thresholds::default(),
        });
        let first = c.record_failure(Instant::now(), "ssh: connection refused".to_string());
        assert!(first.hosts[0].error.is_some());
        assert!(first.warnings[0].contains("connection refused"));
        assert!(c.retry_at.is_some());
        // While backing off, sample() returns the cached error without trying
        // to run ssh.
        let second = c.sample();
        assert!(second.hosts[0].error.is_some());
        assert_eq!(c.failures, 1);
    }

    #[test]
    fn the_original_connection_error_is_kept_for_later_requests() {
        // The first failure explains itself; later requests must not replace it
        // with a secondary "no session yet" message.
        let original =
            "ssh connection to u@hpc failed: ssh connection to u@hpc closed (exit status 255): \
             u@hpc: Permission denied (password,publickey).";
        let err = missing_session_error("u@hpc", Some(original));
        assert_eq!(err, original);
        assert!(!err.contains("no ssh session"));
        // No recorded failure: the generic message is all that is known.
        assert_eq!(
            missing_session_error("u@hpc", None),
            "no ssh session to u@hpc yet"
        );
    }

    // --- persistent (Windows) session: the complete ssh argument vector -----
    //
    // `SshTarget::persistent_session_args` is the exact builder the Windows
    // `SshTarget::session_args()` uses, and `PersistentTransport::connect_args`
    // appends the one shell-quoted remote command exactly as `connect()` does.
    // These tests therefore cover the Windows connection path on every
    // platform.

    /// The full argv a persistent `ssh` receives, with the remote command
    /// replaced by a placeholder so the ssh arguments can be compared exactly.
    fn expected_persistent_argv(destination: &str, port: Option<u16>) -> Vec<String> {
        let mut argv = vec![
            "-T".to_string(),
            "-o".to_string(),
            "ServerAliveInterval=30".to_string(),
            "-o".to_string(),
            "ServerAliveCountMax=3".to_string(),
            "-o".to_string(),
            "ConnectTimeout=10".to_string(),
        ];
        if let Some(p) = port {
            argv.push("-p".to_string());
            argv.push(p.to_string());
        }
        // The host OpenSSH connects to, then the one quoted remote command.
        argv.push(destination.to_string());
        argv.push("<remote command>".to_string());
        argv
    }

    /// Assert the complete argument vector of a persistent session.
    fn assert_persistent_argv(destination: &str, port: Option<u16>) {
        let argv = crate::collector::ssh_persistent::PersistentTransport::connect_args(
            &SshTarget::persistent_session_args(destination, port),
        );
        let expected = expected_persistent_argv(destination, port);
        assert_eq!(
            argv.len(),
            expected.len(),
            "ssh argv length for {destination}: {argv:?}"
        );
        assert_eq!(
            argv[..argv.len() - 1],
            expected[..expected.len() - 1],
            "ssh arguments for {destination}: {argv:?}"
        );
        let remote = argv.last().expect("remote command");
        assert!(
            remote.starts_with("sh -c '") && remote.ends_with('\''),
            "the remote command must be one shell-quoted argument: {remote:?}"
        );
        // The destination is the last ssh argument before the remote command.
        assert_eq!(
            argv[argv.len() - 2],
            destination,
            "the destination must be the last ssh argument: {argv:?}"
        );
        // ... and it never carries the display-only port suffix.
        if let Some(p) = port {
            assert_ne!(
                argv[argv.len() - 2],
                format!("{destination}:{p}"),
                "the port belongs in -p only: {argv:?}"
            );
        }
    }

    #[test]
    fn persistent_session_argv_without_a_port_ends_with_the_destination() {
        assert_persistent_argv("user@server.example.com", None);
        assert_persistent_argv("workstation", None);
    }

    #[test]
    fn persistent_session_argv_with_a_custom_port_puts_the_destination_last() {
        assert_persistent_argv("user@workstation.example", Some(54322));
        assert_persistent_argv("user@server.example.com", Some(2222));
        // An IPv6 destination keeps its own colons; the port travels in -p.
        assert_persistent_argv("::1", Some(2222));
    }

    #[test]
    fn persistent_session_argv_is_built_per_host() {
        for (destination, port, display) in [
            ("alpha", None, "alpha"),
            ("user@beta", Some(2200), "user@beta:2200"),
            ("gamma.example.com", Some(2222), "gamma.example.com:2222"),
            ("u@hpc", Some(2200), "u@hpc:2200"),
        ] {
            assert_persistent_argv(destination, port);
            // The last ssh argument is the plain destination: with a port it
            // must differ from the display form `host:port`.
            let argv = crate::collector::ssh_persistent::PersistentTransport::connect_args(
                &SshTarget::persistent_session_args(destination, port),
            );
            let dest_arg = &argv[argv.len() - 2];
            assert_eq!(dest_arg, destination, "{argv:?}");
            if port.is_some() {
                assert_ne!(dest_arg, display, "{argv:?}");
            } else {
                assert_eq!(dest_arg, display, "{argv:?}");
            }
        }
    }

    /// `--host`/`--hosts`/`--port` produce `[user@]host` destinations (never
    /// `host:port`) and a complete, valid persistent argv for each of them.
    #[test]
    fn cli_hosts_produce_a_valid_persistent_ssh_argv() {
        use clap::Parser;
        let cli = crate::cli::Cli::try_parse_from([
            "muxito",
            "--hosts",
            "workstation,akshit@workstation.example:54322,hpc",
            "--port",
            "2222",
        ])
        .expect("parse the host arguments");
        let settings = cli.settings().expect("settings");
        let mut seen: Vec<(String, Option<u16>, String)> = Vec::new();
        for target in &settings.targets {
            let crate::cli::HostTarget::Ssh {
                destination,
                port,
                display,
                ..
            } = target
            else {
                panic!("expected only remote targets, got {target:?}");
            };
            // The destination is the host name as OpenSSH expects it; `display`
            // is the human-readable form that carries the port.
            assert!(
                destination == "workstation"
                    || destination == "akshit@workstation.example"
                    || destination == "hpc",
                "unexpected destination {destination}"
            );
            assert!(!destination.contains(":2222") && !destination.contains(":54322"));
            assert_persistent_argv(destination, *port);
            // The argv never carries the display-only `user@host:port` form.
            let argv = crate::collector::ssh_persistent::PersistentTransport::connect_args(
                &SshTarget::persistent_session_args(destination, *port),
            );
            assert_ne!(*display, argv[argv.len() - 2], "{argv:?}");
            seen.push((destination.clone(), *port, display.clone()));
        }
        assert_eq!(
            seen,
            vec![
                (
                    "workstation".to_string(),
                    Some(2222),
                    "workstation:2222".to_string()
                ),
                (
                    "akshit@workstation.example".to_string(),
                    Some(54322),
                    "akshit@workstation.example:54322".to_string()
                ),
                ("hpc".to_string(), Some(2222), "hpc:2222".to_string()),
            ]
        );
    }
}

/// Windows only: the argument vector produced by the real connection path
/// (`SshTarget::new` → `session_args()` → `PersistentTransport::connect()`),
/// captured by starting a PowerShell recording stub instead of `ssh`.
#[cfg(all(test, not(unix)))]
mod windows_tests {
    use super::*;
    use std::path::{Path, PathBuf};
    use std::time::{Duration, Instant};

    fn temp_dir(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "muxito-win-ssh-{tag}-{}-{}",
            std::process::id(),
            crate::model::now_ms()
        ));
        std::fs::create_dir_all(&dir).expect("temp dir");
        dir
    }

    /// How the recording stub writes one argument (a newline would otherwise
    /// split the argument over several lines of the log).
    fn record_line(arg: &str) -> String {
        arg.replace('\r', "\\r").replace('\n', "\\n")
    }

    /// Run the real connection path with `powershell.exe -File <stub>` as the
    /// program so the stub records the complete argument vector of the
    /// persistent session (options, port, destination and the quoted remote
    /// command appended by `PersistentTransport::connect`).
    fn recorded_connect_argv(target: &SshTarget, dir: &Path) -> Vec<String> {
        let stub = dir.join("record.ps1");
        let log = dir.join("argv.txt");
        let _ = std::fs::remove_file(&log);
        std::fs::write(
            &stub,
            format!(
                "$ErrorActionPreference = 'Stop'\n\
                 $lines = foreach ($a in $args) {{ $a -replace \"`r\", '\\r' -replace \"`n\", '\\n' }}\n\
                 Set-Content -LiteralPath '{}' -Value @($lines) -Encoding ASCII\n",
                log.display()
            ),
        )
        .expect("write the recording stub");
        let mut argv = vec![
            "-NoProfile".to_string(),
            "-ExecutionPolicy".to_string(),
            "Bypass".to_string(),
            "-File".to_string(),
            stub.display().to_string(),
        ];
        argv.extend(target.session_args());
        let transport = PersistentTransport::connect("powershell.exe", &argv, &target.display)
            .expect("spawn the recording stub");
        let deadline = Instant::now() + Duration::from_secs(30);
        while !log.exists() && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(20));
        }
        std::thread::sleep(Duration::from_millis(150));
        transport.close();
        std::fs::read_to_string(&log)
            .expect("the stub recorded the arguments")
            .lines()
            .map(|l| l.to_string())
            .collect()
    }

    fn target(destination: &str, port: Option<u16>, display: &str) -> SshTarget {
        SshTarget::new(
            destination.to_string(),
            port,
            display.to_string(),
            display.to_string(),
        )
    }

    /// Custom port, `user@host`: options, `-p PORT`, the destination and one
    /// quoted remote command, in that order.
    #[test]
    fn the_connection_argv_has_port_destination_and_remote_command_in_order() {
        let dir = temp_dir("argv");
        let t = target(
            "akshit@workstation.example",
            Some(54322),
            "akshit@workstation.example:54322",
        );
        let recorded = recorded_connect_argv(&t, &dir);
        let expected: Vec<String> = PersistentTransport::connect_args(&t.session_args())
            .iter()
            .map(|a| record_line(a))
            .collect();
        assert_eq!(recorded, expected, "argv handed to ssh");
        assert_eq!(recorded.len(), 11, "{recorded:?}");
        assert_eq!(
            recorded[..7],
            [
                "-T",
                "-o",
                "ServerAliveInterval=30",
                "-o",
                "ServerAliveCountMax=3",
                "-o",
                "ConnectTimeout=10"
            ],
            "{recorded:?}"
        );
        assert_eq!(
            recorded[7..10],
            ["-p", "54322", "akshit@workstation.example"],
            "port, then the destination (no `:port` suffix): {recorded:?}"
        );
        assert!(
            recorded[10].starts_with("sh -c '") && recorded[10].ends_with('\''),
            "the last argument is the one quoted remote command: {:?}",
            recorded[10]
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Default port: no `-p`, the destination is the only non-option host
    /// argument and still comes before the remote command.
    #[test]
    fn the_connection_argv_without_a_port_ends_with_the_destination() {
        let dir = temp_dir("default-port");
        let t = target("workstation", None, "workstation");
        let recorded = recorded_connect_argv(&t, &dir);
        assert_eq!(recorded.len(), 9, "{recorded:?}");
        assert_eq!(recorded[7], "workstation");
        assert!(
            !recorded[..8].contains(&"-p".to_string()),
            "no -p without a custom port: {recorded:?}"
        );
        assert!(recorded[8].starts_with("sh -c '"), "{recorded:?}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Several targets (with and without a user name, with and without a
    /// custom port): each vector ends with its own destination.
    #[test]
    fn several_targets_each_get_their_own_destination() {
        for (destination, port, display, expected) in [
            (
                "user@server.example.com",
                None,
                "user@server.example.com",
                None,
            ),
            (
                "user@server.example.com",
                Some(2222),
                "user@server.example.com:2222",
                Some("2222"),
            ),
            ("hpc", Some(2200), "hpc:2200", Some("2200")),
            ("alpha.example", None, "alpha.example", None),
        ] {
            let t = target(destination, port, display);
            let argv = PersistentTransport::connect_args(&t.session_args());
            assert_eq!(
                argv[argv.len() - 2],
                destination,
                "the destination is the last ssh argument: {argv:?}"
            );
            if port.is_some() {
                // With a port, `display` is `host:port`; the argument must be
                // the plain destination, never the display form.
                assert_ne!(argv[argv.len() - 2], display, "{argv:?}");
                assert!(display.contains(':'), "{display}");
            } else {
                assert_eq!(display, destination, "{display} vs {destination}");
            }
            match expected {
                Some(p) => assert!(
                    argv.windows(2).any(|w| w[0] == "-p" && w[1] == p),
                    "missing -p {p}: {argv:?}"
                ),
                None => assert!(!argv.iter().any(|a| a == "-p"), "{argv:?}"),
            }
        }
    }
}
