# muxito

**One terminal. All your sessions.**

[![License: MIT](https://img.shields.io/badge/license-MIT-blue.svg)](LICENSE)
[![Rust 1.85+](https://img.shields.io/badge/rust-1.85%2B-orange.svg)](#installation)
[![Platform: Linux](https://img.shields.io/badge/platform-Linux-lightgrey.svg)](#requirements)

muxito is a lightweight, agentless terminal dashboard for monitoring local and
remote tmux sessions, resource consumption and terminal activity. It runs
natively on Linux, macOS and Windows (remote monitoring on Windows).

It shows every tmux session on a machine in one screen — with CPU, memory and
(where available) GPU memory per session, pane and process, a live preview of
the selected pane, and a label that says whether a workload looks active,
quiet, idle, erroring or resource-hungry. The same dashboard can include tmux
servers on other Linux machines over SSH, using your existing OpenSSH client.

muxito is read-only: it never attaches to a session, never sends keys into a
pane and never writes to the tmux server, to disk or — outside your own SSH
connections — to the network.

## What it does

- **One dashboard for all sessions**: Overview, Live Grid and Session
  Inspector views, driven from the keyboard.
- **Read-only by construction**: it only runs `tmux list-sessions`,
  `list-windows`, `list-panes`, `capture-pane -p` and `tmux -V`.
- **CPU and RAM attribution** from Linux `/proc`: one shared process snapshot
  per cycle, nearest-pane-root attribution, deduplicated totals.
- **Optional NVIDIA GPU monitoring** via NVML, with per-session VRAM
  attribution (`--no-gpu` or `--no-default-features` to leave it out).
- **Live terminal previews** of the selected pane, sanitized and bounded, with
  freeze, expand and in-preview search.
- **Activity indicators** — deterministic heuristics with configurable
  thresholds — plus a bounded history and an observed-event timeline.
- **Native on three platforms**: Linux (with NVML GPU metrics), macOS (Apple
  Silicon and Intel) and Windows (remote monitoring through its own SSH client).
- **Remote hosts over SSH without installing anything there**: `--host`,
  `--hosts`, `--port`, per-host `host:port`; your keys, SSH agent, password
  prompt and `~/.ssh/config` all work as usual.
- **Multi-host dashboards**: local and remote sessions side by side, with
  per-host isolation and stale-data markers.
- **One-command installation**: `curl -fsSL …/install.sh | sh` downloads a
  prebuilt Linux x86_64 binary, checks its SHA-256 checksum and installs it —
  no Rust, Cargo or compiler involved.
- **A single small executable**: ~1.4 MiB release binary, ~4 MiB resident
  without GPU monitoring. No daemon, no database, no browser, no Python
  runtime, no web server.

## Dashboard

This is the Overview view, captured from the running dashboard on an isolated
synthetic workload (the machine hostname was replaced by `localhost`; colours
do not survive a plain-text capture):

<details>
<summary>Overview capture (140 columns, verbatim)</summary>

```text
 MUXITO 0.2.0 localhost tmux 3.6 · socket /tmp/muxito-shot-demo-264054.sock  [1] *Overview* [2] Grid [3] Inspect  sample <1s ago
 5 sessions | 6 panes | 12 tmux processes | 12 threads  |  tmux CPU 10%  RAM 58.9M  VRAM N/A
 HOST CPU   1% [░░░░░░░░░░░░░░] 8c  RAM 2.0 GiB / 6.7 GiB [████░░░░░░░░░░] SWAP 0 B / 2.0 GiB
 GPU disabled (--no-gpu)  LOAD 0.61 0.73 0.62
┌ SESSIONS 1-5 of 5 (5 total) · sort NAME↑ · filter - · pinned 0 ──────────────────────────────────────────────────────────────────────────┐
│SESSION                                                             ID       CPU      RAM     VRAM  PROC PANE   UPTIME ATT   STATE        │
│backend                                                             $4        0%    19.6M      N/A     4    2 17s      no    QUIET        │
│build                                                               $3        0%    10.0M      N/A     2    1 17s      no    QUIET        │
│experiment                                                          $2        0%     9.7M      N/A     2    1 17s      no    ACTIVE       │
│preprocessing                                                       $1       10%     9.7M      N/A     2    1 17s      no    ACTIVE       │
│simulation                                                          $0        0%     9.9M      N/A     2    1 17s      no    QUIET        │
│                                                                                                                                          │
│                                                                                                                                          │
│                                                                                                                                          │
│                                                                                                                                          │
│                                                                                                                                          │
│                                                                                                                                          │
│                                                                                                                                          │
│                                                                                                                                          │
│                                                                                                                                          │
│                                                                                                                                          │
│                                                                                                                                          │
│                                                                                                                                          │
│                                                                                                                                          │
│                                                                                                                                          │
│                                                                                                                                          │
│                                                                                                                                          │
│                                                                                                                                          │
└──────────────────────────────────────────────────────────────────────────────────────────────────────────────────────────────────────────┘
┌ PREVIEW experiment · %2 sh · 0% · ACTIVE · <1s───────────────────────────────────────────────────────────────────────────────────────────┐
│Progress: 6%                                                                                                                              │
│Iteration 7 complete                                                                                                                      │
│Progress: 7%                                                                                                                              │
│Iteration 8 complete                                                                                                                      │
│Progress: 8%                                                                                                                              │
│Iteration 9 complete                                                                                                                      │
│Progress: 9%                                                                                                                              │
│                                                                                                                                          │
└──────────────────────────────────────────────────────────────────────────────────────────────────────────────────────────────────────────┘
 [1] Overview [2] Grid [3] Inspect [/] Filter [c] CPU [m] RAM [g] VRAM [n] Name [p] Pin [Space] Freeze [z] Expand [r] Refresh [?] Help [q] Q
```

</details>

Further genuine captures — the **Live Grid** with pinned sessions and the
**Session Inspector** with window/pane list, process hierarchy, history
sparklines and the event timeline — are in
[docs/assets/](docs/assets/README.md), together with the script that
regenerates them ([docs/assets/capture-text.sh](docs/assets/capture-text.sh))
and instructions for taking PNG screenshots of a real terminal. No PNG
screenshots are committed yet.

## Platform support

| Platform | Local monitoring | Remote Linux hosts over SSH | Notes |
| --- | --- | --- | --- |
| Linux x86_64 (incl. WSL 2) | yes | yes | GPU metrics through NVML; archives built on Ubuntu 22.04 (glibc 2.35+) |
| macOS arm64 (Apple Silicon) | yes | yes | local GPU metrics are not provided |
| macOS x86_64 (Intel) | yes | yes | local GPU metrics are not provided |
| Windows 10/11 x86_64 | **no** (remote-only) | yes | native `muxito.exe`; CMD, PowerShell 5.1/7, Windows Terminal, Git Bash |

Every platform has the same CLI, the same three dashboard views and the same
JSON output. "Local monitoring" means the host muxito itself runs on; remote
monitoring needs only an SSH server, tmux, `/proc` and a POSIX shell on the
target — nothing is installed there.

## Requirements

| | |
| --- | --- |
| Operating system | Linux x86_64, macOS 11+ (arm64, x86_64) or Windows 10/11 x86_64 |
| Local monitoring (Linux) | tmux and a running tmux server; `/proc` |
| Local monitoring (macOS) | tmux (for example `brew install tmux`) |
| Remote monitoring | an OpenSSH client (`ssh`) on the machine running muxito; `tmux`, Linux `/proc` and a POSIX shell on the monitored hosts |
| Optional GPU metrics | NVIDIA driver with NVML on Linux; `nvidia-smi` on remote hosts |
| Installing the prebuilt binary | `curl`, `tar` and `sha256sum`/`shasum` on Unix; PowerShell 5.1+ on Windows — **no Rust or Cargo needed** |
| Building from source | Rust 1.85 or newer with `cargo` (no C compiler needed — NVML is loaded at runtime) |
| Not required | root, a browser, a database, Python, or any agent on remote hosts |

On Ubuntu/Debian:

```bash
sudo apt-get update
sudo apt-get install -y tmux openssh-client
# only for building from source:
sudo apt-get install -y build-essential pkg-config curl
```

```powershell
# Windows: enable the OpenSSH client (already present on Windows 11) if missing
Add-WindowsCapability -Online -Name OpenSSH.Client~~~~0.0.1.0
```

For remote hosts, nothing is installed there: muxito runs the `ssh` you already
have. A remote host needs tmux, Linux `/proc`, a POSIX shell and — only for
remote GPU numbers — `nvidia-smi`.

## Installation

Ordinary users do not need Rust, Cargo, Git or a compiler.

### One-command install

**Linux and macOS:**

```bash
curl -fsSL https://raw.githubusercontent.com/AkshitGupta2002/muxito/main/install.sh | sh
```

The script detects the platform (Linux x86_64, macOS Apple Silicon or Intel),
downloads the matching release archive from GitHub over HTTPS, verifies its
SHA-256 checksum, inspects the archive, checks that the binary can run on this
system (glibc and shared libraries on Linux) and installs it as
`~/.local/bin/muxito`. It needs only `curl`, `tar` and `sha256sum` (or
`shasum`), never uses `sudo`, never edits your shell profile and never compiles
anything.

```text
muxito installer

Platform: Linux x86_64
Release: v0.3.0
Downloading release archive...
Verifying checksum... OK
Installing... OK

muxito 0.3.0 installed successfully.

Run: muxito
```

**Windows** (PowerShell 5.1 or PowerShell 7, no administrator rights needed):

```powershell
irm https://raw.githubusercontent.com/AkshitGupta2002/muxito/main/install.ps1 | iex
```

This downloads `muxito-<tag>-windows-x86_64.zip`, verifies the published
SHA-256, inspects the archive entries, installs `muxito.exe` into
`%LOCALAPPDATA%\Programs\muxito` and checks that it runs. Prefer to read it
first? Download `install.ps1`, review it, then run
`powershell -ExecutionPolicy Bypass -File install.ps1`.

Two Windows details that come up in practice:

- **Execution policy.** `.\install.ps1` (and any local `.ps1` file) is refused
  on a default Windows setup with *"… cannot be loaded because running scripts
  is disabled on this system"*. Use `irm … | iex` as above, or
  `powershell -ExecutionPolicy Bypass -File install.ps1`, which bypasses the
  policy for that one process and does not change the machine's policy.
- **Git Bash `PATH`.** `install.ps1` installs to `%LOCALAPPDATA%\Programs\muxito`,
  which PowerShell finds by itself; a Git Bash window opened *before* the
  install (or without `-AddToPath`) does not have it on its `PATH` yet. In
  that shell either run the absolute path or add the directory for the
  session:

  ```bash
  export PATH="$LOCALAPPDATA/Programs/muxito:$PATH"
  muxito --version
  ```

  After `install.ps1 -AddToPath`, open a new Git Bash window (the user `PATH`
  is read at shell start).

| Option (`install.sh`) | Effect |
| --- | --- |
| `--version <TAG>` | install a specific release, for example `--version v0.3.0` (or `0.3.0`); a pre-release needs its tag, for example `v0.3.0-rc.2` |
| `--no-gpu` | install the build without NVIDIA/NVML support (Linux) |
| `--dir <PATH>` | install into `<PATH>` instead of `~/.local/bin` |
| `--help` | show usage |

| Option (`install.ps1`) | Effect |
| --- | --- |
| `-Version <TAG>` | install a specific release, for example `-Version v0.3.0`; a pre-release needs its tag, for example `v0.3.0-rc.2` |
| `-Dir <PATH>` | install directory (default `%LOCALAPPDATA%\Programs\muxito`) |
| `-AddToPath` | append the install directory to the user `PATH` |
| `-Archive <ZIP> -Checksum <FILE>` | install from an archive that is already on disk |
| `-Help` | show usage |

If the install directory is not on your `PATH`, both installers print the
exact line to run (`export PATH=...` on Unix, `$env:Path = ...` or
`-AddToPath` on Windows); neither modifies shell profiles by itself. They also
warn when `tmux` (Unix) or `ssh.exe` (Windows) is missing and explain what is
needed.

Both scripts can be inspected before they run:

```bash
curl -fsSL -o install.sh https://raw.githubusercontent.com/AkshitGupta2002/muxito/main/install.sh
less install.sh
sh install.sh

curl -fsSL -o install.ps1 https://raw.githubusercontent.com/AkshitGupta2002/muxito/main/install.ps1
notepad install.ps1
powershell -ExecutionPolicy Bypass -File install.ps1
```

### Pre-release versions (release candidates)

Pre-release tags such as `v0.3.0-rc.2` are published as GitHub **pre-releases**:
they are never "latest", and both installers keep installing the latest stable
release unless the version is named explicitly. The installer scripts of a
pre-release are available under its tag, so the installation is pinned to the
candidate instead of `main`:

```bash
# Linux / macOS: the release candidate of 0.3.0
curl -fsSL https://raw.githubusercontent.com/AkshitGupta2002/muxito/v0.3.0-rc.2/install.sh | sh -s -- --version v0.3.0-rc.2
```

```powershell
# Windows (PowerShell): the release candidate of 0.3.0
irm https://raw.githubusercontent.com/AkshitGupta2002/muxito/v0.3.0-rc.2/install.ps1 -OutFile install.ps1
powershell -ExecutionPolicy Bypass -File install.ps1 -Version v0.3.0-rc.2
```

`--version`/`-Version` accept the tag with or without the leading `v`. Without
a version the installers ask GitHub for the latest **stable** release, which
stays `v0.2.0` while 0.3.0 is a candidate.

### Manual binary download (without the script)

Every version tag such as `v0.3.0` publishes these archives on the
[GitHub Releases](https://github.com/AkshitGupta2002/muxito/releases) page:

```text
muxito-v0.3.0-linux-x86_64.tar.gz          # Linux with NVIDIA/NVML support
muxito-v0.3.0-linux-x86_64-nogpu.tar.gz    # Linux without GPU support
muxito-v0.3.0-macos-arm64.tar.gz           # macOS Apple Silicon
muxito-v0.3.0-macos-x86_64.tar.gz          # macOS Intel
muxito-v0.3.0-windows-x86_64.zip           # Windows (remote monitoring only)
SHA256SUMS                                 # all checksums in one file
```

Each archive contains the executable (`muxito` or `muxito.exe`), `LICENSE`,
`README.md`, `CHANGELOG.md` and an `INSTALL.txt`, and has a `.sha256` file:

```bash
# Linux / macOS (from the release page)
sha256sum -c muxito-v0.3.0-linux-x86_64.tar.gz.sha256
tar -xzf muxito-v0.3.0-linux-x86_64.tar.gz
mkdir -p ~/.local/bin
install -m 755 muxito-v0.3.0-linux-x86_64/muxito ~/.local/bin/muxito
muxito --version
```

```powershell
# Windows
Expand-Archive .\muxito-v0.3.0-windows-x86_64.zip -DestinationPath .
New-Item -ItemType Directory -Force "$env:LOCALAPPDATA\Programs\muxito" | Out-Null
Copy-Item .\muxito-v0.3.0-windows-x86_64\muxito.exe "$env:LOCALAPPDATA\Programs\muxito\muxito.exe"
```

The Linux archives are built on Ubuntu 22.04 and need glibc 2.35 or newer. The
macOS archives need macOS 11 or newer and are **unsigned and not notarised**
(no Apple Developer signing was done); Gatekeeper may ask for confirmation on
first launch. The Windows executable is **unsigned** as well. Build from source
if you need a binary for another architecture or an older system.

### Build from source

Rust 1.85 or newer is needed **only** for this route; install it per-user (no
root) and open a new shell:

```bash
curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs | sh
```

```bash
# clone and install
git clone https://github.com/AkshitGupta2002/muxito.git
cd muxito
cargo install --path . --locked        # installs ~/.cargo/bin/muxito

# or install directly from GitHub, optionally pinned to a release tag
cargo install --git https://github.com/AkshitGupta2002/muxito.git --locked
cargo install --git https://github.com/AkshitGupta2002/muxito.git --tag v0.3.0 --locked

# without NVIDIA/NVML support (either route)
cargo install --path . --locked --no-default-features
```

The no-GPU build shows `N/A` in the GPU columns and never loads
`libnvidia-ml` (about 22 MiB less resident memory); everything else is
identical.

### Verify

```bash
muxito --version     # muxito 0.3.0
muxito --help
muxito               # interactive dashboard; q quits
```

### Update

```bash
# one-command install: run the same command again, or pin a version
curl -fsSL https://raw.githubusercontent.com/AkshitGupta2002/muxito/main/install.sh | sh
curl -fsSL https://raw.githubusercontent.com/AkshitGupta2002/muxito/main/install.sh | sh -s -- --version v0.3.0
# Windows (PowerShell)
#   irm https://raw.githubusercontent.com/AkshitGupta2002/muxito/main/install.ps1 | iex
#   install.ps1 -Version v0.3.0

# source install
cd muxito && git pull
cargo install --path . --force --locked

# manual download: download, verify and install the new archive again
```

### Uninstall

```bash
rm ~/.local/bin/muxito          # Linux/macOS one-command install or manual download
cargo uninstall muxito          # source install (~/.cargo/bin/muxito)
```

On Windows delete `%LOCALAPPDATA%\Programs\muxito\muxito.exe` (and the
directory if it is empty); nothing else is stored.

muxito keeps no configuration, cache or data files, so there is nothing else
to remove. muxito is not on crates.io, Homebrew, APT or any other package
manager.

More detail, PATH troubleshooting and platform notes:
[docs/installation.md](docs/installation.md).

## Usage

```bash
muxito                              # interactive dashboard (default tmux server)
muxito --socket /tmp/tmux-1000/lab  # monitor a specific tmux server socket
muxito list                         # session table
muxito all                          # host summary, sessions, combined totals
muxito session research             # one session with its windows and panes
muxito session '$1'                 # same, by tmux session id
muxito pane %2                      # one pane with its process hierarchy
muxito tree                         # session -> window -> pane -> process tree
muxito search "error"               # literal, case-insensitive search in captured output
muxito list --json                  # machine-readable output for scripts
muxito --no-gpu                     # skip NVIDIA/NVML monitoring
muxito --interval 2000              # sample CPU/RAM every 2 s
muxito --help                       # all options and subcommands
```

`tmux new -s work` is enough to get started; run `muxito` next to it. The
walkthrough with example output for every command is in
[docs/user-manual.md](docs/user-manual.md).

## Remote monitoring over SSH

Point muxito at one or more hosts and it uses your existing `ssh` and your
existing SSH configuration. A custom port goes in the target (`host:port`) or
once for all hosts with `--port`:

```bash
muxito --host user@server.example.com
muxito --host user@server.example.com --port 2222
muxito --host workstation                            # alias from ~/.ssh/config
muxito --hosts localhost,workstation,hpc
muxito --hosts localhost,user@server.example.com:2222
muxito --host user@server.example.com tree           # any subcommand works remotely
```

How it works:

- **Nothing is installed remotely.** The remote host needs an SSH server, tmux,
  Linux `/proc` and a POSIX shell — plus an existing `nvidia-smi` if you want
  remote GPU metrics. No muxito binary, agent, daemon, Rust, Python, root,
  extra port or configuration change.
- **OpenSSH does the authentication.** Before the dashboard starts, muxito opens
  one connection per host (`ControlMaster=yes`) so OpenSSH itself can prompt
  for a password, key passphrase or host-key confirmation. That connection is
  then reused for every sample and preview (`BatchMode=yes`), so you type a
  password at most once per host per run. On Windows, where OpenSSH has no
  connection multiplexing, muxito keeps one `ssh` process per host whose
  stdin/stdout carry the collection protocol; OpenSSH's own prompts therefore
  go through its `SSH_ASKPASS` hook (`SSH_ASKPASS_REQUIRE=force`), with muxito
  itself as the helper: it shows the prompt on your terminal with echo off and
  writes only your answer to OpenSSH. Keys, `ssh-agent`, passwords and
  passphrases all work, and the host-key fingerprint question is still
  OpenSSH's.
- **Host-key verification is never disabled**, and muxito never reads, stores
  or prints credentials (the askpass answer only travels through a pipe to
  `ssh`).
- **One batched, read-only round trip per host per cycle**: a small POSIX `sh`
  script is streamed over stdin, and previews are separate capped
  `tmux capture-pane -p` calls for the panes you are looking at.

Details — aliases, jump hosts, connection reuse, limits, remote GPU queries,
failure modes: [docs/remote-monitoring.md](docs/remote-monitoring.md).

## Multi-host monitoring

With more than one host, the dashboard and the text reports gain a `HOST`
column, remote tmux ids are namespaced (`user@server.example.com:2222|$0`) and
each host gets its own collector thread, SSH connection and preview worker:

```bash
muxito --hosts localhost,workstation,hpc
muxito --hosts workstation,hpc --port 2222
muxito --host user@a.example.com --host user@b.example.com
```

A host that is slow, unreachable or fails to authenticate is marked with `!`
and keeps its last data flagged as stale while the others keep updating. At
most 16 hosts are supported, and `localhost` without a port stays on the local
collector.

## Keyboard shortcuts

| Key | Action |
| --- | --- |
| `1` `2` `3`, `Tab` | Overview, Live Grid, Session Inspector; cycle views |
| `Up`/`k`, `Down`/`j` | Move selection (session list, grid card, inspector pane) |
| `Left`/`h`, `Right`/`l` | Grid: previous/next card; Inspector: previous/next window |
| `PgUp`, `PgDn` | Page through sessions / grid pages / jump 8 panes |
| `Enter` | Open the Session Inspector for the selected session |
| `/` | Filter sessions (Overview, Grid) or search the preview (Inspector) |
| `c` `m` `g` `n` | Sort by CPU, RAM, VRAM or name; press again to reverse |
| `p` | Pin / unpin the selected session (pinned sessions fill the grid) |
| `Space` | Freeze / resume the selected pane preview |
| `z` | Expand the preview to the full body |
| `[` `]` | Fewer / more grid columns (1–4) |
| `r` | Request an immediate sample |
| `Esc` | Collapse the preview, return to the Overview, clear a filter |
| `?` | Help overlay (shortcuts, thresholds, accounting notes) |
| `q`, `Ctrl-C` | Quit and restore the terminal |

The complete reference, including per-view behaviour and input-mode handling,
is in [docs/keyboard-shortcuts.md](docs/keyboard-shortcuts.md).

## Performance

Measured with the Linux release binary on one development machine (WSL 2, 8
logical CPUs, 6.7 GiB RAM, rustc 1.100), 2026-12-24. macOS and Windows binaries
have not been benchmarked yet; no numbers are claimed for them. The full method, the raw numbers
and the caveats are in [docs/performance.md](docs/performance.md).

**Full application, local workload** (isolated tmux server, 6-second windows):

| Workload | Resident memory | CPU | One-shot `list --no-gpu` |
| --- | --- | --- | --- |
| 5 idle sessions | 3.9 MiB | 0.66 % of one core | 0.52 s wall, 7.1 MiB peak RSS |
| 20 idle sessions | 3.9 MiB | 1.00 % of one core | 0.40 s wall, 7.2 MiB peak RSS |

With NVML enabled, the same runs use about 29 MiB resident (the driver library
mapped into the process) and about 0.5 % of one core. Binary size: 1.42 MiB
with the `gpu` feature, 1.28 MiB without.

**Synthetic attribution engine** (`build_metrics → attribution → aggregation →
activity` on in-memory fixtures; no tmux, no `/proc`, no rendering):

| Sessions / panes / processes | mean per cycle | share of one core at 1 Hz |
| --- | --- | --- |
| 5 / 15 / 316 | 0.13 ms | 0.01 % |
| 20 / 60 / 1,261 | 0.56 ms | 0.06 % |
| 50 / 150 / 3,151 | 1.85 ms | 0.19 % |
| 100 / 300 / 6,301 | 4.59 ms | 0.46 % |
| 200 / 600 / 12,601 | 12.23 ms | 1.22 % |

What these numbers are not: the 50- and 200-session rows come from synthetic
fixtures and exclude `/proc` scanning, tmux subprocesses and rendering, so they
are not measurements of 200 real sessions. No wide-area SSH latency, remote
host cost or multi-hour stability run has been measured; the remote path is
covered by integration tests against a fake `ssh` and has been confirmed
working against a real Linux workstation over SSH. Reproduce with
[benchmarks/](benchmarks/README.md).

## Resource accounting

- **CPU is a percentage of one logical core**: a process using two cores shows
  `200 %`; session and total values are sums over their processes. Host CPU is
  the busy fraction from `/proc/stat`.
- **RAM is summed RSS** per pane, session and process, from one shared `/proc`
  snapshot per cycle. RSS is an estimate — shared pages can be counted more
  than once; PSS is deliberately not read every cycle.
- Each process is attributed to exactly **one** pane by walking its parent
  chain to the nearest pane root, so combined totals never count a PID twice.
  Processes that reparent to init or detach are reported as unattributed in
  `muxito all`.
- Sessions sharing a tmux window are marked with `~` in front of RAM.
- **GPU**: device-wide utilization, memory, temperature and power come from
  NVML. Per-process and per-session figures are **VRAM only**; device-wide
  utilization is never split between sessions.
- `N/A` (JSON `null`) means *unavailable or unknown*; `0` means measured zero.
- Previews are bounded captures of the screen plus scrollback — not an
  application log — and are never written to disk.

Semantics, thresholds and indicator rules:
[docs/user-manual.md](docs/user-manual.md#7-resource-accounting).

## Known limitations

- **Platform limits**: Linux (incl. WSL 2) and macOS support local and remote
  monitoring; **Windows 0.3.0 is remote-only** (no local Windows tmux
  monitoring). macOS has no local GPU metrics; Apple GPU accounting is out of
  scope. The macOS and Windows binaries are unsigned; the macOS archives are
  not notarised. Linux archives need glibc 2.35 or newer.
- **RSS is an estimate**; unattributed processes (daemons, other users, the tmux
  server itself) are not part of session totals.
- **GPU**: NVIDIA only, VRAM only per session; loading NVML costs ~22 MiB
  resident; per-process GPU memory can be missing under WSL.
- **Previews and output-based indicators** only cover the selected pane and
  visible grid cards.
- **Heuristics can be wrong**: `POSS.ERROR` is a literal pattern match and
  `IDLE?` never means "stalled".
- **Remote**: the SSH user's default tmux server is monitored; interactive
  prompts happen at startup, so a connection that dies later without a usable
  key or agent stays marked `!` until muxito is restarted.
- **Timestamps** are UTC. No configuration file, saved layout, mouse support or
  colour-theme detection.

More: [docs/troubleshooting.md](docs/troubleshooting.md).

## Security and privacy

- **Read-only**: only `tmux list-sessions`, `list-windows`, `list-panes`,
  `capture-pane -p` and `tmux -V` are executed, locally and remotely. No
  `send-keys`, no `attach`, no `kill-*`, no `set-*`.
- **No telemetry, no analytics, no update checks, no listening sockets.** Local
  monitoring opens no network connection at all; `ssh` runs only for hosts you
  name on the command line.
- **No persistence**: no config, cache, log or database.
- **SSH**: your own `ssh` and your own configuration; host-key verification is
  never disabled; no credentials are read, stored, logged or passed on a
  command line; the remote script is fixed and streamed over stdin with
  validated arguments, bounded output and timeouts.
- **Captured terminal output is untrusted input**: escape sequences and control
  characters are stripped and lengths bounded before anything is drawn.
- muxito excludes its own processes and monitoring subprocesses from
  attribution.

Reporting a vulnerability and the full threat model: [SECURITY.md](SECURITY.md).

## Documentation

- [docs/user-manual.md](docs/user-manual.md) — complete guide: installation,
  local and remote usage, every view, accounting, indicators, limitations.
- [docs/installation.md](docs/installation.md) — prerequisites, source and
  binary installs, PATH troubleshooting, updating, uninstalling.
- [docs/keyboard-shortcuts.md](docs/keyboard-shortcuts.md) — every key binding.
- [docs/remote-monitoring.md](docs/remote-monitoring.md) — SSH authentication,
  ports, aliases, jump hosts, connection reuse, limits.
- [docs/troubleshooting.md](docs/troubleshooting.md) — symptoms and fixes.
- [docs/architecture.md](docs/architecture.md) — modules, data flow, threads,
  invariants, design decisions.
- [docs/ssh-architecture.md](docs/ssh-architecture.md) — remote collector,
  payload format, security review.
- [docs/performance.md](docs/performance.md) — method, results, caveats.
- [docs/release-process.md](docs/release-process.md) — branching, CI, release
  candidates, tagging, maintenance and rollback.
- [docs/roadmap.md](docs/roadmap.md) — planned work and open questions.
- [benchmarks/README.md](benchmarks/README.md) — reproducing the numbers.
- [docs/assets/README.md](docs/assets/README.md) — captures and screenshots.
- [CHANGELOG.md](CHANGELOG.md) — release notes.

## Contributing

Bug reports, fixes and documentation improvements are welcome. Read
[CONTRIBUTING.md](CONTRIBUTING.md) first: it lists the build, lint and test
commands and the ground rules (read-only monitoring, minimal dependencies, no
new features without discussion). Issues can be filed with the templates under
[.github/ISSUE_TEMPLATE](.github/ISSUE_TEMPLATE).

## Licence

MIT — see [LICENSE](LICENSE).
