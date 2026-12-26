//! Command line interface and validated runtime settings.

use std::path::PathBuf;

use clap::{Parser, Subcommand};

use crate::collector::CollectorConfig;
use crate::engine::activity::{Thresholds, MIB};

/// Binary name used in error and help messages.
pub const BIN: &str = "muxito";

#[derive(Parser, Debug, Clone)]
#[command(
    name = "muxito",
    version,
    about = "One terminal. All your sessions.",
    long_about = "muxito - read-only monitoring dashboard for local and remote tmux sessions on \
Linux.\n\n\
Run without a subcommand to launch the interactive dashboard. muxito never attaches to \
sessions, never sends keys to panes and never modifies tmux state. CPU and memory figures are \
derived from /proc and tmux metadata; memory is summed RSS (an estimate). Remote hosts are \
reached over SSH with your existing OpenSSH client; nothing is installed on them."
)]
pub struct Cli {
    #[command(subcommand)]
    pub command: Option<Command>,

    /// Use this tmux server socket instead of the default server
    #[arg(short = 'S', long, global = true, value_name = "PATH")]
    pub socket: Option<PathBuf>,

    /// Monitor a remote host over SSH: [user@]host[:port] (repeatable)
    #[arg(long = "host", global = true, value_name = "USER@HOSTNAME")]
    pub host: Vec<String>,

    /// Comma-separated hosts to monitor: [user@]host[:port],... ; `localhost` means this machine
    #[arg(long = "hosts", global = true, value_name = "HOSTS")]
    pub hosts: Vec<String>,

    /// SSH port for remote hosts that do not specify :port (default: OpenSSH config / 22)
    #[arg(long, global = true, value_name = "PORT")]
    pub port: Option<u16>,

    /// CPU/RAM sampling interval in milliseconds
    #[arg(long, global = true, value_name = "MS", default_value_t = 1000)]
    pub interval: u64,

    /// tmux topology refresh interval in milliseconds [default: 5 x interval]
    #[arg(long, global = true, value_name = "MS")]
    pub topology_interval: Option<u64>,

    /// GPU sampling interval in milliseconds [default: 2 x interval]
    #[arg(long, global = true, value_name = "MS")]
    pub gpu_interval: Option<u64>,

    /// Preview refresh interval for the selected pane in milliseconds
    #[arg(long, global = true, value_name = "MS", default_value_t = 500)]
    pub preview_interval: u64,

    /// Scrollback lines captured per pane preview (0 = visible screen only)
    #[arg(long, global = true, value_name = "LINES", default_value_t = 200)]
    pub preview_lines: usize,

    /// Disable NVIDIA GPU monitoring
    #[arg(long, global = true)]
    pub no_gpu: bool,

    /// Machine-readable JSON output for non-interactive subcommands
    #[arg(long, global = true)]
    pub json: bool,

    /// CPU percent of one core that marks a workload as active
    #[arg(long, global = true, value_name = "PCT", default_value_t = 5.0)]
    pub active_cpu: f32,

    /// CPU percent of one core below which a workload counts as idle-ish
    #[arg(long, global = true, value_name = "PCT", default_value_t = 2.0)]
    pub idle_cpu: f32,

    /// Session CPU percent (summed over cores) for the resource-pressure indicator
    #[arg(long, global = true, value_name = "PCT", default_value_t = 200.0)]
    pub pressure_cpu: f32,

    /// Summed RSS in MiB that triggers the resource-pressure indicator
    #[arg(long, global = true, value_name = "MIB", default_value_t = 4096)]
    pub pressure_rss_mb: u64,

    /// RSS in MiB that makes a low-CPU workload a "silent resource holder"
    #[arg(long, global = true, value_name = "MIB", default_value_t = 1024)]
    pub silent_rss_mb: u64,
}

#[derive(Subcommand, Debug, Clone, PartialEq, Eq)]
pub enum Command {
    /// Print a one-shot summary of the host and all sessions
    All,
    /// List sessions
    List,
    /// Show one session with its windows and panes
    Session {
        /// Session name, $id or numeric id
        target: String,
    },
    /// Show one pane with its process hierarchy
    Pane {
        /// Pane id (%2) or numeric id
        target: String,
    },
    /// Show the full session -> window -> pane -> process hierarchy
    Tree,
    /// Search the captured output of every pane for a literal substring
    Search {
        /// Literal, case-insensitive substring
        pattern: String,
    },
}

/// Maximum number of hosts (local + remote) monitored at once.
pub const MAX_HOSTS: usize = 16;

/// One host to monitor.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HostTarget {
    /// The local machine (tmux on the local socket).
    Local,
    /// A remote host reached through the user's OpenSSH client.
    Ssh {
        /// `user@host` (or `host`) passed to ssh; never contains the port.
        destination: String,
        port: Option<u16>,
        /// Unique tag used to prefix remote ids and key per-host state.
        tag: String,
        /// Human readable `user@host[:port]`.
        display: String,
    },
}

/// Parsed host specification `[user@]host[:port]`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HostSpec {
    pub user: Option<String>,
    pub host: String,
    pub port: Option<u16>,
}

fn parse_port_value(p: &str, full: &str) -> Result<u16, String> {
    let v: u32 = p
        .parse()
        .map_err(|_| format!("invalid port in host specification '{full}'"))?;
    if v == 0 || v > 65535 {
        return Err(format!(
            "port in host specification '{full}' must be between 1 and 65535"
        ));
    }
    Ok(v as u16)
}

/// Parse `[user@]host[:port]` (bracketed IPv6: `[::1]:2222`).
pub fn parse_host_spec(spec: &str) -> Result<HostSpec, String> {
    let spec = spec.trim();
    if spec.is_empty() {
        return Err("empty host specification".to_string());
    }
    if spec.chars().any(|c| c.is_whitespace()) {
        return Err(format!(
            "host specification '{spec}' must not contain whitespace"
        ));
    }
    if spec.contains(crate::model::ID_SEP) {
        return Err(format!(
            "host specification '{spec}' must not contain '{}'",
            crate::model::ID_SEP
        ));
    }
    let (user, hostport) = match spec.rsplit_once('@') {
        Some((u, hp)) => {
            if u.is_empty() {
                return Err(format!(
                    "host specification '{spec}' has an empty user name"
                ));
            }
            (Some(u.to_string()), hp)
        }
        None => (None, spec),
    };
    let (host, port) = if let Some(rest) = hostport.strip_prefix('[') {
        let Some((host, tail)) = rest.split_once(']') else {
            return Err(format!(
                "invalid IPv6 host specification '{spec}' (expected [addr]:port)"
            ));
        };
        if tail.is_empty() {
            (host.to_string(), None)
        } else {
            let Some(p) = tail.strip_prefix(':') else {
                return Err(format!("invalid host specification '{spec}'"));
            };
            (host.to_string(), Some(parse_port_value(p, spec)?))
        }
    } else if let Some((h, p)) = hostport.rsplit_once(':') {
        if h.contains(':') {
            return Err(format!(
                "invalid host specification '{spec}' (use [ipv6]:port for IPv6 addresses)"
            ));
        }
        (h.to_string(), Some(parse_port_value(p, spec)?))
    } else {
        (hostport.to_string(), None)
    };
    if host.is_empty() {
        return Err(format!(
            "host specification '{spec}' has an empty host name"
        ));
    }
    Ok(HostSpec { user, host, port })
}

/// Make a safe, bounded id tag / key from a host display string.
fn host_tag(display: &str) -> String {
    let mut out = String::new();
    for c in display.chars() {
        if c.is_ascii_alphanumeric() || matches!(c, '@' | '.' | '_' | '-' | ':' | '+') {
            out.push(c);
        } else {
            out.push('_');
        }
    }
    if out.chars().count() > 48 {
        let mut h: u64 = 0xcbf2_9ce4_8422_2325;
        for b in display.as_bytes() {
            h ^= *b as u64;
            h = h.wrapping_mul(0x0000_0100_0000_01b3);
        }
        out = format!(
            "{}-{:08x}",
            out.chars().take(39).collect::<String>(),
            (h & 0xffff_ffff) as u32
        );
    }
    out
}

/// Validated runtime settings (derived from [`Cli`]).
#[derive(Debug, Clone)]
pub struct Settings {
    pub socket: Option<PathBuf>,
    /// Hosts to monitor, in CLI order (at least one; local when unspecified).
    pub targets: Vec<HostTarget>,
    pub interval_ms: u64,
    pub topology_interval_ms: u64,
    pub gpu_interval_ms: u64,
    pub preview_interval_ms: u64,
    pub preview_lines: usize,
    pub enable_gpu: bool,
    pub json: bool,
    pub thresholds: Thresholds,
}

impl Cli {
    /// Validate flags and derive settings. Errors are user-facing messages.
    pub fn settings(&self) -> Result<Settings, String> {
        if !(100..=600_000).contains(&self.interval) {
            return Err(format!(
                "--interval must be between 100 and 600000 ms (got {})",
                self.interval
            ));
        }
        if self.preview_interval < 100 {
            return Err(format!(
                "--preview-interval must be at least 100 ms (got {})",
                self.preview_interval
            ));
        }
        if self.preview_lines > 5000 {
            return Err(format!(
                "--preview-lines must be at most 5000 (got {})",
                self.preview_lines
            ));
        }
        let topology_interval_ms = self.topology_interval.unwrap_or(self.interval * 5);
        if topology_interval_ms < self.interval {
            return Err("--topology-interval must not be smaller than --interval".to_string());
        }
        if topology_interval_ms > 3_600_000 {
            return Err("--topology-interval must be at most 3600000 ms".to_string());
        }
        let gpu_interval_ms = self.gpu_interval.unwrap_or(self.interval * 2);
        if gpu_interval_ms < self.interval {
            return Err("--gpu-interval must not be smaller than --interval".to_string());
        }
        if self.active_cpu < 0.0 || self.idle_cpu < 0.0 || self.pressure_cpu < 0.0 {
            return Err("CPU thresholds must not be negative".to_string());
        }
        if self.idle_cpu > self.active_cpu {
            return Err("--idle-cpu must not be greater than --active-cpu".to_string());
        }
        if self.pressure_cpu < self.active_cpu {
            return Err("--pressure-cpu must not be smaller than --active-cpu".to_string());
        }
        if self.pressure_rss_mb == 0 || self.silent_rss_mb == 0 {
            return Err("--pressure-rss-mb and --silent-rss-mb must be at least 1".to_string());
        }
        if self.silent_rss_mb > self.pressure_rss_mb {
            return Err("--silent-rss-mb must not be greater than --pressure-rss-mb".to_string());
        }
        if self.command.is_none() && self.json {
            return Err(
                "--json requires a subcommand (for example: muxito list --json)".to_string(),
            );
        }
        if let Some(p) = self.port {
            if p == 0 {
                return Err("--port must be between 1 and 65535".to_string());
            }
        }
        // Collect host specifications from --host (one per flag) and --hosts
        // (comma separated), preserving order and removing duplicates.
        let mut raw_specs: Vec<String> = Vec::new();
        for h in &self.host {
            raw_specs.push(h.clone());
        }
        for list in &self.hosts {
            for part in list.split(',') {
                let p = part.trim();
                if p.is_empty() {
                    return Err(format!("--hosts contains an empty host entry in '{list}'"));
                }
                raw_specs.push(p.to_string());
            }
        }
        let mut targets: Vec<HostTarget> = Vec::new();
        let mut seen_tags: Vec<String> = Vec::new();
        let mut remote_count = 0usize;
        if raw_specs.is_empty() {
            targets.push(HostTarget::Local);
        } else {
            for raw in &raw_specs {
                let spec = parse_host_spec(raw)?;
                let is_local = spec.port.is_none()
                    && spec.user.is_none()
                    && spec.host.eq_ignore_ascii_case("localhost");
                if is_local {
                    if !seen_tags.iter().any(|t| t == "local") {
                        seen_tags.push("local".to_string());
                        targets.push(HostTarget::Local);
                    }
                    continue;
                }
                let port = spec.port.or(self.port);
                let destination = match &spec.user {
                    Some(u) => format!("{u}@{}", spec.host),
                    None => spec.host.clone(),
                };
                let display = match port {
                    Some(p) => format!("{destination}:{p}"),
                    None => destination.clone(),
                };
                // Skip exact duplicates (same destination and port).
                if targets
                    .iter()
                    .any(|t| matches!(t, HostTarget::Ssh { display: d, .. } if d == &display))
                {
                    continue;
                }
                let base = host_tag(&display);
                let mut tag = base.clone();
                let mut n = 2usize;
                while seen_tags.iter().any(|t| t == &tag) {
                    tag = format!("{base}#{n}");
                    n += 1;
                }
                seen_tags.push(tag.clone());
                targets.push(HostTarget::Ssh {
                    destination,
                    port,
                    tag,
                    display,
                });
                remote_count += 1;
            }
            if targets.is_empty() {
                return Err("no hosts to monitor; check --host/--hosts".to_string());
            }
        }
        if targets.len() > MAX_HOSTS {
            return Err(format!(
                "too many hosts ({}); at most {MAX_HOSTS} are supported",
                targets.len()
            ));
        }
        if self.port.is_some() && remote_count == 0 {
            return Err("--port requires at least one remote host (--host / --hosts)".to_string());
        }
        if targets.contains(&HostTarget::Local) && !crate::collector::platform::LOCAL_SUPPORTED {
            return Err(format!(
                "local monitoring is not supported on this platform; monitor a Linux host over SSH instead, for example: {BIN} --host user@server.example.com"
            ));
        }
        if self.socket.is_some() && remote_count > 0 && !targets.contains(&HostTarget::Local) {
            return Err(
                "--socket only applies to the local host; add 'localhost' to --hosts to monitor it together with remote hosts"
                    .to_string(),
            );
        }
        let thresholds = Thresholds {
            active_cpu: self.active_cpu,
            idle_cpu: self.idle_cpu,
            pressure_cpu: self.pressure_cpu,
            pressure_rss_bytes: self.pressure_rss_mb.saturating_mul(MIB),
            silent_rss_bytes: self.silent_rss_mb.saturating_mul(MIB),
            ..Thresholds::default()
        };
        Ok(Settings {
            socket: self.socket.clone(),
            targets,
            interval_ms: self.interval,
            topology_interval_ms,
            gpu_interval_ms,
            preview_interval_ms: self.preview_interval,
            preview_lines: self.preview_lines,
            enable_gpu: !self.no_gpu,
            json: self.json,
            thresholds,
        })
    }

    /// Build the collector configuration from validated settings.
    pub fn collector_config(&self, s: &Settings) -> CollectorConfig {
        CollectorConfig {
            socket: s.socket.clone(),
            interval_ms: s.interval_ms,
            topology_interval_ms: s.topology_interval_ms,
            gpu_interval_ms: s.gpu_interval_ms,
            enable_gpu: s.enable_gpu,
            thresholds: s.thresholds.clone(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Whether this build can monitor the local machine (Linux, macOS). On
    /// Windows (0.3.0) only remote hosts over SSH are supported.
    const LOCAL_OK: bool = crate::collector::platform::LOCAL_SUPPORTED;

    fn parse(args: &[&str]) -> Cli {
        Cli::try_parse_from(args).expect("valid args")
    }

    #[test]
    fn defaults_match_documented_intervals() {
        // A remote host is given so the defaults are checked on every
        // platform; a bare `muxito` would select the local collector, which
        // Windows does not support.
        let cli = parse(&["muxito", "--host", "user@host"]);
        assert_eq!(cli.command, None);
        let s = cli.settings().unwrap();
        assert_eq!(s.interval_ms, 1000);
        assert_eq!(s.topology_interval_ms, 5000);
        assert_eq!(s.gpu_interval_ms, 2000);
        assert_eq!(s.preview_interval_ms, 500);
        assert_eq!(s.preview_lines, 200);
        assert!(s.enable_gpu);
        assert!(!s.json);
        assert_eq!(s.thresholds.pressure_cpu, 200.0);
        assert_eq!(s.thresholds.pressure_rss_bytes, 4 * 1024 * 1024 * 1024);
    }

    #[test]
    fn interval_scales_gpu_and_topology_defaults() {
        let s = parse(&[
            "muxito",
            "--interval",
            "2000",
            "--host",
            "user@host",
            "list",
        ])
        .settings()
        .unwrap();
        assert_eq!(s.interval_ms, 2000);
        assert_eq!(s.topology_interval_ms, 10_000);
        assert_eq!(s.gpu_interval_ms, 4000);
    }

    #[test]
    fn parses_subcommands() {
        assert_eq!(parse(&["muxito", "all"]).command, Some(Command::All));
        assert_eq!(parse(&["muxito", "list"]).command, Some(Command::List));
        assert_eq!(parse(&["muxito", "tree"]).command, Some(Command::Tree));
        assert_eq!(
            parse(&["muxito", "session", "$1"]).command,
            Some(Command::Session {
                target: "$1".into()
            })
        );
        assert_eq!(
            parse(&["muxito", "pane", "%2"]).command,
            Some(Command::Pane {
                target: "%2".into()
            })
        );
        assert_eq!(
            parse(&["muxito", "search", "error"]).command,
            Some(Command::Search {
                pattern: "error".into()
            })
        );
    }

    #[test]
    fn parses_global_options_anywhere() {
        let cli = parse(&[
            "muxito",
            "list",
            "--json",
            "--host",
            "user@host",
            "--no-gpu",
        ]);
        let s = cli.settings().unwrap();
        assert!(s.json);
        assert!(!s.enable_gpu);
        assert_eq!(s.targets.len(), 1);
        assert!(matches!(s.targets[0], HostTarget::Ssh { .. }));
        // --socket only applies to the local host, which exists where local
        // monitoring is supported.
        if LOCAL_OK {
            let cli = parse(&["muxito", "list", "--socket", "/tmp/x"]);
            let s = cli.settings().unwrap();
            assert_eq!(s.socket, Some(PathBuf::from("/tmp/x")));
            assert_eq!(s.targets, vec![HostTarget::Local]);
        }
    }

    #[test]
    fn rejects_invalid_values_with_clear_messages() {
        let err = parse(&["muxito", "--interval", "10"])
            .settings()
            .unwrap_err();
        assert!(err.contains("--interval"), "{err}");
        let err = parse(&["muxito", "--preview-lines", "99999"])
            .settings()
            .unwrap_err();
        assert!(err.contains("--preview-lines"), "{err}");
        let err = parse(&["muxito", "--idle-cpu", "9", "--active-cpu", "5"])
            .settings()
            .unwrap_err();
        assert!(err.contains("--idle-cpu"), "{err}");
        let err = parse(&["muxito", "--silent-rss-mb", "9000"])
            .settings()
            .unwrap_err();
        assert!(err.contains("--silent-rss-mb"), "{err}");
        let err = parse(&["muxito", "--json"]).settings().unwrap_err();
        assert!(err.contains("--json"), "{err}");
    }

    #[test]
    fn unknown_flags_and_missing_values_are_rejected_by_clap() {
        assert!(Cli::try_parse_from(["muxito", "--nope"]).is_err());
        assert!(Cli::try_parse_from(["muxito", "session"]).is_err());
        assert!(Cli::try_parse_from(["muxito", "bogus"]).is_err());
        assert!(Cli::try_parse_from(["muxito", "--interval", "abc"]).is_err());
    }

    #[test]
    fn custom_thresholds_are_applied() {
        let s = parse(&[
            "muxito",
            "--active-cpu",
            "9",
            "--idle-cpu",
            "1",
            "--pressure-cpu",
            "300",
            "--pressure-rss-mb",
            "8192",
            "--silent-rss-mb",
            "2048",
            "--host",
            "user@host",
        ])
        .settings()
        .unwrap();
        assert_eq!(s.thresholds.active_cpu, 9.0);
        assert_eq!(s.thresholds.idle_cpu, 1.0);
        assert_eq!(s.thresholds.pressure_cpu, 300.0);
        assert_eq!(s.thresholds.pressure_rss_bytes, 8192 * MIB);
        assert_eq!(s.thresholds.silent_rss_bytes, 2048 * MIB);
    }

    #[cfg(any(target_os = "linux", target_os = "macos"))]
    #[test]
    fn default_target_is_local() {
        assert_eq!(
            parse(&["muxito"]).settings().unwrap().targets,
            vec![HostTarget::Local]
        );
        assert_eq!(
            parse(&["muxito", "list"]).settings().unwrap().targets,
            vec![HostTarget::Local]
        );
    }

    #[test]
    fn single_remote_host_with_custom_port() {
        let s = parse(&[
            "muxito",
            "--host",
            "user@server.example.com",
            "--port",
            "54322",
        ])
        .settings()
        .unwrap();
        assert_eq!(
            s.targets,
            vec![HostTarget::Ssh {
                destination: "user@server.example.com".into(),
                port: Some(54322),
                tag: "user@server.example.com:54322".into(),
                display: "user@server.example.com:54322".into(),
            }]
        );
    }

    #[test]
    fn host_specs_support_user_host_and_individual_ports() {
        assert_eq!(
            parse_host_spec("user@host").unwrap(),
            HostSpec {
                user: Some("user".into()),
                host: "host".into(),
                port: None
            }
        );
        assert_eq!(
            parse_host_spec("workstation:2200").unwrap(),
            HostSpec {
                user: None,
                host: "workstation".into(),
                port: Some(2200)
            }
        );
        assert_eq!(
            parse_host_spec("u@h:2222").unwrap(),
            HostSpec {
                user: Some("u".into()),
                host: "h".into(),
                port: Some(2222)
            }
        );
        assert_eq!(
            parse_host_spec("[::1]:2222").unwrap(),
            HostSpec {
                user: None,
                host: "::1".into(),
                port: Some(2222)
            }
        );
        for bad in [
            "",
            "a b",
            "@host",
            "host:0",
            "host:70000",
            "host:abc",
            "a:b:c",
            "host|1",
            "[::1",
        ] {
            assert!(parse_host_spec(bad).is_err(), "should reject {bad:?}");
        }
    }

    /// Checks that per-host `host:port` wins and `--port` fills in the rest.
    /// Remote-only, so it runs on every platform.
    fn assert_remote_ports(s: &Settings, base: usize) {
        match &s.targets[base] {
            HostTarget::Ssh {
                destination,
                port,
                display,
                ..
            } => {
                assert_eq!(destination, "workstation");
                assert_eq!(*port, Some(2200));
                assert_eq!(display, "workstation:2200");
            }
            other => panic!("unexpected target {other:?}"),
        }
        match &s.targets[base + 1] {
            HostTarget::Ssh {
                destination,
                port,
                display,
                ..
            } => {
                assert_eq!(destination, "hpc");
                assert_eq!(*port, Some(2222));
                assert_eq!(display, "hpc:2222");
            }
            other => panic!("unexpected target {other:?}"),
        }
    }

    #[test]
    fn multiple_hosts_with_individual_ports_and_default_port() {
        let s = parse(&[
            "muxito",
            "--hosts",
            "workstation:2200,hpc",
            "--port",
            "2222",
        ])
        .settings()
        .unwrap();
        assert_eq!(s.targets.len(), 2);
        assert_remote_ports(&s, 0);
    }

    #[cfg(any(target_os = "linux", target_os = "macos"))]
    #[test]
    fn localhost_in_host_list_uses_the_local_collector() {
        let s = parse(&[
            "muxito",
            "--hosts",
            "localhost,workstation:2200,hpc",
            "--port",
            "2222",
        ])
        .settings()
        .unwrap();
        assert_eq!(s.targets.len(), 3);
        assert_eq!(s.targets[0], HostTarget::Local);
        assert_remote_ports(&s, 1);
    }

    #[test]
    fn repeated_host_flags_and_deduplication() {
        let s = parse(&[
            "muxito",
            "--host",
            "a@one",
            "--host",
            "b@two:2022",
            "--hosts",
            "a@one",
        ])
        .settings()
        .unwrap();
        assert_eq!(s.targets.len(), 2);
    }

    #[cfg(any(target_os = "linux", target_os = "macos"))]
    #[test]
    fn duplicate_localhost_entries_collapse_to_one_local_target() {
        let s = parse(&["muxito", "--hosts", "localhost,localhost"])
            .settings()
            .unwrap();
        assert_eq!(s.targets, vec![HostTarget::Local]);
    }

    /// Windows (0.3.0) is remote-only: every invocation that selects the local
    /// host must be refused with an actionable error, while remote targets
    /// keep working.
    #[cfg(not(any(target_os = "linux", target_os = "macos")))]
    #[test]
    fn local_targets_are_refused_with_guidance() {
        for args in [
            vec!["muxito"],
            vec!["muxito", "list"],
            vec!["muxito", "all"],
            vec!["muxito", "--hosts", "localhost,workstation"],
            vec!["muxito", "--hosts", "localhost"],
        ] {
            let err = parse(&args).settings().unwrap_err();
            assert!(
                err.contains("local monitoring is not supported"),
                "{args:?}: {err}"
            );
            assert!(
                err.contains("--host user@server.example.com"),
                "{args:?}: {err}"
            );
        }
        // Remote-only invocations are unaffected on the same platform.
        let s = parse(&["muxito", "--host", "user@server.example.com"])
            .settings()
            .unwrap();
        assert!(matches!(s.targets.as_slice(), [HostTarget::Ssh { .. }]));
        let s = parse(&["muxito", "--hosts", "a,b"]).settings().unwrap();
        assert_eq!(s.targets.len(), 2);
    }

    #[test]
    fn invalid_host_options_are_rejected() {
        let err = parse(&["muxito", "--port", "2222"]).settings().unwrap_err();
        assert!(err.contains("--port"), "{err}");
        let err = parse(&["muxito", "--port", "0", "--host", "h"])
            .settings()
            .unwrap_err();
        assert!(err.contains("--port"), "{err}");
        let err = parse(&["muxito", "--host", ""]).settings().unwrap_err();
        assert!(err.contains("empty host"), "{err}");
        let err = parse(&["muxito", "--hosts", "a,,b"])
            .settings()
            .unwrap_err();
        assert!(err.contains("empty host entry"), "{err}");
        let err = parse(&["muxito", "--socket", "/tmp/x", "--host", "h"])
            .settings()
            .unwrap_err();
        assert!(err.contains("--socket"), "{err}");
        let mut many = String::new();
        for i in 0..(MAX_HOSTS + 1) {
            if i > 0 {
                many.push(',');
            }
            many.push_str(&format!("h{i}"));
        }
        let err = parse(&["muxito", "--hosts", &many]).settings().unwrap_err();
        assert!(err.contains("too many hosts"), "{err}");
    }
}
