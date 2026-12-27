# muxito user manual

This manual is for anyone who runs work inside tmux and wants to see what is
going on without attaching to every session. It assumes you are comfortable
with a shell and with tmux, but not necessarily with Rust or with the way
muxito collects its data.

Every command and output shown here was run against muxito 0.2.0. Hostnames,
paths and values in the examples are illustrative.

**Contents**

1. [Installation](#1-installation)
2. [First run](#2-first-run)
3. [Local monitoring from the command line](#3-local-monitoring-from-the-command-line)
4. [Remote monitoring over SSH](#4-remote-monitoring-over-ssh)
5. [Multi-host monitoring](#5-multi-host-monitoring)
6. [The interactive dashboard](#6-the-interactive-dashboard)
7. [Resource accounting](#7-resource-accounting)
8. [Activity indicators and the event timeline](#8-activity-indicators-and-the-event-timeline)
9. [Known limitations](#9-known-limitations)
10. [Troubleshooting](#10-troubleshooting)
11. [Where to read more](#11-where-to-read-more)

Related documents: [installation](installation.md),
[keyboard shortcuts](keyboard-shortcuts.md),
[remote monitoring](remote-monitoring.md),
[troubleshooting](troubleshooting.md).

## 1. Installation

Supported: Linux x86_64 (WSL 2 included), macOS 11+ (Apple Silicon and
Intel) and Windows 10/11 x86_64. Linux and macOS monitor the local machine
and remote Linux hosts; **Windows 0.3.0 monitors remote Linux hosts over
SSH only**. You do **not** need root, a configuration file, a background
service, or — for the normal installation — Rust or Cargo.

Install the prebuilt binary with one command:

```bash
curl -fsSL https://raw.githubusercontent.com/AkshitGupta2002/muxito/main/install.sh | sh
```

The installer detects your platform, downloads the latest release archive,
verifies its SHA-256 checksum, checks that the binary can run on your system
and installs it as `~/.local/bin/muxito`. Use `--version v0.2.0` to pin a
release, `--no-gpu` for the build without NVIDIA/NVML support and `--dir PATH`
to install somewhere else:

```bash
curl -fsSL https://raw.githubusercontent.com/AkshitGupta2002/muxito/main/install.sh \
  | sh -s -- --version v0.2.0 --no-gpu
```

On **Windows** install with PowerShell instead (no administrator rights):

```powershell
irm https://raw.githubusercontent.com/AkshitGupta2002/muxito/main/install.ps1 | iex
```

That installs `muxito.exe` into `%LOCALAPPDATA%\Programs\muxito`; `-Version`,
`-Dir`, `-AddToPath` and `-Help` work like their Unix counterparts. On
Windows run muxito with a remote host, for example
`muxito --host user@server.example.com`; local monitoring is not supported
there and muxito says so if you start it without a host.

Running the same command again updates muxito. To remove it on Unix:
`rm ~/.local/bin/muxito`; on Windows delete `muxito.exe` from the install
directory. If `~/.local/bin` is not on your `PATH`, the installer prints the
line to add to your shell profile; it does not edit the file itself.

**Build from source** (only if you prefer Cargo; Rust 1.85 or newer):

```bash
git clone https://github.com/AkshitGupta2002/muxito.git
cd muxito
cargo build --release            # produces target/release/muxito
cargo install --path . --locked  # installs ~/.cargo/bin/muxito
cargo install --path . --locked --no-default-features   # without NVIDIA/NVML
```

The no-GPU build behaves identically, except that GPU columns show `N/A` and
NVML is never loaded (saving the ~22 MiB of resident memory the driver library
maps into the process).

If `muxito` is not found after a Cargo install, `~/.cargo/bin` is missing from
your `PATH`; see [installation](installation.md#path-troubleshooting). Manual
archive downloads and platform notes are in
[installation.md](installation.md). muxito is not on crates.io or Homebrew.

Check the installation:

```bash
muxito --version     # muxito 0.3.0
muxito --help
```

## 2. First run

Start a workload in tmux if you do not have one, then start muxito:

```bash
tmux new -d -s research 'sleep 600'
tmux new -d -s build 'sh -c "for i in $(seq 1 300); do echo compiling crate $i; sleep 0.3; done"'
muxito
```

The dashboard opens in the terminal, samples immediately and refreshes every
second. `q` or `Ctrl-C` quits and restores the terminal; the monitored sessions
are never touched.

If you have no tmux server running, muxito still opens and shows an empty list
with a note from tmux (`no server running`). Nothing is created for you.

muxito monitors the tmux server that `tmux` itself would talk to for your user.
Use `--socket PATH` (or `-S PATH`) to point it at a different tmux server
socket, for example one started with `tmux -S /tmp/tmux-1000/lab`.

## 3. Local monitoring from the command line

Every subcommand prints a report to stdout and exits; none of them start the
dashboard or attach to a session. One-shot commands take two samples 350 ms
apart so that CPU percentages are real counter differences rather than
averages since process start.

### `muxito list`

The session table shown in the Overview, without the dashboard.

```text
$ muxito list
HOST         SESSION              ID       CPU      RAM     VRAM  PROC PANE   UPTIME ATT   STATE
localhost    backend              $2        0%    18.1M      N/A     3    2       1s no    QUIET
localhost    build                $1        0%     9.7M      N/A     2    1       1s no    QUIET
localhost    research             $0        0%     8.1M      N/A     1    1       1s no    QUIET

3 sessions | CPU as % of one logical core | RAM = summed RSS (summed RSS is an estimate; shared pages may be counted multiple times)
```

- `ID` is the tmux session id (`$0`, `$1`, …). For remote hosts it is shown
  namespaced as `<host>|<id>`; `--json` carries both forms (`id`, `id_raw`).
- `HOST` is the host label; with a single local host it is the machine's
  hostname (truncated in the table when it is long).
- `RAM` is prefixed with `~` when panes of a shared tmux window are counted in
  more than one session.
- `VRAM` is `N/A` when GPU monitoring is disabled, unavailable, or when the
  driver reports no per-process GPU memory for the session.

### `muxito all`

Host summary, tmux workload totals, the session table and the attribution
notes:

```text
$ muxito all
HOST localhost - Ubuntu 24.04.1 LTS - kernel 6.8.0-generic - 8 logical CPUs - tmux 3.6 (socket: /tmp/tmux-1000/default)
HOST CPU 12% - load 0.77 0.49 0.43 - RAM 2.0 GiB used / 6.7 GiB total - SWAP 0 B / 2.0 GiB
GPU: disabled (--no-gpu)

TMUX WORKLOAD: CPU 0% - RAM 36.1M - VRAM 0B - 6 processes / 6 threads - 4 panes in 3 sessions

HOST         SESSION              ID       CPU      RAM     VRAM  PROC PANE   UPTIME ATT   STATE
...

summed RSS is an estimate; shared pages may be counted multiple times; processes outside tmux panes are not counted.
1 process(es) belonged to muxito itself and were excluded from attribution.
102 of 109 processes were not attributable to any pane.
```

The last two lines are the ones to read carefully: they explain why the tmux
workload total can be smaller than what the host is doing (see
[resource accounting](#7-resource-accounting)).

### `muxito session <TARGET>`

One session with its windows, panes and state. `<TARGET>` may be the session
name, the tmux id (`'$1'`, quoted so the shell does not expand it) or the
numeric id (`1`).

```text
$ muxito session research
Session research ($0) on host localhost
  uptime 2s  created 15:07:28Z  attached no  windows 1  panes 1  processes 1  threads 1
  CPU 0%  RAM 8.1M (RSS estimate)  VRAM N/A
  STATE QUIET - low CPU activity, not quiet long enough to be an idle candidate

WINDOWS
  0: tmux (@0) [active] 1 panes

PANES
  PANE  CMD                   CPU      RAM     VRAM  PROC STATE
  %0    sleep                  0%     8.1M      N/A     1 QUIET [active]
```

### `muxito pane <TARGET>`

One pane with its process hierarchy. `<TARGET>` is a tmux pane id (`%2`) or a
bare number (`2`). For a remote pane use the namespaced id from `list --json`
(for example `user@server.example.com:2222|%1`).

```text
$ muxito pane %2
Pane %2 on host localhost - session backend ($2) - window @2
  command sh  pid 249060  size 100x10  path /home/user/project
  CPU 0%  RAM 9.9M (RSS estimate)  VRAM N/A  processes 2  threads 2
  STATE QUIET - low CPU activity, not quiet long enough to be an idle candidate

PROCESSES (2 shown of 2)
  PID     PPID       CPU      RAM  THR     VRAM  NAME
  249064  249060      0%     8.1M    1      N/A    sleep
  249060  249055      0%     1.7M    1      N/A  sh
```

### `muxito tree`

The full session → window → pane → process hierarchy for all sessions:

```text
$ muxito tree
backend ($2) on localhost  cpu 0%  ram 18.1M  vram N/A  state QUIET
  window 0: sh (@2) [active] 2 pane(s)
    pane %2  sh  (pid 249060)  cpu 0%  ram 9.9M  vram N/A  state QUIET  [active]
      root sh  cpu 0%  ram 1.7M  threads 1
        child sleep  cpu 0%  ram 8.1M  threads 1
    pane %3  sleep  (pid 249062)  cpu 0%  ram 8.2M  vram N/A  state QUIET
      root sleep  cpu 0%  ram 8.2M  threads 1
```

### `muxito search <PATTERN>`

Searches the captured output of every pane for a literal, case-insensitive
substring and prints matching lines with their pane and capture-relative line
number. It captures up to `--preview-lines` lines per pane (default 200, capped
at 2000) and prints at most 200 matches.

```text
$ muxito search "connection refused"
Searched 4 pane(s) for "connection refused" (literal, case-insensitive, up to 200 captured lines per pane, 0 unreadable)
backend ($2) on localhost pane %2:2: error: database connection refused
1 match(es) in 4 pane(s)
```

Line numbers are relative to the captured window, not to the program's total
output. On a remote host this runs one `tmux capture-pane` per pane over the
existing SSH connection.

### `--json`

`list`, `all`, `session`, `pane`, `tree` and `search` accept `--json`:

```text
$ muxito list --json | head -40
{
  "host": "localhost",
  "host_key": "local",
  "host_label": "localhost",
  "hosts": [
    { "destination": null, "error": null, "is_remote": false, "key": "local",
      "label": "localhost", "sample_ts_ms": 1798124851200 }
  ],
  "is_remote": false,
  "kind": "list",
  "sample_ts_ms": 1798124851200,
  "sessions": [
    {
      "active_pane": "%2",
      "activity": "QUIET",
      "attached": false,
      "cpu_pct": 0.0,
      "created": 1798124848,
      "host": "localhost",
      "host_key": "local",
      "id": "$2",
      "id_raw": "$2",
      "name": "backend",
      "pane_count": 2,
      "process_count": 3,
      "rss_bytes": 18968576,
      "shared_panes": 0,
      "thread_count": 3,
      "vram_bytes": null,
      "window_count": 1
    }
  ],
  "warnings": []
}
```

`kind` is one of `list`, `snapshot` (`all`, `session`, `pane`), `tree` or
`search`. Unavailable metrics are `null`, never `0`. Timestamps in seconds are
Unix time; `*_ms` fields are milliseconds.

### Other global options

| Option | Effect |
| --- | --- |
| `--socket PATH`, `-S PATH` | Use this tmux server socket instead of the default one (local host only) |
| `--interval MS` | CPU/RAM sampling interval (default 1000) |
| `--topology-interval MS` | tmux topology refresh interval (default 5 × interval) |
| `--gpu-interval MS` | GPU sampling interval (default 2 × interval) |
| `--preview-interval MS` | Selected-pane preview interval in the dashboard (default 500) |
| `--preview-lines LINES` | Scrollback lines captured per preview, 0 = visible screen only (default 200) |
| `--no-gpu` | Disable NVIDIA/NVML monitoring |
| `--json` | Machine-readable output (requires a subcommand) |
| `--active-cpu`, `--idle-cpu`, `--pressure-cpu`, `--pressure-rss-mb`, `--silent-rss-mb` | Activity-indicator thresholds (see [section 8](#8-activity-indicators-and-the-event-timeline)) |
| `--host`, `--hosts`, `--port` | Remote hosts over SSH (see [section 4](#4-remote-monitoring-over-ssh)) |

Exit codes: `0` success, `1` runtime error (invalid value, unknown
session/pane, terminal initialisation failure), `2` command-line usage error
from `clap`. Errors are printed to stderr as `muxito: error: ...`:

```text
$ muxito session nosuch
muxito: error: no session matches 'nosuch'; available: backend ($2) on localhost, build ($1) on localhost, research ($0) on localhost
$ echo $?
1
```

## 4. Remote monitoring over SSH

muxito can include tmux sessions on other Linux machines in the same
dashboard. It does this with your own `ssh` binary: no muxito installation,
agent, daemon, extra port or configuration change is needed on the remote host.

```bash
muxito --host user@server.example.com
muxito --host user@server.example.com --port 2222     # custom port
muxito --host workstation                             # alias from ~/.ssh/config
muxito --host user@server.example.com tree            # any subcommand works
muxito --host user@server.example.com --port 2222 list --json
```

What the remote host needs:

- an SSH server you can reach with your existing configuration and credentials;
- tmux (the default tmux server of the SSH user is monitored);
- Linux `/proc` and a POSIX `sh`;
- for remote GPU metrics, an existing `nvidia-smi` (optional).

What it does not need: muxito, Rust, Python, root, additional ports, or any file
written to disk. The remote side runs only a short read-only script streamed
over SSH stdin plus `tmux capture-pane -p` for previews and `search`.

**Authentication.** muxito runs `ssh` and lets OpenSSH do the talking. Before
the dashboard takes over the screen, one connection is opened per host with
`ControlMaster=yes`; if your key or agent already authenticates, nothing is
asked. If not, OpenSSH prompts on your terminal for a password, a key
passphrase or confirmation of an unknown host key. That authenticated
connection is reused for every sample and preview afterwards (`ControlPath`,
`ControlPersist=300`), so you type a password at most once per host per run.

On Windows there is no `ControlMaster`; muxito keeps one `ssh` process per host
whose stdin/stdout carry its protocol, and hands OpenSSH's prompts to itself
through OpenSSH's `SSH_ASKPASS` hook (`SSH_ASKPASS_REQUIRE=force`): the same
password, passphrase and host-key questions appear on your terminal (echo off)
and only your answer is written to OpenSSH. Keys, `ssh-agent`, passwords and
passphrases work the same way as on Unix.

muxito never reads, stores, prints or passes credentials, and never disables
host-key verification. The SSH connection is closed when muxito exits.

**Ports.** `--host host:port` or `--hosts a,b:2222` set the port per host;
`--port N` sets a default for every remote host that has no explicit port.
Without either, OpenSSH's own configuration (including `Port` in
`~/.ssh/config`) applies, with port 22 as the built-in default.

**Jump hosts, aliases, agent keys.** Because muxito invokes OpenSSH, everything
in your `~/.ssh/config` works unchanged: `Host` aliases, `User`, `Port`,
`IdentityFile`, `ProxyJump`, `Include`, agent forwarding on the client side and
so on. Nothing in `~/.ssh/config` needs to be edited for a one-off host and
port.

Details, failure modes and security notes:
[remote-monitoring.md](remote-monitoring.md).

## 5. Multi-host monitoring

```bash
muxito --hosts localhost,workstation,hpc
muxito --hosts localhost,user@server.example.com:2222
muxito --hosts workstation,hpc --port 2222
muxito --host user@a.example.com --host user@b.example.com   # --host is repeatable
```

- `localhost` (without a port) means the local machine and uses the local
  collector; `--socket` applies to it.
- Every other entry is reached over SSH.
- With more than one host, the dashboard and the text reports show a `HOST`
  column. Session and pane ids from remote hosts are prefixed with the host tag
  (for example `user@server.example.com:2222|$0`), so two hosts can both have a
  `$0` without colliding.
- Each host has its own sampling thread, SSH connection and preview worker,
  with bounded queues. A host that is slow, unreachable or fails to
  authenticate does not stop the others: its row is marked with `!`, the header
  shows a warning, its last known data stays visible and is labelled stale, and
  the remaining hosts keep updating.
- At most 16 hosts are accepted (`muxito: error: too many hosts (17); at most 16
  are supported`).

One-shot commands select sessions and panes by name, by plain tmux id or by the
full namespaced id. With several hosts, use the namespaced id when two hosts
have the same name; a plain target matches the first entry in the table.

```bash
muxito --hosts localhost,workstation list
muxito --host workstation session research
muxito --hosts workstation,hpc pane 'hpc|%3'
```

## 6. The interactive dashboard

`muxito` (with no subcommand) opens a full-screen dashboard. It has a header
that is always visible, three views, a footer with the keys for the current
view, and a one-line message area for transient notes ("preview frozen",
"grid columns: 2", ...).

**Header.** Line 1 shows `MUXITO <version>`, the host (hostname for one host,
`N hosts` for several, or `ssh <destination>` for a single remote host), the
tmux version and socket, the view tabs `[1] Overview [2] Grid [3] Inspect`
(the active one is marked with `*`) and how long ago the last sample was taken
(`sample 0.4s ago`, or `(STALE)` in a warning colour when the newest sample is
older than three sampling intervals). Line 2 summarises the monitored
workload: sessions, panes, tmux processes, threads, and the combined CPU, RAM
and VRAM of all attributed processes. Lines 3 and 4 are host gauges: host CPU
(average per core), RAM, swap, GPU (model, utilization, memory, temperature,
power) and load average; a host error appears here as `! <message>`. On narrow
or short terminals the header collapses to fewer lines and drops detail.

**Footer.** The first line lists the keys that are meaningful in the current
view; while you are typing a filter or a preview search it shows the prompt
(`filter> ...`, `search> ...`) instead. `?` opens the help overlay, which
repeats the key map, the activity thresholds and the accounting notes.

**Refreshing.** The screen is redrawn when the data or the selection changes,
at most every ~60 ms, plus one idle redraw per second to keep the sample-age
label current. There is no animation.

### 6.1 Overview (`1`)

```text
[1] *Overview  [2] Grid  [3] Inspect
 SESSIONS 1-3 of 3 (3 total) · sort CPU ↓ · filter - · pinned 0
 SESSION        ID   CPU      RAM     VRAM  PROC PANE   UPTIME ATT   STATE
 build          $1    0%     9.7M      N/A     2    1       1s no    QUIET
 backend        $2    0%    18.1M      N/A     3    2       1s no    QUIET
 research       $0    0%     8.1M      N/A     1    1       1s no    QUIET
 PREVIEW research · %0 · sleep · 0% · QUIET · 0.4s
```

- The table lists every session (filtered and sorted), one row per session:
  name, tmux id, CPU, RAM (summed RSS; `~` marks shared windows), VRAM, process
  count, pane count, uptime, attached (`yes`/`no`) and the activity label.
  With more than one host the table starts with a `HOST` column.
- `Up`/`Down` (or `k`/`j`) move the selection; the selection is remembered by
  session id, so it survives refreshes, re-sorting and re-filtering, and a
  session that disappears simply drops out.
- `Enter` or `3` opens the Session Inspector for the selected session.
- Below the table, the selected session's active pane is previewed continuously
  (title: session, pane id, command, CPU, activity, age or `frozen`).
- `Space` freezes/resumes that preview, `z` expands it to the whole body, and
  `Esc` collapses it again.

### 6.2 Live Grid (`2`)

Each card is one session: name, CPU, RAM, VRAM, activity label, process/pane
counts, a preview of its active pane and how old that preview is. Cards are
laid out in a grid whose size follows the terminal (`[` and `]` force 1–4
columns); `PgUp`/`PgDn` page through them and the footer shows `page X/Y` when
there is more than one page.

- If no session is pinned, the grid shows all (filtered, sorted) sessions.
- `p` pins or unpins the selected session; once anything is pinned, the grid
  shows only pinned sessions (`p` again removes it). Up to 16 sessions can be
  pinned, and pins are remembered by session id across refreshes and sorting.
- Arrow keys (or `h`/`j`/`k`/`l`) select a card, `Enter` opens it in the
  Inspector, `Space` freezes its preview.
- Previews of visible cards are refreshed on a slower cadence than the selected
  pane (one per ~1.5 s, at most three captures in flight); cards that are
  scrolled out of view are not captured, and their metrics are reused until
  they are visible again.

### 6.3 Session Inspector (`3`, or `Enter` from a list)

The Inspector is about one session and is composed of panels:

- **SESSION <name> (<id>)** — creation time and uptime, attached state, CPU,
  RAM, VRAM, pane/window/process/thread counts and the activity label with the
  sentence explaining the heuristic behind it. For remote sessions the host is
  shown in the panel title.
- **WINDOWS / PANES** — the session's windows and their panes with command,
  CPU, RAM, VRAM and state. The active pane is marked.
- **PROCESS HIERARCHY** — the selected pane's process tree (root and
  descendants) with per-process CPU, RAM, threads and VRAM.
- **PANE PREVIEW** — the captured screen of the selected pane (see below).
- **HISTORY / TIMELINE** — bounded history as text sparklines (`CPU`, `RAM`
  and `VRAM` where available; 120 samples, one per second) followed by the
  observed events for this session, newest first.

Moving around inside the Inspector never attaches to the tmux session:

- `Up`/`Down` (or `k`/`j`) select a pane of the current window;
  `PgUp`/`PgDn` jump eight panes.
- `Left`/`Right` (or `h`/`l`) switch to the previous/next window of the
  session.
- `Space` freezes the preview, `z` expands it to the full body, `Esc` returns
  to the previous view.
- `/` searches inside the captured preview: the title shows `search "<text>":
  N match(es)` and matching lines are highlighted; `Enter` keeps the search,
  `Esc` cancels it. This is a literal, case-insensitive substring search on the
  captured lines — there are no regular expressions anywhere in muxito.

### 6.4 Sorting

`c`, `m`, `g` and `n` sort the Overview and the Grid by CPU, RAM, VRAM or
session name; pressing the same key again reverses the order. The active sort
and direction are shown in the table title (`sort CPU ↓`). Sessions whose
metric is unavailable sort last in ascending order, so unknown values never
look like the smallest ones. The selection follows its session, not its row.

### 6.5 Filtering

`/` opens a one-line filter (in the Overview and the Grid) or the preview
search (in the Inspector). In list views the filter is a case-insensitive
substring match against session name and id: type, `Enter` to apply, `Esc` to
cancel the edit. The applied filter is shown in the table title (`filter
build`) and the footer shows `filter> ...` while you type; pressing `Esc` once
more on the Overview clears it. The Grid applies the same filter to its cards.

### 6.6 Pinning sessions

`p` pins or unpins the selected session. Pinned sessions keep the Live Grid
populated with exactly the sessions you care about, even when the list order
changes; the Overview title shows how many sessions are pinned.

### 6.7 Freezing, expanding and freshness

`Space` freezes the preview of the selected pane: the captured lines stay on
screen while the metrics keep updating, and the panel title gains `FROZEN`.
`z` expands the preview to the full body of the Overview or Inspector (`Esc`
collapses it). Previews carry their age in the panel title (`0.4s`, `12s
(stale)`, `no capture yet`), so an old capture is never mistaken for a live
one. If a capture fails (the pane vanished, tmux is gone), the last lines stay
visible with their age and the pane's state shows `N/A`.

### 6.8 Host connection status and stale data

With several hosts the header shows `N hosts`, the tables and the Inspector
carry a host label, and a host that cannot be sampled shows up as `! <error>`
in the header and with `!` next to its sessions in the table. Its last good
data stays on screen and is aged like any other sample — when the newest
sample is older than three sampling intervals the header says `(STALE)`.
Other hosts are unaffected: each has its own thread and connection.

## 7. Resource accounting

tmux reports no resource usage, so muxito derives everything from Linux `/proc`
and from tmux metadata.

**One cycle** (default every 1 s; `--interval`):

1. One shared process snapshot: every numeric `/proc/<pid>/stat` is read once.
   Processes that vanish or cannot be read are skipped; a partial snapshot is
   preferred over a failed cycle.
2. One read of `/proc/stat` (aggregate and per core), `/proc/meminfo` and
   `/proc/loadavg`.
3. tmux topology (sessions, window links, panes with `#{pane_pid}`) comes from
   a cache refreshed on its own interval (default 5 s); GPU data likewise
   (default 2 s).
4. Each process is walked up its parent chain until it reaches a pane root PID.
   The **nearest** pane root wins, so a process belongs to exactly one pane,
   nested tmux servers behave sensibly (an inner pane wins over the pane that
   started it) and combined totals never count a PID twice.
5. Metrics are aggregated per pane, per session and in total.

**CPU**

- Unit: percent of **one logical core**. A process using two cores shows
  `200 %`; session and combined values are sums over their processes.
- Computed from counter differences (`utime + stime`) divided by the *actual*
  elapsed wall time between samples and by `sysconf(_SC_CLK_TCK)`.
- Host CPU is the busy fraction from `/proc/stat`; the dashboard shows the
  average per core (busy divided by core count) next to the core count.
- A process seen for the first time — or with a different `starttime`, which
  means the PID was reused — has *unknown* CPU for that cycle. It is left out
  of the sum instead of being counted as `0 %`. A pane whose processes all lack
  a baseline shows `N/A`.

**Memory**

- Memory is **summed RSS** (`rss` pages × page size). RSS is an estimate:
  shared pages (libraries, shared memory, forked processes) can be counted
  more than once, so totals can exceed the real footprint. PSS is deliberately
  not read every cycle because it requires walking every page mapping.
- Sessions that share a tmux window show `~` in front of RAM (and a note in
  the Inspector) because they include the same panes as another session.
- Host RAM uses `MemTotal` / `MemAvailable` from `/proc/meminfo`.

**Unavailable versus zero**

- `N/A` (JSON `null`) means *unknown*: the pane has no root PID (dead pane),
  the root PID is missing from the last snapshot (the process exited mid-cycle),
  GPU data is unavailable, or no CPU baseline exists yet.
- `0 %` / `0B` means the metric was measured and is zero.

**Exclusions and attribution limits**

- muxito excludes itself and the subprocesses it spawns (the `tmux
  capture-pane` calls of the preview worker) from attribution. `muxito all`
  reports how many processes were excluded.
- Processes that reparent to init (double-forked daemons), detach into their
  own session, or belong to other users are **not** attributed. `muxito all`
  counts them as not attributable. They still use the host's resources, which
  is why the tmux workload total can be lower than host usage.
- The tmux server process itself is not attributed to a pane or session.
- Shared tmux windows (linked into several sessions, for example grouped
  sessions) contribute their panes to each of those sessions; the combined
  total counts them once.
- PID reuse is detected by comparing the `starttime` field between samples; a
  reused PID starts from a fresh baseline.
- A background job started from a pane shell stays attributed as long as its
  parent chain reaches the pane root.

**GPU**

- Device-wide data (model, utilization, memory, temperature, power) comes from
  NVML. `--no-gpu` disables it, as does building without the `gpu` feature.
- Per-process and per-session figures are **VRAM only**: the driver's per-process
  GPU memory, summed over the attributed processes. Device-wide GPU utilization
  is never split between sessions, and per-process GPU compute utilization is
  not displayed (the driver does not expose it portably).
- A session shows `N/A` for VRAM when GPU monitoring is off, no GPU is present,
  the driver reports no per-process memory (common under WSL), or the session's
  processes hold no GPU memory that the driver attributes to them.
- Remote hosts use their own `nvidia-smi` (`--query-gpu`,
  `--query-compute-apps`/`--query-graphics-apps`); `[N/A]` fields become `N/A`.

**Terminal previews**

- `tmux capture-pane -p [-J] -t <pane> -S -<lines>` is read-only and returns
  plain text (no `-e`, so tmux emits no colour escapes). muxito sanitizes it
  again: ANSI/VT escape sequences (CSI, OSC, short escapes) are stripped,
  control characters removed, `\r` handled with terminal overwrite semantics,
  tabs expanded, lines trimmed and bounded (240 characters per line,
  `--preview-lines` lines in total, at most 2000 scrollback lines requested).
- A preview is a *bounded capture of the visible screen plus scrollback*. It is
  **not** an application log, and muxito never presents it as one.
- Captured output is never written to disk.

**History and events**

- For each session the last 120 samples (CPU, RAM, VRAM) are kept in memory for
  the sparklines; the global event timeline keeps at most 512 events.
- Events are stamped with the time muxito *observed* something (shown in UTC
  with a `Z` suffix), not the time a change "really" happened. Repeated
  identical events for a session are deduplicated within a 10 s window.
- Output-change and error events can only be produced for panes whose preview
  is being captured (the selected pane and visible grid cards). Hidden panes
  are not captured by default.
- Events next to each other in the timeline are observations, not causation: a
  CPU drop following an error line is displayed as two events, never as a
  diagnosis.

## 8. Activity indicators and the event timeline

Every session, pane and card carries one label. The labels are deterministic
heuristics over observed signals, with thresholds you can change on the command
line. Precedence, highest first:

| Label | Rule (default thresholds) |
| --- | --- |
| `N/A` | No usable CPU or memory metrics for the pane or session |
| `POSS.ERROR` | An error-like line was observed in captured output within the last 15 s |
| `PRESSURE` | Session CPU ≥ 200 % of one core, or summed RSS ≥ 4 GiB |
| `SILENT HOLDER` | Summed RSS ≥ 1 GiB while CPU < 2 % |
| `ACTIVE` | CPU ≥ 5 % of one core, or captured output changed within the last 10 s |
| `QUIET` | CPU ≥ 2 % (below the active threshold), or not quiet long enough to be an idle candidate |
| `IDLE?` | CPU < 2 % and captured output unchanged for at least 60 s |

Threshold options: `--active-cpu`, `--idle-cpu`, `--pressure-cpu` (percent of
one core), `--pressure-rss-mb`, `--silent-rss-mb` (MiB of summed RSS). The
indicators work with whatever data is available: a session that has never been
previewed is classified on CPU and memory only, and a pane with neither shows
`N/A`.

What these labels do and do not mean:

- `IDLE?` is deliberately a *candidate*. muxito never claims that a workload is
  stalled, finished or failed because its output stopped changing — a program
  may compute silently for hours.
- `POSS.ERROR` is a literal string match on captured lines, case-insensitive:
  the list includes phrases such as `traceback (most recent call last)`,
  `segmentation fault`, `panic:`, `killed`, `out of memory`,
  `permission denied`, `command not found`, `error:`, `failed to `,
  `exception`. Lines that negate the match (`0 error`, `no error`, `error-free`,
  `error rate`, ...) are ignored, and lines longer than 400 bytes are skipped.
  It is neither a parser nor a diagnostic.
- One-shot CLI reports classify on CPU and RSS only, because they do not
  capture terminal output; they never show `POSS.ERROR` or `IDLE?`.

**Event timeline.** In the Inspector, the `HISTORY / TIMELINE` panel shows the
recent events for that session, newest first, each with the UTC time it was
observed, a short category and a message. Categories are `session observed`,
`session gone`, `cpu up`, `cpu down`, `vram up`, `vram down`,
`memory pressure`, `memory pressure ended`, `silent holder`,
`silent holder ended`, `terminal output changed` and
`possible error observed`. Lines look like this:

```text
 09:58:02 session observed   session observed (2 pane(s))
 10:01:00 cpu up             CPU increased to 184% of one core
 10:02:15 terminal output changed  terminal output changed
 10:03:21 vram up            GPU memory increased to 4.8 GiB
 10:04:30 possible error observed  possible error pattern observed: error: ...
 10:04:31 cpu down           CPU decreased to 2% of one core
```

The timeline exists only in memory, is bounded, and is not a log file.

## 9. Known limitations

- **Linux only**, including WSL 2. macOS and BSD are not supported: muxito
  reads `/proc` and uses Linux tmux.
- **RSS is an estimate** and shared pages can be counted more than once.
  Processes outside tmux panes (daemons, other users, the tmux server) are not
  attributed to any session.
- **GPU coverage is NVIDIA only.** Per-session numbers are VRAM only;
  device-wide utilization is never attributed per session. Loading NVML adds
  roughly 22 MiB of resident memory to the process. Per-process GPU memory can
  be missing under WSL, and GPU metrics are unavailable on machines without an
  NVIDIA driver. `--no-gpu` avoids all of that.
- **Previews and output signals depend on what is being previewed**: the
  selected pane and the visible grid cards. Hidden panes are not captured.
- **Heuristics can be wrong** (see section 8).
- **Remote monitoring**: the remote collection targets the default tmux server
  of the SSH user; a per-host remote tmux socket is not configurable yet.
  Interactive authentication happens when muxito starts; if a connection is
  lost later and your key or agent cannot re-authenticate, that host shows `!`
  with an error until muxito is restarted. Remote payloads are capped at 8 MiB,
  100,000 records and 64 GPUs.
- **Timestamps** in the timeline and session creation times are UTC.
- **One-shot CPU** uses a fixed 350 ms gap between its two samples, so very
  short spikes can be missed or averaged out.
- **Terminal:** at most 4 grid columns and 4 grid rows, 32 cached previews and
  at most 3 concurrent `capture-pane` calls. Terminals smaller than about
  90×22 columns switch to a compact layout that drops columns and detail. Only
  basic ANSI colours are used; `NO_COLOR` and 24-bit colour are not treated
  specially, and there is no mouse support.
- **No configuration file, saved layout or session list**: muxito is
  deliberately stateless.

## 10. Troubleshooting

Common problems and their fixes are collected in
[troubleshooting.md](troubleshooting.md): `muxito: command not found`, tmux
missing or not running, no sessions appearing, SSH authentication or host-key
problems, custom ports, remote timeouts and stale metrics, missing GPU data,
WSL specifics, terminal size issues, and what `N/A` means in each column.

## 11. Where to read more

- [installation.md](installation.md) — prerequisites, building, installing,
  PATH, updating, uninstalling.
- [keyboard-shortcuts.md](keyboard-shortcuts.md) — the complete key reference.
- [remote-monitoring.md](remote-monitoring.md) — SSH details, ports, jump
  hosts, connection reuse, remote prerequisites and troubleshooting.
- [troubleshooting.md](troubleshooting.md) — symptom-to-fix table.
- [architecture.md](architecture.md) — how the program is put together.
- [ssh-architecture.md](ssh-architecture.md) — the remote collector and payload.
- [performance.md](performance.md) — what was measured, how, and what was not.
- [roadmap.md](roadmap.md) — planned work and open questions.
