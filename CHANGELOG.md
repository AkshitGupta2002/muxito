# Changelog

All notable changes to muxito are documented in this file.
The format follows [Keep a Changelog](https://keepachangelog.com/en/1.1.0/)
and the project adheres to [Semantic Versioning](https://semver.org/).

## [Unreleased]

### Added

- **`install.sh`**: one-command installer for the prebuilt Linux x86_64 binary
  (`curl -fsSL …/install.sh | sh`). It resolves the latest or a pinned
  (`--version`) GitHub release, downloads the archive over HTTPS, verifies the
  published SHA-256 checksum, inspects the archive before extracting it,
  checks glibc and shared-library compatibility, installs into `~/.local/bin`
  (`--dir` to override), supports `--no-gpu`, and reports missing `tmux`/`ssh`
  and `PATH` settings. It never uses `sudo`, never edits shell profiles and
  never compiles from source.
- Installer tests (`tests/install_test.sh`) with a local fake GitHub release
  mirror (`tests/installer/fake-curl`, `tests/installer/fake-uname`), run in CI
  without network access.

### Changed

- Installation docs now lead with the one-command binary install; Cargo
  builds moved to a "Build from source" section. Ordinary users do not need
  Rust or Cargo.

## [0.2.0] - 2026-12-24

First public release. Extends the local dashboard of 0.1.0 with agentless SSH
monitoring of remote hosts.

### Added

- **Remote monitoring over SSH.** `--host <[user@]host[:port]>` (repeatable),
  `--hosts <a,b,...>` and `--port <PORT>` monitor tmux servers on other Linux
  machines with the user's own OpenSSH client. Custom ports can be given
  globally or per host (`host:port`). Nothing is installed on the remote host:
  it needs an SSH server, tmux, Linux `/proc`, a POSIX shell and optionally an
  existing `nvidia-smi` for GPU metrics.
  - Authentication is handled by OpenSSH: one multiplexed master per host is
    established interactively before the dashboard starts (password, key
    passphrase or host-key confirmation are prompted by `ssh` itself), then
    reused for every sample and preview with `BatchMode=yes`. Host-key
    verification is never disabled and no credential is read or stored.
  - One batched, read-only SSH round trip per host and cycle streams an embedded
    POSIX `sh` script over stdin and returns one text payload (tmux topology,
    `/proc`, optional `nvidia-smi` queries). Previews are separate capped
    `tmux capture-pane -p` calls for the visible panes only. Payload size,
    record counts, output and wall-clock time are bounded.
- **Multi-host dashboard.** Sessions from all hosts appear in one table with a
  `HOST` column when more than one host is monitored. Each host has its own
  collector thread, preview worker, connection and bounded channels; a failing
  host is marked with `!` and keeps its last data as stale while the others
  continue. Remote tmux ids are namespaced `<host tag>|<tmux id>` and JSON
  carries both `id` and `id_raw`. Up to 16 hosts.
- **Docs**: [user manual](docs/user-manual.md),
  [installation](docs/installation.md),
  [keyboard shortcuts](docs/keyboard-shortcuts.md),
  [remote monitoring](docs/remote-monitoring.md),
  [troubleshooting](docs/troubleshooting.md),
  [SSH architecture](docs/ssh-architecture.md),
  [SECURITY.md](SECURITY.md), [CONTRIBUTING.md](CONTRIBUTING.md), issue
  templates and captured text renders in [docs/assets](docs/assets/README.md).
- **Tests**: `tests/ssh_integration.rs` drives the binary against a fake `ssh`
  that logs its arguments and executes the streamed script on an isolated tmux
  server, covering remote discovery, custom ports, master cleanup, multi-host
  merging, failure isolation, remote GPU via `nvidia-smi`, remote search and
  pane inspection. Unit tests cover host/port parsing, payload parsing, id
  namespacing and snapshot merging.

### Changed

- Version 0.2.0, tagline "One terminal. All your sessions.", and the project's
  final name **muxito** throughout (Cargo package, library crate, binary, CLI
  help, dashboard header, docs, CI workflows, release artifacts).
- Header shows the host, tmux version and socket (or SSH destination) and the
  age of the newest sample, including a `(STALE)` marker.
- Release archives now ship a checksum of the archive itself; CI and release
  builds use `--locked`.

### Fixed

- `p` (pin/unpin) and `Space` (freeze) in the Overview acted on the first grid
  card once something was pinned, instead of on the highlighted session.
- `z` (expand preview) in the Overview required the Inspector to have been
  visited first; the selected session's preview now expands directly.

### Security

- Documented the threat model and reporting process in `SECURITY.md`; no
  change to the read-only guarantees: the only tmux commands executed are
  `list-sessions`, `list-windows`, `list-panes`, `capture-pane -p` and `-V`,
  locally and remotely.

## [0.1.0] - 2026-12-23


First functional MVP. Read-only, local, Linux-first.

### Added

- **Session discovery** through read-only tmux commands (`list-sessions`,
  `list-windows -a`, `list-panes -a`) with cached topology discovery and
  support for custom tmux sockets (`--socket`).
- **Resource attribution engine** built on one shared `/proc` snapshot per
  sampling cycle: parent-chain walking to the nearest pane root, descendant
  aggregation, PID de-duplication for combined totals, shared-window
  accounting, PID-reuse detection through process start times, and exclusion
  of muxito's own process tree.
- **Host and workload metrics**: host CPU (per-core counters), RAM, swap,
  load average, per-pane and per-session CPU/RAM, combined tmux workload
  totals, process and thread counts. CPU is expressed as percent of one
  logical core; RAM is summed RSS (an estimate).
- **Optional NVIDIA GPU monitoring** through NVML (`gpu` feature, default on):
  device utilisation, VRAM, temperature, power and per-process GPU memory
  attributed to panes and sessions. Degrades to `N/A` when NVML, a driver or
  the hardware is missing. `--no-gpu` disables it at runtime.
- **Interactive dashboard** (ratatui + crossterm) with three views:
  1. Overview: sortable/filterable session table, host gauges, selected pane
     preview.
  2. Live Grid: pinned sessions as terminal preview cards with paging and
     configurable columns.
  3. Session Inspector: metadata, window/pane hierarchy, process hierarchy,
     bounded history sparklines, event timeline and pane preview.
- **Read-only terminal previews** via `tmux capture-pane -p`, sanitized against
  control characters and escape sequences, bounded in lines and line length,
  with freeze/unfreeze, expand, and in-preview search.
- **Activity indicators** (deterministic heuristics with configurable
  thresholds): ACTIVE, QUIET, IDLE?, POSS.ERROR, PRESSURE, SILENT HOLDER, N/A.
- **Bounded history and event timeline**: per-session ring buffers and a
  deduplicated in-memory event log (resource threshold crossings, observed
  output changes, possible error patterns).
- **One-shot CLI**: `muxito`, `all`, `list`, `session <target>`,
  `pane <target>`, `tree`, `search <pattern>`, with `--json` output and
  human-readable text output.
- **Worker-thread architecture** with bounded channels: one sampling thread
  (latest-snapshot-wins) and one preview thread; the UI thread never blocks.
- **Graceful degradation** for missing tmux, missing NVML, empty tmux servers,
  permission failures and disappearing panes/sessions.
- **Tests**: 91 unit tests (fixture-based parsers, attribution, aggregation,
  activity, history, CLI validation, app navigation/sorting/filtering) and 5
  integration tests that run against isolated tmux server sockets.
- **Documentation**: README, `docs/architecture.md`, `docs/performance.md`,
  `docs/roadmap.md`, this changelog.
- **CI workflows**: formatting, clippy, tests (with and without the `gpu`
  feature), release build; release packaging workflow for Linux x86_64.

### Known limitations

See the "Known limitations" section of the README.
