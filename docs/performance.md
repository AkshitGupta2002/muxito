# Performance

Everything below was measured on one development machine with the release
binary. Nothing is extrapolated unless it says so; numbers are single short
runs on a shared WSL 2 VM and should be read as order-of-magnitude guidance,
not as guarantees.

## What kind of measurement is this?

The numbers in this file come from four different things, and they are not
interchangeable:

| Kind | What it covers | Where |
| --- | --- | --- |
| Full application, local | release binary, real tmux server, real `/proc`, real terminal rendering (pty) | this file |
| Synthetic engine benchmark | `build_metrics → attribution → aggregation → activity` on in-memory fixtures, no tmux, no `/proc`, no rendering | this file |
| Simulated SSH | the real binary with a fake `ssh` that runs the streamed remote script locally on an isolated tmux server | `tests/ssh_integration.rs`; no timings recorded |
| Real-world SSH | a user has run muxito over SSH against a real Linux workstation on a custom port and reported that monitoring worked | no numbers recorded here |

Not measured: wide-area SSH latency, remote-host CPU cost of the collector
script, 50–200 *real* sessions, or long-running (hours) memory behaviour.

## Platforms measured

All numbers in this file are for the **Linux** release binary. The macOS
(arm64/x86_64) and Windows executables were added in 0.3.0 and have not
been benchmarked yet, so no figures are given for them: the shared engine
code (attribution, aggregation, activity, history) is identical, while the
local collectors differ (`/proc` vs libproc/sysctl) and Windows runs no
local collector at all. Binary sizes for the new platforms will be recorded
here once a CI release build has produced them.

## Environment

| | |
| --- | --- |
| Date | 2026-12-24 |
| Host | `Linux 6.18.58.1-microsoft-standard-WSL2 x86_64` (Ubuntu 26.04.1 LTS) |
| CPUs | 8 logical |
| RAM | 6.7 GiB |
| Processes on the host | ~110 |
| GPU | NVIDIA GeForce GTX 1650 (4 GB) via NVML under WSL |
| Toolchain | rustc 1.100.1, cargo 1.100.1 |
| Build | `cargo build --release` (opt-level `s`, LTO, 1 CGU, strip, panic=abort) |
| Binary | 1,486,336 bytes (1.42 MiB) with the `gpu` feature; about 1.3 MiB with `--no-default-features` |

## Method

**One-shot CLI.** `sh benchmarks/measure.sh` starts an isolated tmux server on
a private socket under `/tmp`, creates `N` sleeping sessions (`sleep 600`), runs
`muxito --no-gpu --socket <sock> list` under `/usr/bin/time -v`, and reports
wall, user and system time and the maximum RSS. The fixed 350 ms gap between
the two samples is part of the wall time.

**Interactive dashboard.** The same script runs the release binary inside a
pseudo-terminal (`script -q -e -c "stty rows 32 cols 120; exec muxito ..."`),
sends `q` after 12 s, samples `/proc/<pid>/status` (`VmRSS`) and
`/proc/<pid>/stat` (utime+stime) 3 s after start and again 6 s later, and
reports the delta as a percentage of one logical core (`CLK_TCK = 100`). The
Overview is active, so the selected pane is previewed at the overview cadence
(about 1 s).

**Engine benchmark.** `cargo run --release --example bench_synthetic` builds
synthetic fixtures with 5, 20, 50, 100 and 200 sessions, each with 3 panes and
1 pane root plus 20 child processes per pane (316 … 12,601 processes), and runs
one warm-up plus 20 timed iterations per fixture. No tmux commands, `/proc`
reads, captures or rendering are included, so this isolates the engine from
I/O and subprocess cost.

## Results

### Interactive dashboard (pty, 120×32, `--no-gpu`)

| Sessions | VmRSS at +3 s | VmRSS at +9 s | CPU over 6 s |
| --- | --- | --- | --- |
| 5 | 4,004 kB (3.91 MiB) | 4,020 kB (3.93 MiB) | 0.66 % of one core |
| 20 | 4,036 kB (3.94 MiB) | 4,084 kB (3.99 MiB) | 1.00 % of one core |

RSS is flat over the measurement window. Earlier runs of the same scenarios
measured 3.8–4.0 MiB and 0.50–0.83 % CPU, which is the run-to-run variance of
this VM.

With NVML enabled (the default) on the same machine the process uses about
29 MiB resident and around 0.5 % of one core. The difference is the NVML
driver library mapped into the process (~22 MiB), not heap used by muxito's
data structures. `--no-gpu` restores the small footprint.

### One-shot `list`

| Sessions | GPU | Wall | User | Sys | Max RSS |
| --- | --- | --- | --- | --- | --- |
| 5 | `--no-gpu` | 0.52 s | 0.01 s | 0.03 s | 7,296 kB (7.13 MiB) |
| 20 | `--no-gpu` | 0.40 s | 0.00 s | 0.02 s | 7,404 kB (7.23 MiB) |

Wall time is dominated by the 350 ms sampling gap. With GPU monitoring enabled,
one-shot commands additionally spend roughly 0.5–1.5 s loading NVML (measured
earlier on the same machine: 29,144 kB peak RSS).

### Synthetic engine benchmark

| Sessions | Panes | Processes | Mean | p95 | Max | CPU at 1 Hz |
| --- | --- | --- | --- | --- | --- | --- |
| 5 | 15 | 316 | 0.131 ms | 0.173 ms | 0.173 ms | 0.01 % of one core |
| 20 | 60 | 1,261 | 0.558 ms | 0.683 ms | 0.683 ms | 0.06 % |
| 50 | 150 | 3,151 | 1.851 ms | 2.504 ms | 2.504 ms | 0.19 % |
| 100 | 300 | 6,301 | 4.588 ms | 6.048 ms | 6.048 ms | 0.46 % |
| 200 | 600 | 12,601 | 12.228 ms | 14.941 ms | 14.941 ms | 1.22 % |

Cost grows roughly linearly with the number of processes. The design target
(50 sessions, 150 panes, about 1,000 processes) sits between the 5- and
20-session fixtures here — well under 1 ms per cycle and under 0.1 % of a core
at 1 Hz. Earlier runs of the same benchmark measured means between 0.13 and
0.21 ms (5 sessions) and between 11.9 and 13.6 ms (200 sessions).

### Not included in the numbers above

- **`/proc` scan**: one read of every `/proc/<pid>/stat` per cycle (about 110
  processes on this host). The scan is not benchmarked separately; the engine
  numbers exclude it.
- **Subprocesses**: `tmux list-sessions/list-windows/list-panes` once per
  topology interval (5 s) and one `capture-pane` per scheduled preview (about
  1 Hz for the selected pane in the Overview, one per visible grid card per
  1.5 s, at most three in flight).
- **Rendering**: ratatui diff-based draws at most every 60 ms, plus one idle
  redraw per second.
- **Remote hosts**: one multiplexed `ssh` round trip and one streamed script
  per host per cycle. Only the shape of this traffic is known (payload ≤ 8 MiB,
  typical payloads are tens of kilobytes for a handful of sessions); latency on
  a real link was not measured here.

## Against the engineering targets

| Target | Measured | Verdict |
| --- | --- | --- |
| Resident memory under 10 MiB (small local workload) | 3.9–4.0 MiB interactive; about 7.2 MiB one-shot peak without NVML | Met. Not met with NVML loaded (~29 MiB): use `--no-gpu` where that matters. |
| Average CPU under 1 % of one logical core | 0.66–1.00 % interactive with 5–20 idle sessions; 0.01–0.06 % engine-only at those sizes | Met in these scenarios; scales with process count (~0.2 % engine-only at 3,151 processes, ~1.2 % at 12,601). |
| Release binary under 5 MB | 1,486,336 bytes | Met. |
| Responsive keyboard navigation | Key handling never blocks on workers; preview scheduling uses `try_send` and caps in-flight requests | Met by design; no input-latency benchmark exists yet. |
| Bounded memory growth | All caches and rings are bounded; RSS flat over the measured window | Met by construction and over the measured 6 s window; no multi-hour run was done. |
| No network connections in local mode | No sockets, no networking crates; `ssh` only for hosts named on the command line | Met by construction. |
| Read-only, no persistent storage | Only stdout/stderr and the terminal are written | Met by construction. |

## Reproducing

```bash
cargo build --release
sh benchmarks/measure.sh          # interactive + one-shot, 5 sessions (default)
N=20 sh benchmarks/measure.sh     # more sessions
cargo run --release --example bench_synthetic
cargo test --test ssh_integration # remote path against a fake ssh (no network)
```

See [benchmarks/README.md](../benchmarks/README.md) for details. The scripts
use isolated tmux servers on private sockets and never touch your own sessions.
