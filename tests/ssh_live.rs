//! Live SSH tests: the real OpenSSH client against a real SSH server.
//!
//! These tests are skipped unless the environment describes a throw-away SSH
//! server; `tests/ssh_live_test.sh` starts one (`tests/support/ssh_test_server.py`,
//! a paramiko server running as an ordinary user on a random port with
//! temporary keys and an isolated tmux server) and exports:
//!
//! | Variable | Meaning |
//! | --- | --- |
//! | `MUXITO_TEST_SSH_TARGET` | `user@host` of the test server |
//! | `MUXITO_TEST_SSH_PORT` | its TCP port |
//! | `MUXITO_TEST_SSH_ASKPASS` | helper that answers the password and host-key prompts |
//! | `MUXITO_TEST_SSH_BAD_ASKPASS` | helper that answers with wrong credentials |
//! | `MUXITO_TEST_SSH_KEY` | authorised private key without a passphrase |
//! | `MUXITO_TEST_SSH_ENCRYPTED_KEY` | authorised private key with a passphrase |
//! | `MUXITO_TEST_SSH_PANE` | pane id (`%N`) in the isolated tmux server |
//! | `MUXITO_TEST_SSH_LOG` | the server's log (auth and exec lines) |
//!
//! Everything else (CI, `cargo test`) skips them: they need a server. The
//! server is local and throw-away; no real host or credential is involved.

#![cfg(unix)]

use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::Duration;

use muxito::collector::ssh::ssh_program;
use muxito::collector::ssh_persistent::PersistentTransport;

/// Serialises the tests: they change `SSH_ASKPASS` for the child `ssh`.
static ENV_LOCK: Mutex<()> = Mutex::new(());

struct Live {
    target: String,
    port: String,
    askpass: PathBuf,
    bad_askpass: PathBuf,
    key: PathBuf,
    encrypted_key: Option<PathBuf>,
    pane: Option<String>,
    log: PathBuf,
}

impl Live {
    fn from_env() -> Option<Self> {
        let var = |name: &str| std::env::var(name).ok().filter(|v| !v.is_empty());
        Some(Self {
            target: var("MUXITO_TEST_SSH_TARGET")?,
            port: var("MUXITO_TEST_SSH_PORT")?,
            askpass: PathBuf::from(var("MUXITO_TEST_SSH_ASKPASS")?),
            bad_askpass: PathBuf::from(var("MUXITO_TEST_SSH_BAD_ASKPASS")?),
            key: PathBuf::from(var("MUXITO_TEST_SSH_KEY")?),
            encrypted_key: var("MUXITO_TEST_SSH_ENCRYPTED_KEY").map(PathBuf::from),
            pane: var("MUXITO_TEST_SSH_PANE"),
            log: PathBuf::from(var("MUXITO_TEST_SSH_LOG")?),
        })
    }

    /// Arguments for the persistent session: custom port, private known_hosts,
    /// the requested host-key policy, no PTY.
    fn args(&self, known_hosts: &Path, strict: &str) -> Vec<String> {
        vec![
            "-T".to_string(),
            "-p".to_string(),
            self.port.clone(),
            "-o".to_string(),
            format!("UserKnownHostsFile={}", known_hosts.display()),
            "-o".to_string(),
            format!("StrictHostKeyChecking={strict}"),
            "-o".to_string(),
            "ConnectTimeout=10".to_string(),
            "-o".to_string(),
            "NumberOfPasswordPrompts=1".to_string(),
            self.target.clone(),
        ]
    }

    fn log_text(&self) -> String {
        std::fs::read_to_string(&self.log).unwrap_or_default()
    }

    fn log_lines_with(&self, needle: &str) -> usize {
        self.log_text()
            .lines()
            .filter(|l| l.contains(needle))
            .count()
    }
}

/// Points `SSH_ASKPASS` at a helper script for the duration of a test.
struct AskpassEnv {
    saved: Option<OsString>,
}

impl AskpassEnv {
    fn set(script: &Path) -> Self {
        let saved = std::env::var_os("SSH_ASKPASS");
        std::env::set_var("SSH_ASKPASS", script);
        Self { saved }
    }
}

impl Drop for AskpassEnv {
    fn drop(&mut self) {
        match &self.saved {
            Some(v) => std::env::set_var("SSH_ASKPASS", v),
            None => std::env::remove_var("SSH_ASKPASS"),
        }
    }
}

fn temp_dir(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "muxito-ssh-live-{tag}-{}-{}",
        std::process::id(),
        muxito::model::now_ms()
    ));
    std::fs::create_dir_all(&dir).expect("temp dir");
    dir
}

fn connect(live: &Live, args: &[String]) -> PersistentTransport {
    PersistentTransport::connect(&ssh_program(), args, &live.target).expect("spawn ssh")
}

fn lock() -> std::sync::MutexGuard<'static, ()> {
    ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner())
}

fn key_args(live: &Live, known_hosts: &Path, key: &Path) -> Vec<String> {
    let mut args = vec![
        "-i".to_string(),
        key.display().to_string(),
        "-o".to_string(),
        "IdentitiesOnly=yes".to_string(),
        "-o".to_string(),
        "PreferredAuthentications=publickey".to_string(),
    ];
    args.extend(live.args(known_hosts, "accept-new"));
    args
}

#[test]
fn password_authentication_runs_the_protocol_and_a_capture() {
    let _guard = lock();
    let Some(live) = Live::from_env() else {
        eprintln!("skipping: MUXITO_TEST_SSH_TARGET is not set (see tests/ssh_live_test.sh)");
        return;
    };
    let dir = temp_dir("password");
    let known = dir.join("known_hosts");
    let _ap = AskpassEnv::set(&live.askpass);
    let before = live.log_lines_with("exec exited rc=0");

    // `ask` exercises the host-key confirmation through the askpass helper
    // (the helper answers "yes" to the fingerprint question).
    let t = connect(&live, &live.args(&known, "ask"));
    t.ping(Duration::from_secs(30))
        .expect("ping after password authentication");
    let payload = t
        .run_script(
            &["+topo"],
            "printf '#host livehost\\n#end\\n'",
            Duration::from_secs(30),
            64 * 1024,
        )
        .expect("collection cycle");
    assert!(payload.contains("#host livehost"), "{payload}");
    assert!(payload.trim_end().ends_with("#end"), "{payload}");

    if let Some(pane) = &live.pane {
        let capture = t
            .capture(pane, 10, Duration::from_secs(30))
            .expect("pane capture over the persistent session");
        assert!(
            capture.contains("live-pane-marker"),
            "capture did not contain the pane output: {capture:?}"
        );
    }

    t.close();
    let known_text = std::fs::read_to_string(&known).unwrap_or_default();
    assert!(
        known_text.contains("ssh-rsa"),
        "the host key accepted via askpass was not recorded: {known_text}"
    );
    assert!(live
        .log_text()
        .contains("auth-password user=muxito ok=True"));
    assert!(
        live.log_lines_with("exec exited rc=0") > before,
        "the remote loop did not exit cleanly after close()"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn key_authentication_and_a_key_passphrase() {
    let _guard = lock();
    let Some(live) = Live::from_env() else {
        eprintln!("skipping: MUXITO_TEST_SSH_TARGET is not set (see tests/ssh_live_test.sh)");
        return;
    };
    let dir = temp_dir("keys");
    let known = dir.join("known_hosts");

    // 1. Unencrypted key with the *bad* askpass helper: authentication must
    // succeed without any prompt at all.
    {
        let _ap = AskpassEnv::set(&live.bad_askpass);
        let t = connect(&live, &key_args(&live, &known, &live.key));
        t.ping(Duration::from_secs(30))
            .expect("ping with key authentication");
        let payload = t
            .run_script(
                &[],
                "printf '#key-auth\\n#end\\n'",
                Duration::from_secs(30),
                64 * 1024,
            )
            .expect("collection cycle with key authentication");
        assert!(payload.contains("#key-auth"), "{payload}");
        t.close();
    }

    // 2. Encrypted key: the passphrase prompt goes through the askpass helper
    // (the good helper answers it).
    if let Some(encrypted) = &live.encrypted_key {
        let _ap = AskpassEnv::set(&live.askpass);
        let t = connect(&live, &key_args(&live, &known, encrypted));
        t.ping(Duration::from_secs(30))
            .expect("ping with an encrypted key (passphrase via askpass)");
        t.close();
    }

    assert!(
        live.log_text().contains("auth-publickey user=muxito"),
        "the server saw no public-key authentication"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_rejected_password_is_reported_with_the_openssh_diagnostic() {
    let _guard = lock();
    let Some(live) = Live::from_env() else {
        eprintln!("skipping: MUXITO_TEST_SSH_TARGET is not set (see tests/ssh_live_test.sh)");
        return;
    };
    let dir = temp_dir("badpw");
    let known = dir.join("known_hosts");
    let _ap = AskpassEnv::set(&live.bad_askpass);
    let mut args = live.args(&known, "accept-new");
    // Only password authentication, answered wrongly by the askpass helper.
    args.splice(
        0..0,
        [
            "-o".to_string(),
            "PreferredAuthentications=password".to_string(),
            "-o".to_string(),
            "PubkeyAuthentication=no".to_string(),
        ],
    );
    let t = connect(&live, &args);
    let err = t
        .ping(Duration::from_secs(30))
        .expect_err("a wrong password must fail");
    assert!(
        err.contains("Permission denied"),
        "OpenSSH's diagnostic is missing: {err}"
    );
    assert!(
        err.contains("(exit status 255)") || err.contains("closed"),
        "the exit status is missing: {err}"
    );
    // Later requests repeat the original failure instead of a generic message.
    let again = t.ping(Duration::from_secs(5)).unwrap_err();
    assert!(again.contains("Permission denied"), "{again}");
    assert!(
        !again.contains("establish it with ensure_master"),
        "{again}"
    );
    t.close();
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn host_key_verification_still_prompts_and_refuses_a_changed_key() {
    let _guard = lock();
    let Some(live) = Live::from_env() else {
        eprintln!("skipping: MUXITO_TEST_SSH_TARGET is not set (see tests/ssh_live_test.sh)");
        return;
    };
    let dir = temp_dir("hostkey");
    let known = dir.join("known_hosts");
    let _ap = AskpassEnv::set(&live.askpass);

    // 1. Unknown host, StrictHostKeyChecking=ask: the fingerprint question is
    // answered through askpass and the key is recorded.
    let t = connect(&live, &live.args(&known, "ask"));
    t.ping(Duration::from_secs(30))
        .expect("host key confirmed via askpass");
    t.close();
    let recorded = std::fs::read_to_string(&known).unwrap_or_default();
    assert!(
        recorded.contains("ssh-rsa"),
        "known_hosts was not written: {recorded}"
    );

    // 2. The recorded key is accepted strictly, with no prompt (the bad
    // askpass helper would answer "no" to anything it was asked).
    {
        let _bad = AskpassEnv::set(&live.bad_askpass);
        let mut args = live.args(&known, "yes");
        args.splice(
            0..0,
            [
                "-i".to_string(),
                live.key.display().to_string(),
                "-o".to_string(),
                "IdentitiesOnly=yes".to_string(),
                "-o".to_string(),
                "PreferredAuthentications=publickey".to_string(),
            ],
        );
        let t = connect(&live, &args);
        t.ping(Duration::from_secs(30))
            .expect("known host key accepted without prompting");
        t.close();
    }

    // 3. A changed host key is refused even though the askpass helper is
    // available: verification is not disabled anywhere.
    let changed = dir.join("known_hosts.changed");
    let tampered: String = recorded
        .lines()
        .map(|line| {
            let fields: Vec<&str> = line.split(' ').collect();
            if fields.len() < 3 {
                return line.to_string();
            }
            let key = fields[2];
            let keep = key.len().saturating_sub(40);
            let mut out = format!(
                "{} {} {}{}",
                fields[0],
                fields[1],
                &key[..keep],
                "A".repeat(40)
            );
            if fields.len() > 3 {
                out.push(' ');
                out.push_str(&fields[3..].join(" "));
            }
            out
        })
        .collect::<Vec<_>>()
        .join("\n");
    std::fs::write(&changed, format!("{tampered}\n")).unwrap();
    let t = connect(&live, &live.args(&changed, "yes"));
    let err = t
        .ping(Duration::from_secs(30))
        .expect_err("a changed host key must be refused");
    assert!(
        err.contains("Host key verification failed") || err.contains("REMOTE HOST IDENTIFICATION"),
        "expected a host-key failure, got: {err}"
    );
    t.close();
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn one_connection_serves_many_cycles_and_is_closed_cleanly() {
    let _guard = lock();
    let Some(live) = Live::from_env() else {
        eprintln!("skipping: MUXITO_TEST_SSH_TARGET is not set (see tests/ssh_live_test.sh)");
        return;
    };
    let dir = temp_dir("cycles");
    let known = dir.join("known_hosts");
    let _ap = AskpassEnv::set(&live.askpass);
    let execs_before = live.log_lines_with("exec ");

    let t = connect(&live, &live.args(&known, "accept-new"));
    t.ping(Duration::from_secs(30)).expect("handshake");
    for cycle in 0..3 {
        let script = format!("printf '#cycle {cycle}\\n#end\\n'");
        let payload = t
            .run_script(
                &["+topo", "+gpu"],
                &script,
                Duration::from_secs(30),
                64 * 1024,
            )
            .expect("collection cycle");
        assert!(payload.contains(&format!("#cycle {cycle}")), "{payload}");
        assert!(payload.trim_end().ends_with("#end"), "{payload}");
    }
    // All requests went through the one authenticated connection: the server
    // executed the remote loop exactly once for this test.
    assert_eq!(
        live.log_lines_with("exec "),
        execs_before + 1,
        "the session was not reused for every request"
    );

    t.close();
    assert!(
        t.ping(Duration::from_secs(3)).is_err(),
        "the session must be closed after close()"
    );
    let _ = std::fs::remove_dir_all(&dir);
}
