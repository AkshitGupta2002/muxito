# Architecture

muxito is a single-binary Rust application. For local monitoring it runs one
collector thread, one preview thread and the UI thread; each additional SSH
host adds one collector and one preview worker. There is no daemon, no async
runtime, no database and no networking library — remote hosts are reached by
running the user's `ssh` binary. The library crate (`src/lib.rs`) exposes
everything the binary, the tests and the benchmark use.

## Module map

```text
src/
├── main.rs                 thin binary: parse CLI, run one-shot commands or the dashboard
├── lib.rs                  library root (modules below)
├── cli.rs                  clap definition, validation, Settings / CollectorConfig
├── model.rs                data model: Snapshot, SessionStats, PaneStats, GpuState, ...
├── format.rs               formatting helpers (sizes, CPU %, UTC clock, ages, truncate/fit)
├── sanitize.rs             terminal output sanitization (escape/control stripping)
├── report.rs               one-shot text and JSON reports, target resolution
├── app.rs                  interactive state machine, workers, event loop, key handling
├── collector/
│   ├── mod.rs              Collector trait, re-exports
│   ├── local.rs            LocalCollector: orchestrates tmux + /proc + GPU + engine per cycle
│   ├── procfs.rs           /proc/<pid>/stat, /proc/stat, /proc/meminfo, /proc/loadavg parsers
│   ├── tmux.rs             TmuxClient: list-sessions/windows/panes, capture-pane, -V
│   ├── gpu.rs              optional NVML sampler (feature `gpu`) with graceful fallback
│   ├── payload.rs          parser for the remote collector payload (#session/#proc/...)
│   ├── platform.rs         normalized process/host records, CPU deltas, backend dispatch
│   ├── linux.rs            /proc backend (cfg target_os = "linux")
│   ├── macos.rs            libproc/Mach/sysctl backend (cfg target_os = "macos")
│   ├── ssh.rs              SshTarget, SshCollector, embedded remote script
│   └── ssh_persistent.rs   one-session framed transport for platforms without
│                           OpenSSH multiplexing (Windows)
├── askpass.rs              SSH_ASKPASS helper mode: prompts for passwords,
│                           key passphrases and host-key confirmation
├── engine/
│   ├── mod.rs              pure, I/O-free logic
│   ├── attribution.rs      PID -> pane attribution (nearest pane root, exclusions)
│   ├── aggregation.rs      per-pane / per-session / combined aggregation
│   ├── activity.rs         threshold-based activity classification + error patterns
│   └── history.rs          bounded per-session history, bounded event timeline
└── ui/
    ├── mod.rs              layout, header (gauges, tabs), footer, help, preview rendering
    ├── overview.rs         view 1: session table + selected preview
    ├── grid.rs             view 2: pinned session cards
    ├── inspector.rs        view 3: metadata, windows/panes, processes, history, preview
    └── theme.rs            colours, styles, usage bars
```

## Data flow

```text
 collector thread: LocalCollector::sample()
   1. tmux topology (cached >= 5 s)      5. CPU deltas (baseline map, starttime check)
   2. GPU via NVML (cached >= 2 s)       6. build_metrics -> attribution -> aggregate
   3. /proc/stat + meminfo + loadavg     7. apply_basic_activity (CPU/RSS only)
   4. one /proc scan -> ProcInfo[]
        |
        | sync_channel(1), try_send (latest snapshot wins)
        v
 UI thread (app.rs)
   ingest_snapshot: history.record, events.observe_snapshot, prune bookkeeping,
                    clamp selection and grid
   event loop (poll 50 ms): on_key -> handle_action
   drain snapshot / preview channels
   tick (100 ms): status expiry, schedule_previews
   recompute_activity (merge preview observations)
   draw when dirty and >= 60 ms since last draw
        |
        | sync_channel(2), try_send (<= 3 in flight)
        v
 preview thread: tmux capture-pane -p [-J] -t <pane> -S -<lines>
                 sanitize_text(lines, max_lines, 240 chars)
        |
        | mpsc::channel, drained every loop turn
        v
 on_preview: cache (max 32), FNV-1a content hash, error pattern scan, timestamps
```

The `Snapshot` from the collector thread is the single source of metric truth;
the UI thread only adds preview *observations* and derives activity labels.
With several hosts the same flow runs once per host and the UI merges the
per-host snapshots (`model::merge_snapshots`) before ingesting them.

## Sampling schedule

| What | Default | Configurable |
| --- | --- | --- |
| CPU / RAM process sample | 1000 ms | `--interval` |
| tmux topology | 5 × interval (5000 ms) | `--topology-interval` |
| GPU (NVML) | 2 × interval (2000 ms) | `--gpu-interval` |
| Selected pane preview | 500 ms | `--preview-interval` |
| Overview preview | ≥ 1000 ms | derived |
| Grid card previews | 1500 ms | derived |
| Hidden previews | none | — |
| Stuck preview requests | dropped after 10 s | — |
| Idle redraw | 1000 ms | — |

The collector thread takes one discarded warm-up sample so the first delivered
snapshot already has CPU deltas. `r` sets a flag that wakes the collector early.

## Attribution algorithm (`engine/attribution.rs`)

Inputs: `roots: &[(pane_id, Option<root_pid>)]`, `procs: &[ProcInfo]`,
`excluded: &HashSet<u32>`.

1. Build `pid -> index` and `root_pid -> pane index` maps (O(P)).
2. For each process: walk parent links until a PID in `root_pid -> pane` is
   found; if any visited PID is excluded (muxito's own subtree) the process is
   skipped; if the chain reaches PID 0, a self-loop or depth 64 the process is
   counted as unattributed. Cost: O(P · depth), depth bounded by 64.
3. Every non-excluded process is assigned to **at most one** pane, together
   with its depth below the pane root. Combined totals never double count.

No per-session process scans, no PSS, no recursion, `HashMap` lookups only.

## Aggregation (`engine/aggregation.rs`)

- Pane: sums over its assigned PIDs; `None` for CPU if no process had a
  baseline; `None` for RAM when the root PID is missing; `Some(0)` VRAM when
  GPU data is available but unused; the process list is sorted by CPU then RSS
  and truncated to 64 (totals stay exact).
- Session: sums over panes linked through the session's window links;
  `shared_panes` counts panes whose window is linked into more than one
  session; `active_pane` is the active pane of the active window.
- Combined: sums over all attributed PIDs once.

## Activity classification (`engine/activity.rs`)

Pure function of `Signals { cpu_pct, rss_bytes, output_observed,
secs_since_change, error_secs_ago }` and `Thresholds`. Precedence: `Unavailable`
> `PossibleError` > `ResourcePressure` > `SilentResourceHolder` > `Active` >
`Quiet` > `IdleCandidate`. The collector applies CPU/RSS-only labels
(`apply_basic_activity`) for one-shot commands; the UI recomputes labels with
preview observations before each draw.

Error patterns are a bounded list of lowercase literals plus negation filters
(`0 error`, `no error`, `error-free`, `error rate`, ...), matched against the
last 25 non-empty preview lines; lines longer than 400 bytes are skipped.

## Bounded data structures

| Structure | Bound |
| --- | --- |
| `App::previews` | 32 panes (oldest unprotected evicted) |
| Preview lines per pane | `--preview-lines` (default 200, max 5000; at most 2000 scrollback captured) |
| Preview line length | 240 chars |
| `PaneStats::processes` | 64 per pane (totals exact) |
| `SessionHistory::samples` | 120 per session |
| `HistoryStore` sessions | 512 |
| `EventLog` events | 512 |
| Event dedupe map | per (tracked session, kind); entries pruned when sessions disappear |
| Pinned sessions | 16 |
| In-flight preview requests | 3 (request channel capacity 2) |
| Snapshot channel | 1 (latest wins) |
| Grid | ≤ 4 columns × ≤ 4 rows (~30-column minimum card width) |
| Hosts (local + remote) | 16 (`MAX_HOSTS`) |
| Remote payload | 8 MiB, 100,000 records, 64 GPU devices |
| SSH subprocess timeouts | cycle `min(3 × interval, 10 s)`, preview 5 s, `ConnectTimeout` 5/10 s |

All per-pane bookkeeping (`previews`, `pending_requests`, `last_request`,
`observations`) is pruned on every ingested snapshot to panes that still exist.

## Threading and channels

There is one set of workers per monitored host (local host included):

- `muxito-collect` (one per host) — owns a `LocalCollector` or `SshCollector`;
  publishes `Snapshot` over a per-host `sync_channel(1)` with `try_send`
  (newest sample wins); sleeps in ≤ 25 ms slices so `r` and shutdown stay
  responsive. SSH transport, parsing errors and timeouts happen inside this
  thread, never on the UI thread.
- `muxito-preview` (one per host) — captures panes through a `PreviewBackend`
  (`TmuxClient` locally or `SshTarget` over the host's multiplexed SSH
  connection); receives `PreviewJob` over a per-host `sync_channel(2)` with
  `try_send`; sends `PreviewDone` to a shared `mpsc::channel`; `recv_timeout`
  to observe the stop flag.
- UI thread — `crossterm::event::poll(50 ms)`, drains every host channel with
  `try_recv` (`App::poll_hosts`), merges the latest per-host snapshots with
  `merge_snapshots` and never blocks on any worker. Preview requests are
  routed to the host named by `PaneStats::host_key`.

Cancellation is an `AtomicBool` stop flag plus dropping the channels; on exit
each SSH master connection created by muxito is closed (`ssh -O exit`) and its
control-socket directory removed.

## Terminal lifecycle

`app::run` installs a panic hook that restores the terminal, then
`TerminalSession::enter` enables raw mode, enters the alternate screen and
hides the cursor. `Drop` leaves the alternate screen, shows the cursor and
disables raw mode. `Terminal::clear` is deliberately not called: it queries the
cursor position, which some terminals and pseudo-terminals do not answer
(`script`, minimal consoles); the alternate screen is already cleared and the
first draw paints every cell.

## Platform layer

Local collection goes through `collector::platform`, which defines the
normalized records (`ProcInfo` with `cpu_ticks` in units of `ticks_per_sec`
and `rss_bytes` in bytes, `CpuTimes`, `MemInfo`, `HostFacts`, `HostSample`)
and the CPU-difference helpers. Each target has one backend, selected with
`cfg`:

| Target | Backend | CPU time unit | RSS source |
| --- | --- | --- | --- |
| Linux | `linux.rs` (`/proc`) | clock ticks (`sysconf(_SC_CLK_TCK)`) | `rss` pages × page size |
| macOS | `macos.rs` (libproc, Mach, sysctl) | nanoseconds | `pti_resident_size` |
| Windows | none (`LOCAL_SUPPORTED = false`) | — | — |

On macOS the host CPU counters come from Mach (`host_statistics` with
`HOST_CPU_LOAD_INFO` for the aggregate, `host_processor_info` with
`PROCESSOR_CPU_LOAD_INFO` for the cores), not from `sysctl(KERN_CPTIME)`:
Apple Silicon does not return the `long[CPUSTATES]` layout of `kern.cp_time`
that the BSD sysctl implies. The kernel computes those counters on demand from
the scheduler's periodic processor-usage recount, in 10 ms ticks carried as
32-bit `natural_t` values, so they advance about once a second; a sample that
does not cross a recount has a zero delta and is reported as unknown rather
than as 0 %. Because the counters are 32-bit they are accumulated per state
with `wrapping_sub` into monotonic `u64` pairs (`CpuAccumulator`), which keeps
the engine's `saturating_sub` deltas correct across a rollover and a changed
processor count. `sysctl` remains in use for memory (`hw.memsize`,
`hw.pagesize`, `vm.page_*`, `vm.swapusage`) and host facts.

The engine (`build_metrics`, attribution, aggregation), the remote payload
parser (which converts remote pages and ticks into the same normalized
records) and the benchmark all consume `ProcInfo` unchanged. On a platform
without a backend the CLI refuses local targets.

Host CPU is normalized to "percent of one logical core, summed over all
logical cores" (`platform::host_cpu_pct`), matching per-process CPU; the UI
and reports divide by the core count for the average shown in the header.

GPU monitoring is Linux-only at the dependency level: `nvml-wrapper` is
declared for `cfg(target_os = "linux")` and the GPU sampler reports
`Unavailable("local GPU monitoring is only supported on Linux")` elsewhere.
Remote GPU data always comes from the remote host's `nvidia-smi`.

SSH transport: Unix uses OpenSSH multiplexing (`ControlMaster` /
`ControlPath`); Windows uses `ssh_persistent` (one `ssh -T` process per host
speaking a line-framed `run`/`cap`/`ping`/`quit` protocol over stdin/stdout,
with stderr drained into a bounded diagnostics tail and OpenSSH's interactive
questions answered through the `askpass` helper mode of the binary) — see
[ssh-architecture.md](ssh-architecture.md). The remote loop is passed as one
shell-quoted argument (`sh -c '<loop>'`) because OpenSSH joins remote command
arguments before the remote shell parses them.

## Data model notes

- All timestamps are milliseconds since the Unix epoch (UTC).
- tmux identities are strings (`$session_id`, `%pane_id`, `@window_id`) plus
  PIDs; nothing assumes they are globally unique across hosts or server
  restarts.
- Availability is explicit: metric fields are `None` when unknown and render as
  `N/A`, never as `0`.
- `collector::Collector` is a single-method interface
  (`fn sample(&mut self) -> Snapshot`) with two implementations,
  `LocalCollector` and `SshCollector`; the CLI and the app hold
  `Box<dyn Collector>`.
- The UI state that must survive refreshes is keyed by those id strings, never
  by row index: `selected_session`, `selected_pane`, `pinned`, `frozen_pane`
  and the preview/history/event maps. Sorting and filtering therefore reorder
  rows without changing what is selected, and a session that disappears only
  drops out (its pins and bookkeeping are pruned on the next snapshot).
- tmux format output is parsed with the ASCII unit separator (`\x1f`) rather
  than tabs or spaces, so session names, window names and pane commands may
  contain spaces, parentheses and quotes.
- Activity thresholds live in `Thresholds` (populated from the CLI), so
  one-shot reports, the collector's basic classification and the UI's
  preview-aware classification always use the same numbers; the help overlay
  prints the defaults.

## Multi-host model

Adding remote hosts did not change the engine or the views. What exists:

- **`Snapshot` is a host snapshot** and carries its identity: `host_key`
  (`local` or the SSH tag), `host_label` (hostname or target), `is_remote`,
  `host` (`HostInfo`: hostname, kernel, os, CPU count, tmux version, tmux
  socket or SSH destination), the sample time and a `hosts: Vec<HostEntry>`
  list describing every host that contributed (key, label, destination, error,
  sample time, remote flag). Session, pane and process records carry
  `host_key`/`host_label` as well.
- **Namespaced ids.** A remote tmux id is stored as `<host tag>|<tmux id>`
  (`user@host:2222|$0`), local ids stay native. `display_id()` strips the
  prefix for tables, the Inspector and the JSON `id_raw` field, so every
  existing map keyed by id string (selection, pins, history, events, preview
  cache, pending requests) works unchanged and stays globally unique.
- **`merge_snapshots()`** combines the per-host snapshots for the UI: sessions,
  panes, windows and the host list are concatenated, totals are summed, and GPU
  device names get a `<host label>: ` prefix when more than one host is
  monitored.
- **Per-host workers.** `App` holds one `HostLink` (snapshot receiver, refresh
  flag, preview sender) per host; `poll_hosts()` drains them with `try_recv`,
  merges, and ingests. Preview requests are routed to the worker of the host
  named by `PaneStats::host_key` through a `PreviewBackend` (`TmuxClient`
  locally, `SshTarget` over the host's multiplexed connection).
- **Failure isolation.** A failing host returns a `Snapshot` that keeps its
  last good sessions and sets `HostEntry::error`; the UI marks that host with
  `!` in the header and next to its sessions, and ages its data like any other
  sample (`STALE` after three intervals). The other hosts are unaffected.
- **Remote collection** (`collector::ssh` + `collector::payload`) performs one
  batched `ssh` round trip per host per cycle, parses the text payload into the
  same `ProcInfo`/`Topology`/GPU structures and runs the same
  `build_metrics → attribution → aggregation → activity` code. See
  [`ssh-architecture.md`](ssh-architecture.md).

## Testing strategy

- Unit tests live next to the code and use fixtures (tmux format lines,
  `/proc` stat lines, synthetic process trees/topologies, remote payloads) for
  parsers, attribution, aggregation, activity, history, CLI validation
  (including host and port specifications), key mapping, navigation, sorting,
  filtering, pinning, freezing, preview cache bounds, sanitization and snapshot
  merging.
- `tests/cli_integration.rs` runs the compiled binary against isolated tmux
  servers on private sockets in the temp directory; the tests skip when tmux is
  unavailable and kill only the servers they created.
- `tests/ssh_integration.rs` runs the compiled binary with a fake `ssh` script
  first on `PATH`. The script records its argv and executes the streamed remote
  script against a second isolated tmux server, with a wrapper `tmux` (and, for
  the GPU test, a wrapper `nvidia-smi`) in front. This covers remote discovery,
  custom ports, master setup and cleanup, multi-host merging, failure
  isolation, remote previews and remote search without any network access.
- A live pty smoke test (manual, not part of CI) is run with util-linux
  `script` to verify rendering, view switching, help, search and clean exit;
  `docs/assets/capture-text.sh` does the same non-interactively for the
  documentation captures.
