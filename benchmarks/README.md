# Benchmarks and measurements

Two complementary, reproducible measurements ship with muxito. Both are
lightweight and safe to run on a workstation: they create at most a handful of
sleeping tmux sessions on an **isolated** tmux server socket and clean up
afterwards. They never touch your own tmux sessions.

## 1. End-to-end release-binary measurement

```bash
cargo build --release
sh benchmarks/measure.sh          # 5 sessions (default)
N=20 sh benchmarks/measure.sh     # more sessions
```

What it does:

1. Starts `tmux -S /tmp/muxito-bench-$$.sock new-session -d -s bench<i> "sleep 600"`
   for `i` in `0..N`.
2. Runs `muxito --no-gpu --socket <sock> list` under `/usr/bin/time -v` and
   prints wall/user/sys time and maximum RSS.
3. Runs the interactive dashboard inside a pseudo-terminal (`script` from
   util-linux, 120×32), samples `/proc/<pid>/status` (`VmRSS`) and
   `/proc/<pid>/stat` (utime+stime) at +3 s and +9 s, then sends `q` and
   reports RSS and CPU percentage over the 6 s window.
4. Kills the isolated tmux server and removes its socket (also via `trap`).

Requirements: `tmux`, `script`, `awk`, `/usr/bin/time` (GNU time), a POSIX
shell. Override the binary with `BIN=/path/to/muxito`.

## 2. Synthetic engine scalability benchmark

```bash
cargo run --release --example bench_synthetic
```

This measures only the in-process engine work per monitoring cycle
(`build_metrics → attribution → aggregation → activity`) for synthetic
fixtures of 5, 20, 50, 100 and 200 sessions (3 panes per session, 21 processes
per pane). It touches no tmux server, no `/proc` and no files, so it isolates
CPU cost from I/O and subprocess cost. Results are printed as a table of
mean / p95 / max milliseconds and the implied CPU share at a 1 s interval.

## 3. Manual TUI smoke test (not automated)

The interactive UI is exercised by running the binary in a pseudo-terminal and
feeding keys, e.g.:

```bash
SOCK=/tmp/muxito-smoke.sock
tmux -S "$SOCK" new-session -d -s alpha 'sleep 300'
tmux -S "$SOCK" new-session -d -s beta 'sh -c "for i in 1 2 3; do echo tick $i; sleep 1; done; echo error: boom; sleep 60"'
( sleep 2; printf '2'; sleep 1; printf '3'; sleep 1; printf 'j'; sleep 0.5; printf '?'; sleep 0.5; printf 'x'; sleep 0.5; printf '1'; sleep 0.5; printf 'q' ) \
  | script -q -e -c "stty rows 32 cols 120; exec ./target/release/muxito --no-gpu --socket $SOCK" /tmp/muxito-smoke.out
tmux -S "$SOCK" kill-server
```

Exit code `0` together with the expected view markers (`SESSIONS`, `PANE %`,
`Help`, `HISTORY / TIMELINE`, `PREVIEW (expanded)`) in the capture indicates
the views rendered and `q` quit cleanly. It is not part of `cargo test` because
it depends on `script` and on pty behaviour; `docs/assets/capture-text.sh`
drives the same views inside an isolated tmux pane and saves them as text.

## Interpretation notes

- Synthetic scalability numbers are not real-workload measurements. Real cycles
  additionally read one `/proc/<pid>/stat` per process, spawn up to three tmux
  commands per topology interval and one `capture-pane` per scheduled preview.
- Load-time numbers include the 350 ms sampling gap of one-shot commands and,
  when GPU monitoring is enabled, NVML initialisation (~1 s on the test
  machine).
- See `docs/performance.md` for the recorded results on the development
  machine, including hardware and date.
