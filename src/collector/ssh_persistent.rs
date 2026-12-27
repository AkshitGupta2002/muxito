//! Persistent single-connection SSH transport.
//!
//! OpenSSH connection multiplexing (`ControlMaster`/`ControlPath`) is a POSIX
//! feature; the native Windows OpenSSH client does not provide it. This module
//! keeps one authenticated `ssh` process per remote host alive instead and
//! exchanges small line-oriented requests with it over stdin/stdout:
//!
//! ```text
//! client -> remote loop            remote loop -> client
//! run +topo +gpu                   <collector payload lines ... #end>
//! <collector script lines>
//! __MUXITO_SCRIPT_END__
//!
//! cap %3 200                       D <captured line>
//!                                  D <captured line>
//!                                  E
//! ping                             PONG
//! quit                             (remote loop exits)
//! ```
//!
//! Properties that matter:
//!
//! * The remote side is a fixed POSIX `sh` loop with `set -f`; it never
//!   evaluates client text. The only variable input is the flag list of a
//!   `run` request (validated here: `+topo` / `+gpu`) and the pane id and line
//!   count of a `cap` request (validated by the caller with
//!   [`super::ssh::valid_pane_id`] and plain digits).
//! * The collector script is *not* interpolated into the remote command line:
//!   it is sent after the `run` request and ends with a sentinel line, so no
//!   quoting rules apply to it.
//! * Responses are framed by terminators (`#end` from the collector script,
//!   `E` after `D `-prefixed captured lines, `PONG`) and bounded in bytes and
//!   lines. A timeout or an unexpected line marks the session broken and the
//!   child is killed; later requests fail fast instead of hanging.
//! * The transport is used on Windows (where multiplexing is unavailable) and
//!   is covered by unit tests on Unix against a local `sh` stand-in for `ssh`.
//!
//! Authentication happens once, when the session is created (before the
//! dashboard enters raw mode), so OpenSSH can prompt for a password, a key
//! passphrase or a host key. Reconnecting after the session died would need
//! another prompt; the host stays failed with a clear message instead.

use std::collections::VecDeque;
use std::io::{BufRead, BufReader, Read, Write};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

/// Remote loop run as the single remote command `sh -c '<loop>'`.
///
/// OpenSSH joins the remote command arguments with single spaces and hands the
/// result to the remote user's shell, so the loop must reach `ssh` as one
/// properly quoted word (see [`shell_quote`] and
/// [`PersistentTransport::connect`]).
const REMOTE_LOOP: &str = r#"set -f
while IFS= read -r req; do
  case "$req" in
    "run "*)
      body=""
      while IFS= read -r line; do
        if [ "$line" = "__MUXITO_SCRIPT_END__" ]; then break; fi
        body="$body$line
"
      done
      printf '%s' "$body" | sh -s -- ${req#run }
      ;;
    "cap "*)
      set -- $req
      pane=$2
      lines=$3
      if [ "$lines" -gt 0 ] 2>/dev/null; then
        tmux capture-pane -p -J -t "$pane" -S "-$lines" 2>/dev/null | sed 's/^/D /'
      else
        tmux capture-pane -p -J -t "$pane" 2>/dev/null | sed 's/^/D /'
      fi
      printf 'E\n'
      ;;
    ping)
      printf 'PONG\n'
      ;;
    quit)
      exit 0
      ;;
  esac
done
"#;

/// Sentinel line that ends the streamed collector script.
const SCRIPT_END: &str = "__MUXITO_SCRIPT_END__";
/// Line that ends a collector payload (printed by the remote script itself).
const PAYLOAD_END: &str = "#end";
/// Line that ends a captured pane (see the remote loop).
const CAPTURE_END: &str = "E";
/// Reply to a `ping` request.
const PONG: &str = "PONG";
/// Upper bound on lines accepted for one response (guards memory).
const MAX_LINES: usize = 200_000;
/// How many stderr lines of the `ssh` child are kept for error messages.
const MAX_STDERR_LINES: usize = 6;
/// Maximum characters kept per stderr line (after sanitization).
const MAX_STDERR_LINE_CHARS: usize = 160;
/// Maximum bytes of one stderr line that are buffered while reading.
const MAX_STDERR_LINE_BYTES: usize = 2048;

/// Bounded, sanitized tail of what the `ssh` child wrote to stderr.
///
/// OpenSSH writes its diagnostics there ("Permission denied (password,
/// publickey).", "Host key verification failed.", "Connection refused", the
/// host-key fingerprint prompt, ...). The lines are kept for error messages
/// only: they are sanitized, bounded and never written to the dashboard, so
/// server-controlled text cannot inject escape sequences into the TUI. OpenSSH
/// never writes passwords or passphrases to stderr.
type StderrTail = Arc<Mutex<VecDeque<String>>>;

fn push_stderr_line(tail: &StderrTail, raw: &[u8]) {
    let text = String::from_utf8_lossy(raw);
    let line = crate::sanitize::sanitize_line(text.trim(), MAX_STDERR_LINE_CHARS);
    if line.is_empty() {
        return;
    }
    let mut guard = tail.lock().unwrap_or_else(|e| e.into_inner());
    if guard.len() == MAX_STDERR_LINES {
        guard.pop_front();
    }
    guard.push_back(line);
}

/// Drain a pipe line by line into `tail`.
///
/// Runs on its own thread and always reads until EOF, so a child that writes
/// a lot to stderr can never block on a full pipe (no deadlock), while memory
/// stays bounded: only the last [`MAX_STDERR_LINES`] sanitized lines are kept
/// and an endless line without a newline is dropped beyond
/// [`MAX_STDERR_LINE_BYTES`].
fn read_stderr<R: Read>(mut reader: R, tail: StderrTail, done: Arc<AtomicBool>) {
    let mut chunk = [0u8; 4096];
    let mut line: Vec<u8> = Vec::new();
    loop {
        let n = match reader.read(&mut chunk) {
            Ok(0) => break,
            Ok(n) => n,
            Err(_) => break,
        };
        for &byte in &chunk[..n] {
            if byte == b'\n' {
                push_stderr_line(&tail, &line);
                line.clear();
            } else if line.len() < MAX_STDERR_LINE_BYTES {
                line.push(byte);
            }
        }
    }
    if !line.is_empty() {
        push_stderr_line(&tail, &line);
    }
    done.store(true, Ordering::Relaxed);
}

struct Session {
    child: Option<Child>,
    stdin: Option<ChildStdin>,
    rx: Option<Receiver<String>>,
    stderr: StderrTail,
    /// Set by the stderr reader thread when the pipe reached EOF.
    stderr_done: Arc<AtomicBool>,
    broken: Option<String>,
}

impl Session {
    /// Stop the session: close the request pipe, wait briefly for the child to
    /// exit on its own, kill it otherwise, reap it and give the stderr reader a
    /// moment to finish. Returns the child's exit code when there was one.
    ///
    /// The stderr thread is never joined unconditionally: a grandchild (or an
    /// askpass helper) that inherited the pipe could keep it open after `ssh`
    /// died and a join would block the collector forever.
    fn shutdown(&mut self) -> Option<i32> {
        // Closing stdin lets the remote loop exit on EOF even if the kill
        // below only reaches the local `ssh` process.
        self.stdin.take();
        let mut code = None;
        if let Some(mut child) = self.child.take() {
            let deadline = Instant::now() + Duration::from_millis(300);
            loop {
                match child.try_wait() {
                    Ok(Some(status)) => {
                        code = Some(status.code().unwrap_or(-1));
                        break;
                    }
                    Ok(None) if Instant::now() < deadline => {
                        thread::sleep(Duration::from_millis(10))
                    }
                    _ => {
                        let _ = child.kill();
                        let _ = child.wait();
                        break;
                    }
                }
            }
        }
        let deadline = Instant::now() + Duration::from_millis(150);
        while !self.stderr_done.load(Ordering::Relaxed) && Instant::now() < deadline {
            thread::sleep(Duration::from_millis(5));
        }
        code
    }

    /// Last sanitized stderr lines of the child, joined for an error message.
    fn stderr_summary(&self) -> String {
        let guard = self.stderr.lock().unwrap_or_else(|e| e.into_inner());
        guard
            .iter()
            .rev()
            .take(2)
            .rev()
            .cloned()
            .collect::<Vec<_>>()
            .join(" | ")
    }
}

/// Turn an exit status and the captured stderr into a suffix for error
/// messages: `" (exit status 255): Permission denied (password,publickey)."`.
fn describe_failure(code: Option<i32>, stderr: &str) -> String {
    let mut out = String::new();
    if let Some(code) = code {
        out.push_str(&format!(" (exit status {code})"));
    }
    if !stderr.is_empty() {
        out.push_str(": ");
        out.push_str(stderr);
    }
    out
}

/// Quote `value` as a single POSIX shell word.
///
/// The value is wrapped in single quotes and every embedded `'` becomes
/// `'\''` (close the quote, add an escaped quote, reopen it). Inside single
/// quotes a POSIX shell treats every other character - `$`, backticks,
/// backslashes, double quotes, semicolons, newlines - literally, so nothing
/// else needs escaping. The result is safe to hand to `ssh` as the remote
/// command, where the remote login shell parses it again.
fn shell_quote(value: &str) -> String {
    let mut out = String::with_capacity(value.len() + 2);
    out.push('\'');
    for ch in value.chars() {
        if ch == '\'' {
            out.push_str("'\\''");
        } else {
            out.push(ch);
        }
    }
    out.push('\'');
    out
}

/// Handle to one persistent SSH session. Cheap to clone; requests are
/// serialised by an internal mutex.
#[derive(Clone)]
pub struct PersistentTransport {
    inner: Arc<Mutex<Session>>,
    display: String,
}

impl std::fmt::Debug for PersistentTransport {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "PersistentTransport({})", self.display)
    }
}

/// Let OpenSSH delegate every interactive question to muxito's askpass helper.
///
/// The persistent session owns `ssh`'s stdin and stdout for the protocol and
/// pipes its stderr for diagnostics, so OpenSSH has no way to prompt: the
/// Win32 client waits on a console that may not exist (Git Bash/mintty, a
/// redirected session) and the Git/MSYS2 client falls back to an empty password
/// when it cannot open `/dev/tty`. With `SSH_ASKPASS_REQUIRE=force` (OpenSSH
/// 8.4+) OpenSSH calls `$SSH_ASKPASS` instead - for passwords, key
/// passphrases and the host-key confirmation question - and muxito's own
/// binary ([`crate::askpass`]) answers it on the user's terminal.
///
/// An `SSH_ASKPASS` that is already set in the environment is left alone, so a
/// user-supplied askpass helper (or the automated SSH tests) keeps working.
fn configure_askpass(cmd: &mut Command) {
    if std::env::var_os("SSH_ASKPASS").is_none() {
        if let Ok(exe) = std::env::current_exe() {
            cmd.env("SSH_ASKPASS", exe);
            cmd.env(crate::askpass::MARKER_ENV, "1");
        }
    }
    cmd.env("SSH_ASKPASS_REQUIRE", "force");
}

/// Whether the executable was momentarily busy (`ETXTBSY`).
///
/// This happens when the program file is being written while it is executed:
/// a package manager replacing `ssh` at that moment, or a fork that inherited
/// the descriptor of a script that is still being written.
#[cfg(unix)]
fn is_text_file_busy(e: &std::io::Error) -> bool {
    e.raw_os_error() == Some(26) // ETXTBSY on Linux and macOS
}

#[cfg(not(unix))]
fn is_text_file_busy(_e: &std::io::Error) -> bool {
    false
}

/// Spawn `cmd`, retrying briefly while the program file is busy.
fn spawn_child(cmd: &mut Command, program: &str) -> Result<Child, String> {
    for attempt in 0..20 {
        match cmd.spawn() {
            Ok(child) => return Ok(child),
            Err(e) if is_text_file_busy(&e) && attempt < 19 => {
                thread::sleep(Duration::from_millis(10));
            }
            Err(e) => return Err(format!("failed to run {program}: {e}")),
        }
    }
    Err(format!("failed to run {program}: still busy"))
}

/// Spawn `program` with exactly `args` and attach pipes for the protocol.
///
/// stdout carries the request/response protocol, stdin carries the requests,
/// and stderr is piped to a reader thread that keeps a bounded, sanitized tail
/// for error messages. Discarding stderr would hide OpenSSH's diagnostics
/// ("Permission denied", "Host key verification failed", the host-key
/// fingerprint, ...) and leave a failed connection without a reason.
fn spawn_session(program: &str, args: &[String]) -> Result<Session, String> {
    let mut cmd = Command::new(program);
    cmd.args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    configure_askpass(&mut cmd);
    let mut child = spawn_child(&mut cmd, program)?;
    let stdin = child.stdin.take();
    let stdout = child.stdout.take();
    let (tx, rx) = mpsc::channel();
    if let Some(out) = stdout {
        // One reader thread per session: requests are answered strictly in
        // order, so lines are routed to whichever request is waiting.
        thread::spawn(move || {
            let reader = BufReader::new(out);
            for line in reader.lines() {
                match line {
                    Ok(l) => {
                        if tx.send(l).is_err() {
                            break;
                        }
                    }
                    Err(_) => break,
                }
            }
        });
    }
    let stderr: StderrTail = Arc::new(Mutex::new(VecDeque::new()));
    let stderr_done = Arc::new(AtomicBool::new(false));
    if let Some(err) = child.stderr.take() {
        let tail = Arc::clone(&stderr);
        let done = Arc::clone(&stderr_done);
        thread::spawn(move || read_stderr(err, tail, done));
    } else {
        stderr_done.store(true, Ordering::Relaxed);
    }
    Ok(Session {
        child: Some(child),
        stdin,
        rx: Some(rx),
        stderr,
        stderr_done,
        broken: None,
    })
}

impl PersistentTransport {
    /// The complete argument vector handed to `ssh`: the target's options,
    /// custom port and destination, followed by the one shell-quoted remote
    /// command.
    ///
    /// OpenSSH does not preserve the local argument boundaries: it joins the
    /// remote command arguments with single spaces and the remote login shell
    /// parses the result. Passing `sh`, `-c` and the multiline loop as three
    /// arguments would therefore reach the remote shell as
    /// `sh -c set -f <newline> while ...`, which runs `sh -c set` and exits
    /// immediately. The loop must be quoted as one word.
    pub(crate) fn connect_args(args: &[String]) -> Vec<String> {
        let mut full: Vec<String> = Vec::with_capacity(args.len() + 1);
        full.extend(args.iter().cloned());
        full.push(format!("sh -c {}", shell_quote(REMOTE_LOOP)));
        full
    }

    /// Start an SSH session: the spawned command is
    /// `program <args> "sh -c '<loop>'"`, i.e. the user's `ssh` with its
    /// options and destination followed by one shell-quoted remote command.
    pub fn connect(program: &str, args: &[String], display: &str) -> Result<Self, String> {
        let full = Self::connect_args(args);
        Self::from_command(program, &full, display)
    }

    /// Start a session from an explicit command line (`program <args>`).
    ///
    /// The command must speak the request/response protocol on stdin/stdout.
    /// This exists so the protocol can also be tested on Windows against a
    /// native stand-in for the remote loop instead of a POSIX `sh`.
    pub fn from_command(program: &str, args: &[String], display: &str) -> Result<Self, String> {
        let session = spawn_session(program, args)?;
        Ok(Self {
            inner: Arc::new(Mutex::new(session)),
            display: display.to_string(),
        })
    }

    /// Send a `ping` and wait for `PONG`.
    pub fn ping(&self, timeout: Duration) -> Result<(), String> {
        self.request(&["ping".to_string()], PONG, timeout, 1024)?;
        Ok(())
    }

    /// Run the collector script with `flags` (`+topo`, `+gpu`) and return the
    /// payload text (everything up to and including the `#end` line).
    pub fn run_script(
        &self,
        flags: &[&str],
        script: &str,
        timeout: Duration,
        max_bytes: usize,
    ) -> Result<String, String> {
        for flag in flags {
            if !matches!(*flag, "+topo" | "+gpu") {
                return Err(format!("refusing unknown remote flag '{flag}'"));
            }
        }
        let mut request: Vec<String> = Vec::with_capacity(4);
        // The trailing space matters: it keeps the request in the "run " form
        // even when no flags are given, and `${req#run }` then expands to nothing.
        request.push(format!("run {}", flags.join(" ")));
        for line in script.lines() {
            if line == SCRIPT_END {
                return Err("collector script contains the protocol sentinel".to_string());
            }
            request.push(line.to_string());
        }
        request.push(SCRIPT_END.to_string());
        let lines = self.request(&request, PAYLOAD_END, timeout, max_bytes)?;
        let mut out = lines.join("\n");
        out.push('\n');
        Ok(out)
    }

    /// Capture a pane over the session: `D `-prefixed lines until `E`.
    pub fn capture(
        &self,
        pane_id: &str,
        scrollback: usize,
        timeout: Duration,
    ) -> Result<String, String> {
        let request = vec![format!("cap {pane_id} {scrollback}")];
        let lines = self.request(&request, CAPTURE_END, timeout, 2 * 1024 * 1024)?;
        let mut out = String::new();
        for line in &lines {
            if line == CAPTURE_END {
                break;
            }
            let Some(text) = line.strip_prefix("D ") else {
                return Err(format!(
                    "unexpected line in a remote capture reply from {}",
                    self.display
                ));
            };
            out.push_str(text);
            out.push('\n');
        }
        Ok(out)
    }

    /// Ask the remote loop to exit and reap the child. Safe to call twice.
    pub fn close(&self) {
        let mut session = self.lock();
        if let Some(mut stdin) = session.stdin.take() {
            let _ = stdin.write_all(b"quit\n");
            let _ = stdin.flush();
            // Dropping stdin closes the pipe, so the remote loop also exits.
        }
        session.shutdown();
        session.rx = None;
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Session> {
        self.inner.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Remember why the session broke (once) and kill the child.
    ///
    /// The OpenSSH exit status and the tail of its stderr are appended to the
    /// message, so the caller sees e.g.
    /// `ssh connection to user@host closed (exit status 255): Permission denied
    /// (password,publickey).` instead of a bare "closed".
    fn mark_broken(&self, session: &mut Session, message: &str) -> String {
        if session.broken.is_none() {
            let code = session.shutdown();
            let stderr = session.stderr_summary();
            let full = format!("{message}{}", describe_failure(code, &stderr));
            session.broken = Some(full);
        }
        session
            .broken
            .clone()
            .unwrap_or_else(|| message.to_string())
    }
}

impl PersistentTransport {
    /// Send `request` lines and collect response lines up to `term`.
    fn request(
        &self,
        request: &[String],
        term: &str,
        timeout: Duration,
        max_bytes: usize,
    ) -> Result<Vec<String>, String> {
        let mut session = self.lock();
        if let Some(err) = &session.broken {
            return Err(format!("{err} (restart muxito to reconnect)"));
        }
        {
            let Some(stdin) = session.stdin.as_mut() else {
                return Err(format!("ssh session to {} is not connected", self.display));
            };
            let mut write_failed = false;
            for line in request {
                if writeln!(stdin, "{line}").is_err() {
                    write_failed = true;
                    break;
                }
            }
            if !write_failed && stdin.flush().is_err() {
                write_failed = true;
            }
            if write_failed {
                let msg = format!("ssh connection to {} closed", self.display);
                return Err(self.mark_broken(&mut session, &msg));
            }
        }
        let deadline = Instant::now() + timeout;
        let mut out: Vec<String> = Vec::new();
        let mut bytes = 0usize;
        loop {
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                let msg = format!(
                    "ssh request to {} timed out after {:.1}s",
                    self.display,
                    timeout.as_secs_f32()
                );
                return Err(self.mark_broken(&mut session, &msg));
            }
            let received = match session.rx.as_ref() {
                Some(rx) => rx.recv_timeout(remaining),
                None => {
                    let msg = format!("ssh connection to {} closed", self.display);
                    return Err(self.mark_broken(&mut session, &msg));
                }
            };
            match received {
                Ok(line) => {
                    bytes += line.len() + 1;
                    out.push(line.clone());
                    if line == term {
                        return Ok(out);
                    }
                    if out.len() > MAX_LINES || bytes > max_bytes {
                        let msg =
                            format!("remote reply from {} exceeded the size limit", self.display);
                        return Err(self.mark_broken(&mut session, &msg));
                    }
                }
                Err(RecvTimeoutError::Timeout) => continue,
                Err(RecvTimeoutError::Disconnected) => {
                    let msg = format!("ssh connection to {} closed", self.display);
                    return Err(self.mark_broken(&mut session, &msg));
                }
            }
        }
    }
}

#[cfg(all(test, windows))]
mod windows_tests {
    use super::*;
    use std::path::PathBuf;

    /// A PowerShell script that speaks the same protocol as the remote loop,
    /// so the transport's framing, validation and lifecycle are exercised
    /// natively on Windows without a POSIX shell or a remote host.
    const STUB: &str = r#"
$ErrorActionPreference = 'Stop'
$in = [Console]::In
$out = [Console]::Out
while ($true) {
    $req = $in.ReadLine()
    if ($null -eq $req) { break }
    if ($req -eq 'ping') {
        $out.WriteLine('PONG'); $out.Flush()
    } elseif ($req -eq 'run' -or $req.StartsWith('run ')) {
        while ($true) {
            $line = $in.ReadLine()
            if ($null -eq $line -or $line -eq '__MUXITO_SCRIPT_END__') { break }
        }
        $out.WriteLine('#host stubhost')
        $out.WriteLine('#end')
        $out.Flush()
    } elseif ($req.StartsWith('cap ')) {
        $out.WriteLine('D hello from the stub')
        $out.WriteLine('E')
        $out.Flush()
    } elseif ($req -eq 'quit') {
        break
    }
}
"#;

    fn stub_path(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "muxito-persist-{tag}-{}-{}",
            std::process::id(),
            crate::model::now_ms()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("stub.ps1");
        std::fs::write(&path, STUB).unwrap();
        path
    }

    fn connect_stub(tag: &str) -> (PersistentTransport, PathBuf) {
        let path = stub_path(tag);
        let args = vec![
            "-NoProfile".to_string(),
            "-ExecutionPolicy".to_string(),
            "Bypass".to_string(),
            "-File".to_string(),
            path.to_string_lossy().to_string(),
        ];
        let t = PersistentTransport::from_command("powershell.exe", &args, "stub")
            .expect("spawn the PowerShell stub");
        (t, path)
    }

    #[test]
    fn ping_run_capture_and_close_on_windows() {
        let (t, path) = connect_stub("run");
        t.ping(Duration::from_secs(20)).expect("ping");

        let payload = t
            .run_script(&["+topo"], "#stub", Duration::from_secs(20), 64 * 1024)
            .expect("run");
        assert!(payload.contains("#host stubhost"), "{payload}");
        assert!(payload.trim_end().ends_with("#end"), "{payload}");

        let capture = t
            .capture("%3", 5, Duration::from_secs(20))
            .expect("capture");
        assert_eq!(capture, "hello from the stub\n");

        t.close();
        assert!(
            t.ping(Duration::from_secs(3)).is_err(),
            "closed session must fail"
        );
        let _ = std::fs::remove_dir_all(path.parent().unwrap());
    }

    #[test]
    fn flags_are_validated_before_they_reach_the_remote_side_on_windows() {
        let (t, path) = connect_stub("validate");
        let err = t
            .run_script(&["+topo; calc.exe"], "true", Duration::from_secs(5), 4096)
            .unwrap_err();
        assert!(err.contains("refusing unknown remote flag"), "{err}");
        t.close();
        let _ = std::fs::remove_dir_all(path.parent().unwrap());
    }

    #[test]
    fn a_missing_reply_times_out_and_breaks_the_session_on_windows() {
        let (t, path) = connect_stub("timeout");
        t.ping(Duration::from_secs(20)).expect("ping");
        let err = t
            .request(
                &["unknown-request".to_string()],
                "PONG",
                Duration::from_millis(500),
                4096,
            )
            .unwrap_err();
        assert!(err.contains("timed out"), "{err}");
        let err = t.ping(Duration::from_secs(3)).unwrap_err();
        assert!(err.contains("restart muxito"), "{err}");
        t.close();
        let _ = std::fs::remove_dir_all(path.parent().unwrap());
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::path::{Path, PathBuf};

    /// A stand-in for the `ssh` client that reproduces how OpenSSH hands a
    /// remote command to the server: connection options and the destination are
    /// dropped, the remaining arguments are joined with single spaces into one
    /// command string and that string is executed by the remote login shell
    /// (`sh -c "<joined>"`). Local argument boundaries are *not* preserved,
    /// exactly as with the real client.
    ///
    /// `prelude` is shell code that runs before the option parsing (it can
    /// record `"$@"` or set up a `PATH` shim for the remote side).
    fn fake_ssh_with(dir: &Path, prelude: &str) -> PathBuf {
        use std::os::unix::fs::PermissionsExt;
        let path = dir.join("ssh-standin");
        let script = format!(
            "#!/bin/sh\n\
             {prelude}\n\
             while [ $# -gt 0 ]; do\n\
               case \"$1\" in\n\
                 -o|-p|-S) shift 2 ;;\n\
                 -*) shift ;;\n\
                 *) shift; break ;;\n\
               esac\n\
             done\n\
             [ $# -gt 0 ] || exit 0\n\
             cmd=$1\n\
             shift\n\
             for arg in \"$@\"; do cmd=\"$cmd $arg\"; done\n\
             exec sh -c \"$cmd\"\n"
        );
        std::fs::write(&path, script).expect("write stand-in");
        let mut perms = std::fs::metadata(&path).unwrap().permissions();
        perms.set_mode(0o755);
        std::fs::set_permissions(&path, perms).unwrap();
        path
    }

    fn fake_ssh(dir: &Path) -> PathBuf {
        fake_ssh_with(dir, ":")
    }

    fn temp_dir(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "muxito-persist-{tag}-{}-{}",
            std::process::id(),
            crate::model::now_ms()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    /// Write an executable stand-in with the given shell body.
    fn stand_in(dir: &Path, name: &str, body: &str) -> PathBuf {
        use std::os::unix::fs::PermissionsExt;
        let path = dir.join(name);
        std::fs::write(&path, format!("#!/bin/sh\n{body}")).expect("write stand-in");
        let mut perms = std::fs::metadata(&path).unwrap().permissions();
        perms.set_mode(0o755);
        std::fs::set_permissions(&path, perms).unwrap();
        path
    }

    #[test]
    fn ping_run_and_close_over_one_session() {
        let dir = temp_dir("run");
        let program = fake_ssh(&dir);
        let args = vec![
            "-o".to_string(),
            "BatchMode=yes".to_string(),
            "user@host".to_string(),
        ];
        let t = PersistentTransport::connect(program.to_str().unwrap(), &args, "user@host")
            .expect("connect");
        t.ping(Duration::from_secs(10)).expect("ping");

        // A tiny script with the same framing as the real collector script.
        let script = "printf '#muxito-payload 1\\n#host testhost\\n#end\\n'";
        let payload = t
            .run_script(&["+topo"], script, Duration::from_secs(10), 64 * 1024)
            .expect("run");
        assert!(payload.contains("#host testhost"), "{payload}");
        assert!(payload.trim_end().ends_with("#end"), "{payload}");

        // A second request on the same session must work as well.
        let payload = t
            .run_script(&[], script, Duration::from_secs(10), 64 * 1024)
            .expect("second run");
        assert!(payload.contains("#muxito-payload 1"));

        t.close();
        assert!(
            t.ping(Duration::from_secs(2)).is_err(),
            "closed session must fail"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn flags_are_validated_before_they_reach_the_remote_shell() {
        let dir = temp_dir("validate");
        let program = fake_ssh(&dir);
        let args = vec!["user@host".to_string()];
        let t =
            PersistentTransport::connect(program.to_str().unwrap(), &args, "user@host").unwrap();
        let err = t
            .run_script(&["+topo; rm -rf /"], "true", Duration::from_secs(5), 4096)
            .unwrap_err();
        assert!(err.contains("refusing unknown remote flag"), "{err}");
        t.close();
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_missing_reply_times_out_and_breaks_the_session() {
        let dir = temp_dir("timeout");
        let program = fake_ssh(&dir);
        let args = vec!["user@host".to_string()];
        let t =
            PersistentTransport::connect(program.to_str().unwrap(), &args, "user@host").unwrap();
        t.ping(Duration::from_secs(10)).expect("ping");
        // Unknown request: the remote loop ignores it, so no reply ever comes.
        let err = t
            .request(
                &["unknown-request".to_string()],
                "PONG",
                Duration::from_millis(300),
                4096,
            )
            .unwrap_err();
        assert!(err.contains("timed out"), "{err}");
        let err = t.ping(Duration::from_secs(2)).unwrap_err();
        assert!(err.contains("restart muxito"), "{err}");
        t.close();
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn capture_framing_is_empty_without_a_remote_tmux() {
        let dir = temp_dir("capture");
        let program = fake_ssh(&dir);
        let args = vec!["user@host".to_string()];
        let t =
            PersistentTransport::connect(program.to_str().unwrap(), &args, "user@host").unwrap();
        // No tmux in this test environment: `capture-pane` prints nothing, so
        // the reply is just the terminator and the capture is empty.
        let out = t
            .capture("%5", 10, Duration::from_secs(10))
            .expect("capture");
        assert_eq!(out, "");
        t.close();
        let _ = std::fs::remove_dir_all(&dir);
    }

    // --- remote command quoting ---------------------------------------------

    #[test]
    fn shell_quote_makes_one_word_for_a_posix_shell() {
        assert_eq!(shell_quote("plain"), "'plain'");
        assert_eq!(shell_quote("it's"), "'it'\\''s'");
        assert_eq!(shell_quote("a 'b' c"), "'a '\\''b'\\'' c'");
        assert_eq!(
            shell_quote("$HOME `id` \"x\" \\ ;"),
            "'$HOME `id` \"x\" \\ ;'"
        );
        let quoted = format!("sh -c {}", shell_quote(REMOTE_LOOP));
        assert!(quoted.starts_with("sh -c '"), "{quoted}");
        assert!(quoted.ends_with('\''), "{quoted}");
        assert!(
            quoted.contains('\n'),
            "the multiline loop stays inside the quotes"
        );
    }

    #[test]
    fn the_remote_command_reaches_ssh_as_one_quoted_argument() {
        let dir = temp_dir("argv");
        // Record what `ssh` is invoked with, before the stand-in parses it:
        // one file per argument keeps a multiline argument intact.
        let prelude = format!(
            "i=0; for a in \"$@\"; do i=$((i + 1)); printf '%s' \"$a\" > \"{}/argv.$i\"; done; printf '%s' \"$#\" > \"{}/argv.count\"",
            dir.display(),
            dir.display()
        );
        let program = fake_ssh_with(&dir, &prelude);
        let args = vec![
            "-o".to_string(),
            "BatchMode=yes".to_string(),
            "user@host".to_string(),
        ];
        let t =
            PersistentTransport::connect(program.to_str().unwrap(), &args, "user@host").unwrap();
        t.ping(Duration::from_secs(10))
            .expect("ping over the quoted remote loop");
        t.close();
        let count = std::fs::read_to_string(dir.join("argv.count")).unwrap();
        assert_eq!(count, "4", "expected 4 arguments to ssh");
        let arg = |n: usize| std::fs::read_to_string(dir.join(format!("argv.{n}"))).unwrap();
        assert_eq!(arg(1), "-o");
        assert_eq!(arg(2), "BatchMode=yes");
        assert_eq!(arg(3), "user@host");
        assert_eq!(
            arg(4),
            format!("sh -c {}", shell_quote(REMOTE_LOOP)),
            "the remote command must be a single shell-quoted argument"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_quoted_form_keeps_the_protocol_stream_clean() {
        // With the quoted command the remote loop is the only thing that talks
        // to us: the first reply to `ping` is exactly `PONG`.
        let dir = temp_dir("argv-clean");
        let program = fake_ssh(&dir);
        let args = vec!["user@host".to_string()];
        let t =
            PersistentTransport::connect(program.to_str().unwrap(), &args, "user@host").unwrap();
        let lines = t
            .request(
                &["ping".to_string()],
                PONG,
                Duration::from_secs(10),
                1 << 20,
            )
            .expect("ping");
        assert_eq!(
            lines,
            vec![PONG.to_string()],
            "unexpected output: {lines:?}"
        );
        t.close();
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_unquoted_form_pollutes_the_protocol_stream() {
        // Pins the defect this module had: `ssh host sh -c <loop>` reaches the
        // remote shell as `sh -c set -f <newline> while ...`, so the shell
        // first runs `sh -c set` - printing every shell variable into our
        // protocol stream - and then executes the loop itself, without the
        // `set -f` (noglob) that was meant for it. If the stand-in preserved
        // local argument boundaries, the reply would be a plain `PONG`.
        let dir = temp_dir("argv-broken");
        let program = fake_ssh(&dir);
        let mut args = vec!["user@host".to_string(), "sh".to_string(), "-c".to_string()];
        args.push(REMOTE_LOOP.to_string());
        let t = PersistentTransport::from_command(program.to_str().unwrap(), &args, "user@host")
            .unwrap();
        let lines = t
            .request(
                &["ping".to_string()],
                PONG,
                Duration::from_secs(10),
                1 << 20,
            )
            .expect("the loop still answers, after the junk");
        assert!(
            lines.len() > 1,
            "expected junk before PONG with the unquoted form: {lines:?}"
        );
        assert_eq!(lines.last().map(String::as_str), Some(PONG));
        assert!(
            lines.iter().any(|l| l.contains('=')),
            "expected `set` output before PONG: {lines:?}"
        );
        t.close();
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn streamed_scripts_are_not_reinterpreted_by_the_remote_shell() {
        // The collector script travels over stdin after the `run` request, so
        // quotes, variables and substitutions inside it must reach `sh -s`
        // unchanged (they are part of the script, not of the ssh command).
        let dir = temp_dir("script-quote");
        let program = fake_ssh(&dir);
        let args = vec!["user@host".to_string()];
        let t =
            PersistentTransport::connect(program.to_str().unwrap(), &args, "user@host").unwrap();
        let script = r#"printf '#single %s\n' "it's a single quote"
printf '#sq %s\n' 'say "hi"'
printf '#literal %s\n' '$(id -u) `id -u` $HOME ; | &'
VAR=shellvar; printf '#var %s\n' "$VAR"
printf '#sub %s\n' "$(printf nested)"
printf '#end\n'
"#;
        let payload = t
            .run_script(&["+topo"], script, Duration::from_secs(10), 64 * 1024)
            .expect("run");
        assert!(payload.contains("#single it's a single quote"), "{payload}");
        assert!(payload.contains("#sq say \"hi\""), "{payload}");
        assert!(
            payload.contains("#literal $(id -u) `id -u` $HOME ; | &"),
            "{payload}"
        );
        assert!(payload.contains("#var shellvar"), "{payload}");
        assert!(payload.contains("#sub nested"), "{payload}");
        assert!(payload.trim_end().ends_with("#end"), "{payload}");
        t.close();
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn multiple_cycles_and_a_capture_share_one_persistent_session() {
        let dir = temp_dir("cycles");
        let bin = dir.join("bin");
        std::fs::create_dir_all(&bin).unwrap();
        let tmux_log = dir.join("tmux-args.txt");
        // A `tmux` on the remote PATH: records how the loop calls it and
        // answers `capture-pane` with two raw lines.
        stand_in(
            &bin,
            "tmux",
            &format!(
                "printf '%s\\n' \"$*\" >> \"{}\"\n\
                 case \"$1\" in\n\
                   capture-pane) printf 'remote line one\\nremote line two\\n' ;;\n\
                 esac\n",
                tmux_log.display()
            ),
        );
        let prelude = format!("PATH=\"{}:$PATH\"; export PATH", bin.display());
        let program = fake_ssh_with(&dir, &prelude);
        let args = vec!["user@host".to_string()];
        let t =
            PersistentTransport::connect(program.to_str().unwrap(), &args, "user@host").unwrap();
        t.ping(Duration::from_secs(10)).expect("handshake");

        for cycle in 0..3 {
            let script = format!("printf '#cycle {cycle}\\n#end\\n'");
            let payload = t
                .run_script(
                    &["+topo", "+gpu"],
                    &script,
                    Duration::from_secs(10),
                    64 * 1024,
                )
                .expect("run");
            assert!(payload.contains(&format!("#cycle {cycle}")), "{payload}");
            assert!(payload.trim_end().ends_with("#end"), "{payload}");
        }

        let out = t
            .capture("%3", 7, Duration::from_secs(10))
            .expect("capture");
        assert_eq!(out, "remote line one\nremote line two\n");
        let logged = std::fs::read_to_string(&tmux_log).unwrap();
        assert!(
            logged.contains("capture-pane -p -J -t %3 -S -7"),
            "{logged}"
        );

        t.close();
        assert!(
            t.ping(Duration::from_secs(2)).is_err(),
            "the session must be closed after close()"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    // --- askpass environment ------------------------------------------------

    #[test]
    fn the_ssh_child_is_told_to_use_the_askpass_helper() {
        let dir = temp_dir("askpass-env");
        let log = dir.join("env.txt");
        let prelude = format!(
            "{{ printf 'SSH_ASKPASS=%s\\n' \"${{SSH_ASKPASS:-}}\"; \
               printf 'SSH_ASKPASS_REQUIRE=%s\\n' \"${{SSH_ASKPASS_REQUIRE:-}}\"; \
               printf 'MUXITO_SSH_ASKPASS=%s\\n' \"${{MUXITO_SSH_ASKPASS:-}}\"; }} > \"{}\"",
            log.display()
        );
        let program = fake_ssh_with(&dir, &prelude);
        let args = vec!["user@host".to_string()];
        let t =
            PersistentTransport::connect(program.to_str().unwrap(), &args, "user@host").unwrap();
        t.ping(Duration::from_secs(10)).expect("ping");
        t.close();
        let text = std::fs::read_to_string(&log).unwrap();
        assert!(text.contains("SSH_ASKPASS_REQUIRE=force"), "{text}");
        let askpass = text
            .lines()
            .find_map(|l| l.strip_prefix("SSH_ASKPASS="))
            .unwrap_or_default()
            .to_string();
        assert!(
            !askpass.is_empty(),
            "an askpass helper must be named: {text}"
        );
        if std::env::var_os("SSH_ASKPASS").is_none() {
            // Not overridden by the user: muxito itself is the helper.
            assert!(text.contains("MUXITO_SSH_ASKPASS=1"), "{text}");
            let exe = std::env::current_exe().unwrap();
            assert_eq!(std::path::Path::new(&askpass), exe.as_path(), "{text}");
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    // --- stderr diagnostics -------------------------------------------------

    #[test]
    fn a_failed_ssh_reports_its_diagnostics_and_exit_status() {
        let dir = temp_dir("stderr-fail");
        // What OpenSSH prints when authentication is rejected.
        let program = stand_in(
            &dir,
            "ssh-denied",
            "printf '%s\\n' \"Warning: Permanently added 'host' (ED25519) to the list of known hosts.\" >&2\n\
             printf '%s\\n' 'user@host: Permission denied (password,publickey).' >&2\n\
             exit 255\n",
        );
        let args = vec!["user@host".to_string()];
        let t =
            PersistentTransport::connect(program.to_str().unwrap(), &args, "user@host").unwrap();
        let err = t
            .ping(Duration::from_secs(10))
            .expect_err("authentication failure must be reported");
        assert!(err.contains("closed"), "{err}");
        assert!(err.contains("(exit status 255)"), "{err}");
        assert!(
            err.contains("Permission denied (password,publickey)."),
            "{err}"
        );
        // The session stays broken and repeats the same explanation.
        let again = t.ping(Duration::from_secs(5)).unwrap_err();
        assert!(again.contains("Permission denied"), "{again}");
        assert!(again.contains("restart muxito to reconnect"), "{again}");
        t.close();
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn stderr_is_sanitized_and_bounded() {
        let dir = temp_dir("stderr-sanitize");
        // Escape sequences, control characters, a very long line and a
        // newline-free flood: none of it may reach the error message raw.
        let program = stand_in(
            &dir,
            "ssh-noisy",
            "printf '\\033[31mred\\033[0m\\033]0;title\\007\\rHost key verification failed.\\n' >&2\n\
             i=0\n\
             while [ $i -lt 2000 ]; do printf 'noise%05d' $i >&2; i=$((i + 1)); done\n\
             printf '\\n' >&2\n\
             exit 3\n",
        );
        let args = vec!["user@host".to_string()];
        let t =
            PersistentTransport::connect(program.to_str().unwrap(), &args, "user@host").unwrap();
        let err = t.ping(Duration::from_secs(20)).unwrap_err();
        assert!(err.contains("(exit status 3)"), "{err}");
        assert!(err.contains("Host key verification failed."), "{err}");
        assert!(
            !err.contains('\u{1b}') && !err.contains('\u{7}'),
            "escape sequences leaked into the error: {err:?}"
        );
        assert!(err.len() < 600, "error message is not bounded: {err:?}");
        t.close();
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_stderr_flood_does_not_deadlock_the_session() {
        let dir = temp_dir("stderr-flood");
        // More than a pipe buffer of stderr before answering the protocol: if
        // stderr were not drained this write would block forever.
        let program = stand_in(
            &dir,
            "ssh-flood",
            "i=0\n\
             while [ $i -lt 4000 ]; do\n\
               printf 'stderr noise line %05d ........................................\\n' $i >&2\n\
               i=$((i + 1))\n\
             done\n\
             while IFS= read -r line; do\n\
               case \"$line\" in\n\
                 ping) printf 'PONG\\n' ;;\n\
                 quit) exit 0 ;;\n\
               esac\n\
             done\n",
        );
        let t = PersistentTransport::from_command(program.to_str().unwrap(), &[], "flood").unwrap();
        t.ping(Duration::from_secs(20))
            .expect("the session must stay usable while stderr is flooded");
        t.close();
        let _ = std::fs::remove_dir_all(&dir);
    }
}
