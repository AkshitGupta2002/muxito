# Agentless SSH architecture

Status: **implemented.** The remote collector lives in `src/collector/ssh.rs`,
the payload parser in `src/collector/payload.rs`, the CLI options in
`src/cli.rs` (`--host`, `--hosts`, `--port`), the multi-host merge in
`src/model.rs` (`merge_snapshots`) and the end-to-end tests in
`tests/ssh_integration.rs` (fake `ssh` shim, no network). This document records
the mandatory constraints, the design as built, and the deviations from the
original plan (section 11). No networking crate was added: OpenSSH is invoked
as a subprocess.

## 1. Goals and hard constraints

Muxito is a **locally installed client**. It monitors remote Linux machines
over SSH **without installing or persisting anything on them**.

Remote prerequisites are limited to what an existing Linux machine already has:

- a working SSH server and the user's existing SSH configuration/agent;
- tmux;
- the Linux `/proc` filesystem;
- standard POSIX shell utilities (`sh`, optionally `getconf`);
- optionally an existing `nvidia-smi` for GPU metrics.

Explicitly **not** required on the remote host: a muxito binary, any agent or
daemon, Rust/Cargo, Python, root privileges, extra network ports, persistent
files or scripts, or any change to system configuration.

Additional hard rules:

- Use **native OpenSSH** (`ssh`). Respect `~/.ssh/config`, aliases, identity
  files, `ssh-agent`, and jump hosts (`ProxyJump`).
- **Host-key verification stays on.** Muxito never passes
  `StrictHostKeyChecking=no` or similar.
- Remote work is **batched, bounded, read-only**.
- An **ephemeral script streamed through stdin** is allowed; nothing is written
  to the remote filesystem.
- Remote monitoring must not change local behaviour: localhost monitoring (the
  `LocalCollector`) remains the default and stays dependency free.

## 2. Operating model

```text
muxito --host workstation             # one remote host (ssh config alias)
muxito --host user@hostname            # explicit user/host
muxito --hosts localhost,workstation,hpc
muxito --hosts hpc                     # one remote host via the plural form
```

- `localhost` in `--hosts` means the **local machine** and is served by
  `LocalCollector` (no SSH loopback, no sshd requirement).
- Any other entry is a remote host handled by `SshCollector`.
- Bounded host count (16, the `MAX_HOSTS` constant), rejected with a clear
  error above the limit.
- Per-host sampling intervals are independent: the existing `--interval`,
  `--topology-interval`, `--gpu-interval` and `--preview-interval` apply per
  host, and each collector owns its own timers. An optional per-host override
  (for example per-host `--interval`) can be added later without changing
  the model.
- All hosts share the same `Snapshot`-based state and rendering path (section
  6), so the overview grid, inspector, activity indicators, history and event
  timeline work identically for local and remote sessions.

## 3. Per-host collection cycle (batched, bounded, read-only)

Each host has **one** collector thread. One cycle performs **one SSH round
trip** that returns everything needed for that cycle:

1. The client builds a small POSIX `sh` script (embedded in the binary as a
   `&'static str`) and streams it to the remote shell:

   ```text
   ssh <user@host> sh -s -- <mode-flags>
   ```

   The script is passed on **stdin**, executed by `sh -s` (reads the script
   from stdin, arguments from `--`), and never touches the remote filesystem.
2. `mode-flags` are fixed tokens decided by the client's scheduling:
   `+topo` when the topology interval is due, `+gpu` when the GPU interval is
   due, `+all` for the first cycle. No untrusted data is ever interpolated into
   the script or command line.
3. The script emits a single delimited plain-text payload (below) on stdout.
4. The client parses the payload into the same raw structures the local
   collector produces (`ProcInfo`, `Topology`, host counters, GPU records),
   runs the **existing engine** (attribution, aggregation, activity) locally,
   and publishes a `Snapshot` for that host.

Cycles are idempotent and stateless on the remote side: the client keeps the
previous sample (for CPU deltas) and the cached topology, exactly like
`LocalCollector` does today. If a host cannot be reached, the cycle fails and
is retried with backoff (section 7).

### 3.1 Payload format

A line-oriented format keeps parsing allocation-light and debuggable:

```text
#muxito-payload 1
#host <hostname>
#tmux <version>\t<socket-label-or-default>
#clk <CLK_TCK>\t<pagesize>
#now <unix_ms>
#tick <ts_ms>\t<agg_total>\t<agg_idle>\t<cpu0_total>\t<cpu0_idle>\t...
#mem <MemTotal_kb>\t<MemAvailable_kb>\t<SwapTotal_kb>\t<SwapFree_kb>
#load <l1>\t<l5>\t<l15>
#session <session_id>\t<name>\t<created>\t<attached>
#window <window_id>\t<session_id>\t<index>\t<name>\t<active>\t<pane_count>
#pane <pane_id>\t<window_id>\t<session_id>\t<index>\t<pid>\t<command>\t<path>\t<active>\t<w>\t<h>\t<in_mode>\t<dead>\t<title>
#proc <pid>\t<ppid>\t<starttime>\t<state>\t<utime>\t<stime>\t<threads>\t<rss_pages>\t<comm>
#gpu-dev <index>\t<name>\t<util%>\t<mem_used_MiB>\t<mem_total_MiB>\t<temp_C>\t<power_W>
#gpu-proc <pid>\t<used_mem_MiB>
#warn <code>
#end
```

Rules:

- Fields are separated by TAB; `comm`, `command`, `title` and `name` may
  contain spaces and parentheses (the parser splits on TAB only, like the
  unit-separator formats used for local tmux calls).
- Missing sections mean "unavailable" for that cycle (e.g. no `#gpu-*` lines
  when `+gpu` was not requested or `nvidia-smi` is absent).
- The client caps the payload (default **8 MiB**) and the number of records per
  section (processes: 50,000; panes: 5,000; sessions: 1,000). Exceeding a cap
  kills the SSH child, keeps the previous snapshot and marks the host stale
  with an explicit error.
- `#proc` lines are the only large section (≈ 80 bytes × process count;
  ~1,000 processes ≈ 80 KB). Everything else is proportional to panes
  (≈ 200 bytes × 150 ≈ 30 KB).

### 3.2 What the remote script does

All commands are read-only and ordered so a missing tool degrades to "no
data" instead of failing the cycle:

1. `tmux -V` (cheap; also confirms tmux availability). On the first cycle or
   when `+topo`: the same three `list-*` format strings the local client uses.
   If `tmux` is missing, emit no topology plus `#warn tmux-not-found`.
2. `/proc/stat`, `/proc/meminfo`, `/proc/loadavg` via plain `read` loops (no
   `awk` required; `awk` may be used when present, purely as an
   optimisation).
3. One `/proc` scan using shell builtins only:
   `for d in /proc/[0-9]*; do IFS= read -r line < "$d/stat" || continue; ...`
   with the `comm` field extracted around the **last** `)` using parameter
   expansion (`rest="${line##*) }"; comm="${line#*(}"; comm="${comm%%)*}"`).
   No fork per process; comm containing spaces and parentheses is handled
   identically to the local parser.
4. If `+gpu`: `nvidia-smi --query-gpu=... --format=csv,noheader,nounits` and
   `nvidia-smi --query-compute-apps=...` (plus graphics apps where supported),
   guarded by `command -v nvidia-smi >/dev/null 2>&1`. Device-wide utilisation
   is reported only as device-wide; per-process data is GPU memory only; every
   field stays optional.

The script uses only POSIX shell features (`read`, `case`, `[ ]`, parameter
expansion, `$(( ))`). `getconf` is optional: the first cycle reports `#clk`
and later cycles reuse it. No bashisms, no Python, no `jq`.

### 3.3 Preview collection

Previews are **not** part of the batched cycle (they can be large and are only
needed for a few panes):

- Requests come from the same scheduling logic as today
  (`App::wanted_previews`): selected pane in overview/inspector, visible grid
  cards, pinned sessions. Hidden panes are never captured.
- One extra multiplexed `ssh` invocation per request:
  `ssh <host> tmux capture-pane -p -J -t <pane> -S -<lines>` — plus the same
  local sanitization (`sanitize::sanitize_text`) and greedy line/byte caps.
- Pane identifiers are validated against `^%[0-9]+$` before use and passed as
  a separate argv element (`exec` without a shell) so no shell interpolation
  happens. `--` is used before the target.
- Per host at most **2** preview requests in flight, skipped entirely when the
  host is disconnected/stale; timeouts (section 4) apply to every invocation.
- Because previews reuse the multiplexed SSH connection, no new TCP/SSH
  handshake happens per capture.

## 4. Connection management with OpenSSH

The client spawns `ssh` directly with `Command` (no shell) and only these
options, so user configuration in `~/.ssh/config` still applies:

```text
ssh -T -o BatchMode=yes
    -o ConnectTimeout=5
    -o ServerAliveInterval=5 -o ServerAliveCountMax=2
    -o ControlMaster=auto -o ControlPath=<runtime>/%C -o ControlPersist=60
    <destination> <command...>
```

- `BatchMode=yes` guarantees that a host requiring an interactive password or
  key-passphrase prompt fails fast with a clear message instead of hanging the
  dashboard. Authentication relies on the user's existing keys/agent/config.
- `StrictHostKeyChecking` is **never overridden**; unknown host keys cause a
  normal failure that is reported per host.
- Aliases, per-host users/ports, `IdentityFile`, `ProxyCommand`, `ProxyJump`
  and `Include` all continue to work because `ssh` itself evaluates them.
- **Multiplexing** (`ControlMaster=auto`, `ControlPersist=60`) keeps one
  connection per host for all cycles and previews. The control socket path is
  per-user and per-run: `$XDG_RUNTIME_DIR/muxito-<uid>/%C` (fallback
  `/tmp/muxito-<uid>/%C` with `0700`), created by muxito and removed on exit.
- **Timeouts**: connect 5 s; whole cycle `min(interval * 3, 10 s)`; preview
  `max(preview_interval * 4, 2 s)` and at most 5 s. Every child runs in its own
  process group; on timeout or shutdown the group is terminated (SIGTERM, then
  SIGKILL after 500 ms). stdout/stderr are read with hard byte caps so a
  misbehaving remote side cannot exhaust local memory.
- **Cleanup on exit**: muxito terminates its own `ssh` children and closes the
  control sockets it created (`ssh -O exit -o ControlPath=... <host>`); it
  never touches other SSH sessions, the remote tmux server or remote panes.

## 5. Identity and multi-host state

Today `Snapshot` describes one host + one tmux server. For several hosts the
state becomes:

```text
HostId   = canonical destination string ("workstation", "user@host") + first-seen hostname
ServerId = tmux socket label reported by the host ("default" or a path)
SessionKey = (HostId, session_id)      PaneKey = (HostId, pane_id)
ProcKey    = (HostId, pid, starttime)
```

- Session ids (`$1`), pane ids (`%2`) and PIDs are **only** unique per
  host/server; nothing may key on them alone.
- `Snapshot` gains `host_id`, `server_id`, a `HostHealth` (ok / stale / error
  with message, last success time), and per-section freshness
  (`topology_age_ms`, `gpu_age_ms`, `metrics_age_ms`). Unavailable sections and
  fields stay `None`, never `0`.
- The engine (`attribution`, `aggregation`, `activity`, `history`,
  `EventLog`) is host-agnostic and already operates on a single snapshot; it
  runs once per host unchanged. History/event keys become `SessionKey`s.
- UI: the overview table gains a `HOST` column (hidden when only one host is
  monitored); the grid and inspector show the host in titles; disconnected or
  stale hosts are clearly labelled and keep showing their last snapshot with
  an age indicator instead of disappearing.

## 6. Scheduling, concurrency and failure isolation

- One `Collector` instance and one OS thread per host (local host included),
  each publishing `Snapshot`s over a `sync_channel(1)` (latest wins). Remote
  sampling intervals are owned by the host's collector and are therefore
  independent per host.
- The UI thread only reads the latest snapshot per host; it never performs SSH
  I/O and never blocks on a slow host. Key input and redraws stay responsive
  while a host is connecting or timing out.
- **Failure isolation**: a host error (auth failure, timeout, malformed
  payload, missing tmux) only affects that host's state: its snapshot is kept
  and marked stale with the error, the overview row/card shows
  `STALE`/`ERROR (reason)`, and other hosts continue unaffected.
- **Backoff**: after a failure the host is retried with exponential backoff
  (2 s, 4 s, 8 s, capped at 60 s) instead of hammering a dead connection; a
  successful cycle resets the backoff. `r` forces one immediate retry for all
  hosts.
- **Staleness labels** reuse the existing header/preview age mechanics
  (`sample Xs ago`, `(STALE)`, `(stale)`), extended per host: a host whose
  last successful cycle is older than `3 × interval` is shown as stale in the
  overview row/card and header.
- Hosts are never removed implicitly: a disconnected host keeps its last data
  (clearly aged) so sessions do not silently vanish from the table.
- Shutdown sets the stop flag for every host collector, joins them, terminates
  remaining `ssh` process groups and closes the control sockets muxito created.

## 7. GPU metrics via existing `nvidia-smi`

When `+gpu` is due the remote script runs, guarded by `command -v nvidia-smi`:

```text
nvidia-smi --query-gpu=index,name,utilization.gpu,memory.used,memory.total,temperature.gpu,power.draw \
           --format=csv,noheader,nounits
nvidia-smi --query-compute-apps=pid,used_memory --format=csv,noheader,nounits
nvidia-smi --query-graphics-apps=pid,used_memory --format=csv,noheader,nounits   # if supported
```

- `noheader,nounits` avoids unit parsing; `nvidia-smi` prints `[N/A]` for
  unsupported fields, which map to `None` (never `0`).
- Device-wide utilisation is only ever shown per device. Per-process data is
  aggregate GPU memory per PID across devices (same rule as the local NVML
  path); no per-process compute utilisation is claimed.
- If `nvidia-smi` is absent, unsupported on the host, or fails, the payload
  simply has no `#gpu-*` sections and the UI shows `N/A` — CPU/RAM/tmux
  monitoring is unaffected.
- No repeated `nvidia-smi` calls: it only runs on GPU sampling cycles
  (default every `2 × interval`), never per pane and never during previews.

## 8. Security review of the design

| Concern | Mitigation |
| --- | --- |
| Credentials | Never stored, read or prompted for. Authentication is whatever OpenSSH is already configured with (keys, agent, config). `BatchMode=yes` prevents silent password prompts. |
| Host-key verification | Never disabled or overridden. Known-hosts handling stays entirely with `ssh`. |
| Command injection | No shell on the local side (`Command::new("ssh")`, argv array). Remote side receives an embedded `&'static str` script on stdin; the only variable data crossing into remote commands are pane ids validated against `^%[0-9]+$` and integer args, passed as separate argv elements. |
| Remote persistence | Script is streamed on stdin to `sh -s`; no files, no `~/.muxito`, no cron, no systemd units, no config edits. |
| Extra network exposure | No new ports, no listeners; outbound `ssh` to the user's existing SSH endpoints only. |
| Untrusted output | Remote payload and pane previews are parsed with fixed limits and sanitized before display; terminal escape sequences cannot reach the dashboard. |
| Resource abuse | Output byte caps, per-section record caps, timeouts, process-group kills, at most 2 previews in flight per host, one batched metrics call per cycle, bounded retries with backoff. |
| Blast radius on exit | Only muxito's own `ssh` children and its own control sockets are terminated; the remote tmux server and workloads are never touched. |
| Read-only guarantee | Same read-only tmux commands as local (`list-*`, `capture-pane -p`, `-V`); `/proc` reads; `nvidia-smi` queries. |

## 9. Performance budget

- **One** multiplexed SSH round trip per host per cycle carries the whole
  metrics batch; topology and GPU sections piggyback on that same call when
  their timers are due. Previews are the only additional calls and are capped.
- Cost model per cycle per host ≈ SSH round-trip latency + remote shell/proc
  parsing (~1–3 ms per 1,000 processes) + the local engine cost already
  measured (0.15 ms at 316 processes … 11.9 ms at 12,601 processes).
- 50 tmux sessions across, say, 3 hosts: 3 round trips per cycle, each
  independent; a 300 ms WAN host costs its own thread, not the UI.
- Default intervals (1 s metrics, 5 s topology, 2 s GPU, 0.5–1.5 s previews)
  are reused unchanged and configured per host.

## 10. Testing strategy

- **No real network in tests.** A fake `ssh` executable placed first in `PATH`
  by the test harness:
  - runs the streamed script with the local `/bin/sh` against a fixture
    directory (instead of `/proc`) or against this machine for smoke tests;
  - records argv/stdin so tests can assert batching (one call per cycle, flags
    `+topo`/`+gpu`), option hygiene (no `StrictHostKeyChecking=no`, presence of
    `BatchMode=yes`), and pane-id validation;
  - can simulate failures (exit codes, hangs for timeout tests, oversized
    output for cap tests, garbage payloads).
- Golden payload fixtures for the parser: normal payload, missing sections,
  `[N/A]` GPU fields, comms with spaces/parentheses, truncated `#end`.
- Engine reuse tests: feed parsed remote structures into the existing
  `attribute`/`aggregate` functions and compare against the same expectations
  used locally.
- Multi-host state tests: independent refresh of two fake hosts, one host
  failing while the other succeeds, staleness labels, selection stability
  keyed by `(HostId, session_id)`.
- Shutdown test: fake ssh children sleeping are killed and control sockets
  removed; no orphan processes left.

## 11. Implementation status and deviations from the original plan

What was built, and where the implementation differs from the design above:

- `src/collector/ssh.rs` — `SshTarget` (destination, optional port, unique
  tag, hashed `ControlPath`), `ensure_master` (interactive master setup before
  the dashboard starts, `ControlMaster=yes`, `ControlPersist=300`,
  `ConnectTimeout=10`), `close_master` (`-O exit`), `run_cycle` (streams
  `REMOTE_SCRIPT` via `ssh <args> <dest> sh -s -- <flags>` with
  `BatchMode=yes`, size caps and a timeout), `capture_pane`
  (`tmux capture-pane -p -J -t %N -S -N` with `%N` validation), and
  `SshCollector` (per-host sampling, backoff, error snapshots that keep the
  last good data).
- `src/collector/payload.rs` — parser for the TAB-delimited payload
  (`#session`, `#window`, `#pane`, `#proc`, `#cpuagg`, `#cpucore`, `#mem`,
  `#load`, `#gpudev`, `#gpuproc`, `#warn`, `#end`), with record/size caps and
  `[N/A]` → `None` handling. The remote script is embedded as `REMOTE_SCRIPT`
  in `ssh.rs` rather than a separate module; `+all` is accepted but the client
  sends `+topo`/`+gpu` individually.
- Identity: `Snapshot` gained `host_key`, `host_label`, `is_remote` and a
  `hosts: Vec<HostEntry>` list (key, label, destination, error, sample time,
  remote flag). Sessions and panes carry `host_key`/`host_label`. Remote tmux
  ids are namespaced `<host tag>|<tmux id>` and `display_id()` strips the
  prefix for display, so selection, pins, history, events and preview caches
  stay keyed by globally unique id strings without changing their map types.
  `merge_snapshots()` concatenates sessions/panes/windows and sums totals;
  GPU devices get a `<host label>: ` prefix.
- `Collector` kept its single-method shape (`sample()`); a host collector
  returns a `Snapshot` whose `HostEntry.error` carries failures. `capabilities()`
  and a separate `PreviewSource` trait were not needed: the preview worker
  takes a small `PreviewBackend` enum (`Local(TmuxClient)` / `Ssh(SshTarget)`).
- `App` holds one `HostLink` per host (snapshot receiver, refresh flag,
  preview sender) plus the latest per-host snapshot; `poll_hosts()` drains
  them into `merge_snapshots()`. Each host has one collector thread (bounded
  channel capacity 1) and one preview worker (capacity 2); requests are routed
  by `PaneStats::host_key`, with at most 3 preview requests in flight overall.
- `--max-hosts` was not added as a flag; the limit is `MAX_HOSTS = 16`.
  Per-host ports use `host:port` in `--host`/`--hosts` or the shared `--port`
  default; a per-host port wins over `--port`.
- CLI/report: `--host`, `--hosts`, `--port` are global options; `localhost`
  (no port) maps to `LocalCollector`; `--socket` is rejected for remote-only
  target lists. Text reports gained a `HOST` column and JSON gained `host`,
  `host_key`, `id_raw`, `hosts` and `warnings`.
- UI: the overview gains a `HOST` column only when more than one host is
  monitored (labels get a `!` marker on error/staleness); the header shows
  `N hosts` or `<hostname> ... ssh <destination>`; inspector and grid card
  titles include the host label.
- Testing: `tests/ssh_integration.rs` runs the real binary against a fake
  `ssh` executable that logs its argv and executes the streamed script locally
  with wrapper `tmux`/`nvidia-smi` binaries on isolated sockets (discovery,
  custom port, multi-host merge, failure isolation, GPU via `nvidia-smi`,
  search/capture, master cleanup).

## 12b. Windows: persistent single-connection transport

OpenSSH's multiplexing options do not exist in the native Windows client,
so 0.3.0 adds `collector::ssh_persistent`, used when `cfg(not(unix))`:

- One `ssh -T -o ServerAliveInterval=30 -o ServerAliveCountMax=3 -o
  ConnectTimeout=10 [-p PORT] <dest> "sh -c '<loop>'"` process per host,
  started in `ensure_master()` before the dashboard enters raw mode.
- The remote loop is a fixed POSIX `sh` script with `set -f`, sent as **one
  shell-quoted argument** (`sh -c '<loop>'`, `'` written as `'\''`). OpenSSH
  joins the remote command arguments with single spaces and the remote login
  shell reparses the result, so `ssh host sh -c <loop>` would arrive as
  `sh -c set -f <newline> while ...`: the shell would run `sh -c set` (printing
  shell variables into the protocol stream) and then run the loop itself
  without `set -f`. Requests: `run <flags>` + script lines +
  `__MUXITO_SCRIPT_END__` -> payload ending in `#end`; `cap %N <lines>` ->
  `D `-prefixed captured lines then `E`; `ping` -> `PONG`; `quit` -> loop
  exits.
- Client-side validation: flags are `+topo`/`+gpu` only, pane ids must be
  `%<digits>`, line counts numeric; the script is streamed, never
  interpolated into the command line.
- Diagnostics: `ssh`'s stderr is piped to a reader thread that keeps the last
  few sanitized lines (escape sequences stripped, bounded length and count).
  Failures report the exit status and those lines, for example `ssh connection
  to u@h closed (exit status 255): u@h: Permission denied
  (password,publickey).`; the tail never reaches the TUI raw.
- Authentication: the session owns stdin/stdout, so OpenSSH cannot prompt on
  its own (the Win32 client blocks on a console that may not exist, the
  Git/MSYS2 client sends an empty password when `/dev/tty` is unreachable).
  The transport sets `SSH_ASKPASS=<muxito>` + `SSH_ASKPASS_REQUIRE=force` and
  `MUXITO_SSH_ASKPASS=1`; started that way muxito prompts on the user's
  terminal with echo off (`src/askpass.rs`: CONIN$/CONOUT$ on Windows,
  `/dev/tty` on Unix) and prints only the answer to OpenSSH. Password, key
  passphrase and host-key confirmation use the same path; `BatchMode` stays
  off and an `SSH_ASKPASS` from the environment is left untouched.
- Limits: 200,000 lines and the same 8 MiB / 2 MiB byte caps as the Unix
  transport, per-request timeouts (cycle timeout on `run`, 5 s on `cap`).
  A timeout or closed pipe kills the child and marks the session broken;
  later requests fail fast with "restart muxito to reconnect". The original
  connection error is kept for those later requests (`SshTarget::transport`).
- Tests: four Unix unit tests drive the protocol against a local `sh`
  stand-in for `ssh`; the Windows build is compile-checked in CI.

## 12. Open questions (remaining)

- Re-authentication inside a running dashboard: interactive prompts currently
  only happen during startup master setup; a helper that temporarily leaves
  the alternate screen to re-run `ssh` for a failed host would remove the
  restart requirement.
- Remote tmux server selection (for example a per-host remote `--socket` or
  `TMUX_TMPDIR` override).
- Payload encoding: the line-oriented format vs. JSON (JSON is easier to
  extend but needs escaping rules in the remote shell script).
- Whether remote previews should be opt-in per host (for example
  `--no-remote-previews`) for very slow links.
- Whether the remote script should opportunistically use `awk` when available
  for large process tables, accepting two code paths.
