//! muxito — One terminal. All your sessions.
//!
//! Read-only monitoring dashboard for local and remote tmux sessions on Linux.
//! See README.md for usage; accounting semantics and limitations are in
//! docs/user-manual.md and docs/architecture.md.

use std::process::ExitCode;
use std::thread;
use std::time::Duration;

use clap::Parser;

use muxito::cli::{Cli, Command, HostTarget, Settings, BIN};
use muxito::collector::local::{CollectorConfig, LocalCollector};
use muxito::collector::ssh::{cleanup_control_dir, SshCollector, SshCollectorConfig, SshTarget};
use muxito::collector::tmux::TmuxClient;
use muxito::collector::Collector;
use muxito::model::{display_id, merge_snapshots, PaneStats};
use muxito::{app, report};

/// Delay between the two samples of a one-shot command, so CPU percentages
/// are real counter differences instead of lifetime averages.
const ONE_SHOT_SAMPLE_GAP_MS: u64 = 350;

fn main() -> ExitCode {
    // OpenSSH starts this executable as its askpass helper (SSH_ASKPASS) when
    // the persistent SSH transport needs a password, a key passphrase or a
    // host-key confirmation. That invocation carries no muxito arguments.
    if muxito::askpass::active() {
        return ExitCode::from(muxito::askpass::run() as u8);
    }
    let cli = Cli::parse();
    match run(cli) {
        Ok(()) => ExitCode::SUCCESS,
        Err(msg) => {
            eprintln!("{BIN}: error: {msg}");
            ExitCode::from(1)
        }
    }
}

fn run(cli: Cli) -> Result<(), String> {
    let settings = cli.settings()?;
    match &cli.command {
        None => app::run(settings),
        Some(cmd) => run_once(&cli, &settings, cmd),
    }
}

/// Build one collector per configured host. For SSH hosts the multiplexed
/// master connection is established first (interactive authentication happens
/// on the terminal here).
fn build_collectors(cli: &Cli, settings: &Settings) -> (Vec<Box<dyn Collector>>, Vec<SshTarget>) {
    let mut collectors: Vec<Box<dyn Collector>> = Vec::new();
    let mut ssh_targets: Vec<SshTarget> = Vec::new();
    for target in &settings.targets {
        match target {
            HostTarget::Local => {
                let cfg: CollectorConfig = cli.collector_config(settings);
                collectors.push(Box::new(LocalCollector::new(cfg)));
            }
            HostTarget::Ssh {
                destination,
                port,
                tag,
                display,
            } => {
                let t = SshTarget::new(destination.clone(), *port, tag.clone(), display.clone());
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
                collectors.push(Box::new(SshCollector::new(cfg)));
                ssh_targets.push(t);
            }
        }
    }
    (collectors, ssh_targets)
}

fn run_once(cli: &Cli, settings: &Settings, cmd: &Command) -> Result<(), String> {
    let (mut collectors, ssh_targets) = build_collectors(cli, settings);
    let tmux = TmuxClient::new(settings.socket.clone());
    let result = run_once_inner(settings, cmd, &mut collectors, &ssh_targets, &tmux);
    // Close only the SSH master connections (and control sockets) we own.
    for t in &ssh_targets {
        t.close_master();
    }
    cleanup_control_dir();
    result
}

fn run_once_inner(
    settings: &Settings,
    cmd: &Command,
    collectors: &mut [Box<dyn Collector>],
    ssh_targets: &[SshTarget],
    tmux: &TmuxClient,
) -> Result<(), String> {
    if let Command::Search { pattern } = cmd {
        // One topology discovery is enough to know every pane to search.
        let mut snaps = Vec::with_capacity(collectors.len());
        for c in collectors.iter_mut() {
            snaps.push(c.sample());
        }
        let snap = merge_snapshots(&snaps).unwrap_or_default();
        for w in &snap.warnings {
            eprintln!("{BIN}: warning: {w}");
        }
        let lines = settings.preview_lines.max(1);
        let capture = |pane: &PaneStats| -> Result<String, String> {
            if pane.host_key == "local" {
                tmux.capture_pane(display_id(&pane.id), settings.preview_lines)
                    .map_err(|e| e.to_string())
            } else {
                match ssh_targets.iter().find(|t| t.tag == pane.host_key) {
                    Some(t) => t.capture_pane(&pane.id, settings.preview_lines),
                    None => Err(format!("unknown host '{}'", pane.host_key)),
                }
            }
        };
        return report::print_search(&snap, pattern, lines, settings.json, capture);
    }

    // Two samples over one shared gap: the first establishes counter baselines.
    for c in collectors.iter_mut() {
        let _ = c.sample();
    }
    thread::sleep(Duration::from_millis(ONE_SHOT_SAMPLE_GAP_MS));
    let mut snaps = Vec::with_capacity(collectors.len());
    for c in collectors.iter_mut() {
        snaps.push(c.sample());
    }
    let snap = merge_snapshots(&snaps).unwrap_or_default();
    for w in &snap.warnings {
        eprintln!("{BIN}: warning: {w}");
    }

    match cmd {
        Command::All => report::print_all(&snap, settings.json),
        Command::List => report::print_list(&snap, settings.json),
        Command::Session { target } => report::print_session(&snap, target, settings.json)?,
        Command::Pane { target } => report::print_pane(&snap, target, settings.json)?,
        Command::Tree => report::print_tree(&snap, settings.json),
        Command::Search { .. } => unreachable!("handled above"),
    }
    Ok(())
}
