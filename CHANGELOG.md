# Changelog

All notable changes to muxito are documented in this file.
The format follows [Keep a Changelog](https://keepachangelog.com/en/1.1.0/)
and the project adheres to [Semantic Versioning](https://semver.org/).

## [Unreleased]

### Fixed

- **Windows SSH destination**: the persistent-session argument builder appended
  the custom port but never the destination, so OpenSSH received
  `ssh -T -o … [-p PORT] "sh -c '<loop>'"` and took the remote command as the
  hostname (`exit status 255: hostname contains invalid characters`). The
  argument vector is now options, `-p PORT` (when a port is set), the
  destination `[user@]host`, then the one shell-quoted remote command; the
  destination never carries the display-only `:port` suffix.

## [0.3.0-rc.2] - 2026-12-27

Second release candidate for 0.3.0, published as a **GitHub pre-release** for
manual acceptance testing. It fixes the Windows SSH defects found while
accepting 0.3.0-rc.1 on native Windows: SSH password authentication never
prompted, the remote command was not shell-quoted, OpenSSH diagnostics were
discarded and a host that never answered was shown as an empty workstation
with a sample age of more than 20,000 days. `v0.2.0` remains the latest stable
release; a candidate is only installed when its tag is named explicitly
(`--version v0.3.0-rc.2` on Linux and macOS, `-Version v0.3.0-rc.2` on
Windows).

### Validation status of this candidate

Automated on native runners (`.github/workflows/ci.yml`, all six jobs green on
`release/v0.3.0` before this tag is pushed):

- **Linux x86_64** (ubuntu-22.04, glibc 2.35 baseline), native: `cargo fmt
  --check`, clippy with and without the `gpu` feature, `cargo test` (151 unit
  + 2 askpass CLI + 5 CLI + 5 SSH integration tests, with and without GPU
  support), `tests/install_test.sh` (33 cases against a fake release mirror,
  run with the pre-release tag), `tests/release_test.sh` and a release build.
- **macOS 15, Apple Silicon** (native arm64): clippy, the same test suites
  against the native libproc/Mach collector (4 SSH integration tests; the
  one that needs a Linux remote host is compiled for Linux only),
  `tests/install_test.sh` on macOS and a native release build.
- **Windows x86_64** (native): clippy, unit tests (120), release build,
  PowerShell parser check of `install.ps1`, the PowerShell installer suite
  (15 cases, local archive mode, run with the pre-release tag) and packaging.

Cross-compiled only, **not** executed natively:

- **macOS Intel** (`x86_64-apple-darwin`): built on the Apple Silicon runner
  and compile-checked with `cargo check --all-targets`.

Verified locally with a real SSH server (`sh tests/ssh_live_test.sh`): the
real OpenSSH client authenticates with a password through the askpass helper,
with a key (no prompt) and with an encrypted key (passphrase via askpass), on
a custom port, confirms an unknown host key, reuses the recorded key strictly,
refuses a changed key, reports `Permission denied` with the exit status for a
rejected password, and reuses one connection for several collection cycles and
a pane capture.

Pending manual acceptance tests before 0.3.0 final:

- Windows: installing this candidate with the native PowerShell installer
  (`install.ps1 -Version v0.3.0-rc.2`) and confirming the muxito password and
  host-key prompts appear (echo off) on the terminal.
- Windows → Linux: monitoring a real Linux workstation over SSH with a custom
  port (`muxito --host user@host --port <port>`), including a wrong password.
- macOS: installing and running the Apple Silicon archive on a real machine.

### Fixed

- **Windows SSH authentication**: the persistent transport kept `ssh`'s stdin
  and stdout for its protocol, so OpenSSH could not prompt. Measured with both
  Windows clients against a local SSH server that asks for a password:
  `C:\Windows\System32\OpenSSH\ssh.exe` (9.5p2) blocked on a console prompt
  that was never shown, and the Git/MSYS2 `ssh` (10.6p1) sent an empty
  password ("Permission denied"), which the transport reported as "ssh
  connection closed". The transport now points `SSH_ASKPASS` at muxito itself
  with `SSH_ASKPASS_REQUIRE=force`; the new askpass mode (`src/askpass.rs`)
  asks on the user's terminal with echo off (CONIN$/CONOUT$ on Windows,
  `/dev/tty` on Unix) and prints only the answer to the pipe OpenSSH reads.
  Passwords, key passphrases and the host-key confirmation question all go
  through it; host-key verification is unchanged, credentials are never
  stored, logged or passed on a command line.
- **Windows SSH command quoting**: the remote loop was passed as
  `sh -c <loop>` (three arguments). OpenSSH joins remote command arguments
  with spaces and the remote shell reparses them, so `sh -c set -f` ran first
  (printing shell variables into the protocol stream) and the loop ran in the
  login shell without `set -f`. The loop is now sent as one shell-quoted
  argument `sh -c '<loop>'`.
- **SSH diagnostics**: the child's stderr is piped to a reader thread with a
  bounded, sanitized tail instead of being discarded; failures now report the
  OpenSSH exit status and message, e.g. `ssh connection to u@h closed (exit
  status 255): u@h: Permission denied (password,publickey).`.
- **Failed-connection presentation**: a host that never answered is shown as
  "No sample received" together with the connection error (header, overview,
  grid, inspector, one-shot reports); no age is computed from the Unix epoch,
  metrics are N/A instead of zero and an unreachable host no longer looks like
  an empty workstation. The original connection error is kept for later
  requests instead of the secondary "no ssh session yet; establish it with
  ensure_master first" message.

### Added

- `tests/ssh_live.rs` + `tests/ssh_live_test.sh` (+ `tests/support/ssh_test_server.py`):
  live SSH tests with the real OpenSSH client against a throw-away local SSH
  server (password, key, key passphrase, custom port, host-key verification,
  rejected password, connection reuse, pane capture).
- `tests/askpass_cli.rs`: the askpass helper mode of the binary.

### Documentation

- The SSH credential prompt is documented as what it is: OpenSSH's
  `SSH_ASKPASS` hook with `SSH_ASKPASS_REQUIRE=force`, pointing at muxito
  itself (`MUXITO_SSH_ASKPASS=1`); the answer is typed on the terminal with
  echo off and only ever written to the pipe OpenSSH reads (`README.md`,
  `docs/remote-monitoring.md`, `docs/user-manual.md`,
  `docs/ssh-architecture.md`, `docs/troubleshooting.md`).
- `docs/installation.md` and `docs/troubleshooting.md` cover two things found
  during manual acceptance on Windows: PowerShell refusing to run
  `.\install.ps1` under the default execution policy (use
  `powershell -ExecutionPolicy Bypass -File install.ps1`, which does not
  change the policy), and `muxito` not being found in Git Bash after
  `install.ps1` installed it to `%LOCALAPPDATA%\Programs\muxito` (add that
  directory to the Git Bash `PATH` for the session or re-open the terminal
  after `-AddToPath`).

## [0.3.0-rc.1] - 2026-12-27

Release candidate for 0.3.0, published as a **GitHub pre-release** for manual
acceptance testing. `v0.2.0` stays the latest stable release: both installers
keep choosing it unless a version is given explicitly (`--version v0.3.0-rc.1`
on Linux and macOS, `-Version v0.3.0-rc.1` on Windows).

First cross-platform release: native macOS and native Windows (remote-only)
support on top of the Linux release, with a shared platform layer, a
persistent SSH transport for platforms without OpenSSH multiplexing, and
installers for every supported platform.

### Validation status of this candidate

Automated on native runners (`.github/workflows/ci.yml`, all six jobs green on
`release/v0.3.0` before this tag is pushed):

- **Linux x86_64** (ubuntu-22.04, glibc 2.35 baseline), native: `cargo fmt
  --check`, clippy with and without the `gpu` feature, `cargo test` (133 unit
  + 5 CLI + 5 SSH integration tests, with and without GPU support),
  `tests/install_test.sh` (33 cases against a fake release mirror, run with
  the pre-release tag), `tests/release_test.sh` (version, tag, channel and
  asset names) and a release build.
- **macOS 15, Apple Silicon** (native arm64): clippy, `cargo test` against the
  native libproc/Mach collector (133 unit + 5 CLI + 4 SSH integration tests;
  the three SSH assertions that need a Linux remote host are compiled for
  Linux only), `tests/install_test.sh` on macOS and a native release build.
- **Windows x86_64** (native): clippy, unit tests (112), release build,
  PowerShell parser check of `install.ps1`, the PowerShell installer suite
  (15 cases, local archive mode, run with the pre-release tag) and packaging.

Cross-compiled only, **not** executed natively:

- **macOS Intel** (`x86_64-apple-darwin`): built on the Apple Silicon runner
  and compile-checked with `cargo check --all-targets`; it needs an Intel Mac
  or Rosetta for a real run.

Pending manual acceptance tests before 0.3.0 final:

- Windows: installing this pre-release with the native PowerShell installer
  (`install.ps1 -Version v0.3.0-rc.1`) and running `muxito.exe`.
- Windows → Linux: monitoring a real Linux workstation over SSH with a custom
  port (`muxito --host user@host --port <port>`).
- macOS: installing and running the Apple Silicon archive on a real machine.

### Added

- **Platform abstraction** (`collector::platform`): normalized process and host
  records (`ProcInfo` with CPU time parameterised by `ticks_per_sec` and RSS in
  bytes, `CpuTimes`, `MemInfo`, `HostFacts`, `HostSample`), the CPU-difference
  helpers, and a per-target backend. The Linux `/proc` reader moved to
  `collector::linux`; NVML is compiled only for Linux targets.
- **Native macOS local collector** (`collector::macos`): processes through
  `proc_listallpids`/`proc_pidinfo` (ppid, name, state, start time, cumulative
  CPU time in nanoseconds, resident bytes, thread count), host CPU through Mach
  (`host_statistics(HOST_CPU_LOAD_INFO)` for the aggregate and
  `host_processor_info(PROCESSOR_CPU_LOAD_INFO)` per core, with 32-bit
  rollover-safe accumulation), memory through `hw.memsize`, `vm.page_*` and
  `vm.swapusage`, load average, hostname/kernel and the distribution name from
  `SystemVersion.plist`. No subprocesses, no root, no privacy prompts;
  compile-time layout assertions guard the FFI structs. Apple Silicon and Intel
  macOS builds.
- **Native Windows executable** (`x86_64-pc-windows-msvc`): remote monitoring
  of Linux hosts over SSH (`--host`, `--hosts`, `--port`, custom per-host
  ports, multi-host dashboards, previews, search, JSON output). Local
  monitoring is refused on Windows with an explanation and examples.
- **Persistent SSH transport** (`collector::ssh_persistent`) for platforms
  without OpenSSH multiplexing: one authenticated `ssh` process per host runs a
  fixed POSIX `sh` request loop (`run`/`cap`/`ping`/`quit`) with line-framed,
  size- and time-bounded replies, client-side flag/pane-id validation, timeout
  handling that kills and marks a session broken, and sentinel-delimited script
  streaming. Used by Windows; covered by Unix unit tests against a local `sh`
  stand-in for `ssh`.
- **`install.sh` for macOS**: detects Linux x86_64, macOS arm64 and macOS
  x86_64, downloads the matching archive, keeps every existing check (HTTPS,
  SHA-256, archive inspection before extraction, no sudo, no profile edits).
- **`install.ps1` for Windows** (PowerShell 5.1+ and 7): resolves the latest or
  a pinned release, downloads `muxito-<tag>-windows-x86_64.zip`, verifies the
  published SHA-256, inspects the archive entries, installs `muxito.exe` into
  `%LOCALAPPDATA%\Programs\muxito` (or `-Dir`), refuses to replace a non-muxito
  file, offers `-AddToPath` (user PATH only) and reports a missing OpenSSH
  client. `-Archive`/`-Checksum` install from local files (offline and tests).
- **Tests**: installer tests now cover both macOS architectures and the
  Windows-shell refusal (31 cases); `tests/install_ps1_test.ps1` exercises
  install.ps1 on Windows without network; four unit tests cover the persistent
  transport.
- **CI**: new native macOS job (Apple Silicon tests plus an Intel compile
  check) and native Windows job (clippy, tests, release build, PowerShell
  installer syntax check and tests).
- **Release packaging**: `muxito-<tag>-linux-x86_64.tar.gz`,
  `-linux-x86_64-nogpu.tar.gz`, `-macos-arm64.tar.gz`, `-macos-x86_64.tar.gz`
  and `-windows-x86_64.zip`, each with a `.sha256` file plus a combined
  `SHA256SUMS`.
- `docs/release-process.md`: branch model, integration flow, CI requirements,
  release-candidate validation, tagging, maintenance and rollback procedures.
- **Pre-release support in the release tooling**: version tags with a SemVer
  pre-release suffix (for example `v0.3.0-rc.1`) are published by
  `.github/workflows/release.yml` as GitHub **pre-releases** (`--prerelease
  --latest=false`, also when the release is updated), so the newest stable
  release stays "latest"; the generated release notes carry a pre-release
  banner with the explicit install commands. Both installers accept such tags
  explicitly (`--version v0.3.0-rc.1` / `-Version v0.3.0-rc.1` and without
  the leading `v`) and keep installing the latest stable release by default;
  their help text now says so. `tests/release_test.sh` checks that
  `Cargo.toml` and `Cargo.lock` agree, derives the tag and the five archive
  names, and guards the pre-release rules of the workflow; the Linux and
  PowerShell installer suites run against a pre-release tag (`-rc.1`).

### Changed

- Host CPU is now reported consistently as percent of one logical core summed
  over all logical cores (the dashboard and reports already divided by the
  core count, so the header showed a value that was too low on multi-core
  machines).
- Linux release archives are built on `ubuntu-22.04`, lowering the glibc
  requirement from 2.39 to 2.35.
- Linux installer: unknown platforms now point Windows users at `install.ps1`;
  `--no-gpu` on macOS explains that there is only one macOS build.
- Version 0.3.0-rc.1.

### Fixed

- **macOS host CPU statistics** on Apple Silicon: the counters are now read
  through `host_statistics(HOST_CPU_LOAD_INFO)` and
  `host_processor_info(PROCESSOR_CPU_LOAD_INFO)` instead of
  `sysctl(KERN_CPTIME/KERN_CPTIME2)`, whose `long[CPUSTATES]` layout Apple
  Silicon does not return (the read failed, so host CPU showed as N/A and the
  macOS capability test failed). Per-state deltas are taken with
  `wrapping_sub` and accumulated, so the 32-bit `natural_t` counters stay
  monotonic across a rollover and across CPU-topology changes; the host port
  and the kernel-allocated processor array are released again after every
  sample. The counters are computed from the scheduler's periodic
  processor-usage recount, so they advance about once a second rather than at
  every 10 ms tick; the repeated-sampling test polls for progress instead of
  assuming a fixed cadence. Verified by unit tests for the counter
  conversion, the delta arithmetic (including rollover) and repeated
  sampling.
- macOS process start keys keep their microsecond resolution; the start-key
  test now expects the real value for an out-of-range sub-second input
  (10 s + 2_500_000 µs is 10 s and 500_000 µs, not 10 s flat) and new tests
  cover processes started in the same second.
- macOS CI, SSH integration tests: the assertions that need remote process
  data (process counts, RSS, GPU attribution) are compiled for Linux only,
  because the fake `ssh` runs the remote collector script on the machine under
  test and that script reads Linux `/proc`. Session discovery, id namespacing,
  previews, the SSH command line and the control-socket cleanup still run on
  macOS.
- `install.sh` now recognises an existing macOS installation as muxito's: the
  "does not look like a muxito binary" guard accepted only the ELF magic, so
  updating a macOS install was always refused. The Mach-O 64-bit
  little-endian magic and the universal-binary magics are accepted as well;
  any other file, or a binary that does not mention muxito, is still left
  untouched.
- `tests/install_test.sh` on macOS: the path-traversal archive is built with a
  portable `tar -P ../...` member instead of GNU tar's `--transform` (the case
  reports a skip if the local tar will not store such a name), the glibc
  comparison case reports a skip on hosts without glibc (`getconf
  GNU_LIBC_VERSION` / `ldd`), and a new `update-existing-macho` case covers the
  Mach-O replacement on every platform.

### Known limitations

- Windows support is remote-only; there is no local Windows tmux monitoring.
- macOS local GPU monitoring is not provided (remote Linux GPU metrics still
  work through `nvidia-smi`); Apple GPU accounting is out of scope.
- The macOS build is unsigned and not notarised; macOS archives need macOS 11
  or newer. The Windows executable is unsigned.
- Windows has no OpenSSH multiplexing: one persistent connection per host is
  used instead, and if it drops, the host stays failed until muxito is
  restarted.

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
