//! The askpass helper mode of the muxito binary.
//!
//! OpenSSH starts `$SSH_ASKPASS <prompt>` when the persistent SSH transport
//! needs a password, a key passphrase or a host-key confirmation; muxito sets
//! `MUXITO_SSH_ASKPASS=1` for that invocation so `main()` routes straight to
//! the prompt instead of the CLI parser. These tests exercise that routing
//! without a terminal (the failure path); the interactive prompt is covered by
//! the live SSH test (`tests/ssh_live.rs`) and by hand in a real terminal.

#![cfg(unix)]

use std::process::{Command, Stdio};

const BIN: &str = env!("CARGO_BIN_EXE_muxito");

fn have(program: &str, arg: &str) -> bool {
    Command::new(program)
        .arg(arg)
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .map(|s| s.success())
        .unwrap_or(false)
}

/// Run the binary as the askpass helper with no controlling terminal.
fn run_detached(prompt: &str) -> std::process::Output {
    Command::new("setsid")
        .arg("--wait")
        .arg(BIN)
        .arg(prompt)
        .env("MUXITO_SSH_ASKPASS", "1")
        .env_remove("SSH_ASKPASS")
        .stdin(Stdio::null())
        .output()
        .expect("run the askpass helper without a terminal")
}

#[test]
fn askpass_without_a_terminal_fails_with_a_clear_message() {
    if !have("setsid", "--version") {
        eprintln!("skipping: setsid is not available to detach from the terminal");
        return;
    }
    let out = run_detached("user@host's password: ");
    assert_eq!(
        out.status.code(),
        Some(1),
        "an unanswered prompt must fail: {out:?}"
    );
    let err = String::from_utf8_lossy(&out.stderr);
    assert!(
        err.contains("cannot prompt for SSH credentials"),
        "missing explanation: {err}"
    );
    assert!(
        out.stdout.is_empty(),
        "no answer may be written to stdout: {out:?}"
    );
}

#[test]
fn askpass_mode_does_not_need_cli_arguments() {
    if !have("setsid", "--version") {
        eprintln!("skipping: setsid is not available to detach from the terminal");
        return;
    }
    // Even with the prompt looking like a muxito option, askpass mode must not
    // try to parse a command line (it would otherwise fail with a clap error).
    let out = run_detached("--help");
    let err = String::from_utf8_lossy(&out.stderr);
    assert!(
        !err.contains("Usage:") && !err.contains("unexpected argument"),
        "the CLI parser ran in askpass mode: {err}"
    );
}
