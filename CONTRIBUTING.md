# Contributing

Thanks for considering a contribution. muxito is a small, deliberately
conservative tool; the notes below are what keeps it that way.

## Ground rules

- **Read-only.** muxito must never attach to a tmux session, send keys, change
  tmux state, or write to the monitored host. That includes remote hosts over
  SSH. A change that needs a mutating tmux command is out of scope.
- **No daemon, no database, no network in local mode.** Remote monitoring goes
  through the user's own `ssh` binary; no SSH or networking library is added.
- **Minimal dependencies.** Standard library first. A new crate needs a clear
  justification in the pull request (what it replaces, how big it is, why the
  standard library is not enough) and must be licence-compatible with MIT. The
  current direct dependencies are `ratatui` (MIT) and `clap`, `serde_json`,
  `nvml-wrapper` (MIT OR Apache-2.0). Optional features must stay optional.
- **Bounded everything.** New caches, histories, buffers, subprocess outputs
  and channels need explicit limits.
- **Linux first.** muxito reads `/proc`; macOS and BSD are not supported.
- **Honest labels.** Heuristics stay deterministic and explainable. Never
  present an inference as a fact (see "Activity indicators" in the
  [user manual](docs/user-manual.md#8-activity-indicators-and-the-event-timeline)).

## Development environment

- Linux (WSL 2 works), tmux, Rust 1.85 or newer with `rustfmt` and `clippy`.
- No C compiler is required; NVML is loaded at runtime.

## Repository layout

```text
src/
  main.rs, lib.rs        binary entry point and library root
  cli.rs                 clap definitions, host/target parsing, settings
  model.rs               Snapshot, sessions, panes, processes, hosts
  report.rs              one-shot text and JSON reports
  app.rs                 interactive state machine, worker threads, input
  format.rs, sanitize.rs formatting helpers and terminal-output sanitization
  collector/
    local.rs             LocalCollector: one cycle from the platform + tmux + GPU
    platform.rs          normalized process/host records and per-target dispatch
    linux.rs             /proc backend (cfg target_os = "linux")
    macos.rs             libproc/sysctl backend (cfg target_os = "macos")
    tmux.rs              read-only tmux client (list-*, capture-pane)
    gpu.rs               NVML sampler (optional feature `gpu`)
    ssh.rs               SSH transport, remote script, SshCollector
    payload.rs           parser for the remote collector payload
    ssh_persistent.rs    persistent one-session transport (Windows SSH reuse)
  engine/
    attribution.rs       process -> nearest pane root
    aggregation.rs       per-pane, per-session and combined totals
    activity.rs          deterministic activity indicators
    history.rs           bounded history, events, timeline
  ui/                    ratatui rendering: overview, grid, inspector, theme
tests/                   integration tests (CLI, SSH, askpass, live SSH)
tests/ssh_live_test.sh   live SSH tests: throw-away SSH server + real OpenSSH
tests/support/           the paramiko test server used by tests/ssh_live.rs
tests/install_test.sh    tests for install.sh (fake GitHub release mirror)
tests/install_ps1_test.ps1  tests for install.ps1 (Windows, local archive mode)
tests/installer/         fake curl/uname used by the installer tests
examples/bench_synthetic.rs  synthetic engine benchmark
benchmarks/              release-binary measurement script
docs/                    user and developer documentation
install.sh               one-command binary installer (Linux/macOS, POSIX sh)
install.ps1              one-command binary installer (Windows, PowerShell 5.1+)
```

## Build, format, lint, test

```bash
cargo fmt --check
cargo clippy --all-targets -- -D warnings
cargo clippy --all-targets --no-default-features -- -D warnings
cargo test
cargo test --no-default-features
cargo build --release
```

All six commands must pass; CI (`.github/workflows/ci.yml`) runs the same set.
`--no-default-features` builds without the optional `gpu` feature, and several
code paths are conditional on it, so run it locally too.

Useful extras:

```bash
cargo run --release --example bench_synthetic   # engine cost per cycle
sh benchmarks/measure.sh                        # release binary on 5 sessions
sh docs/assets/capture-text.sh                  # regenerate docs/assets/*.txt
sh tests/install_test.sh                        # installer tests (needs a release build)
sh tests/ssh_live_test.sh                       # live SSH: real ssh + throw-away server (needs python3-paramiko)
cargo check --locked --all-targets --target x86_64-pc-windows-msvc   # cross-check
cargo check --locked --all-targets --target aarch64-apple-darwin     # cross-check
```

Platform code is gated with `cfg(target_os = ...)` / `cfg(unix)`. Keep every
platform compiling (the `cargo check --target ...` lines above) and run the
tests on the real operating system — CI does that on Linux, macOS and
Windows. On Windows, `powershell -NoProfile -ExecutionPolicy Bypass -File
tests\install_ps1_test.ps1` exercises the PowerShell installer offline.

## Tests

- Unit tests live next to the code (`#[cfg(test)] mod tests`) and cover the
  parsers, attribution, aggregation, activity labels, history/events, CLI
  parsing, app state transitions, sanitization and formatting. They use
  in-memory fixtures, never a real tmux server.
- `tests/cli_integration.rs` runs the built binary against an **isolated tmux
  server** on a private socket (`tmux -S /tmp/muxito-it-….sock`) with a `Drop`
  guard that kills it. It never touches a developer's own sessions.
- `tests/ssh_integration.rs` runs the binary with a fake `ssh` script first on
  `PATH` that records its arguments and executes the streamed remote script
  against another isolated tmux server, so the whole remote path is exercised
  without a network or a second machine.
- If `tmux` is not installed, the integration tests skip themselves; install it
  to actually exercise them.

## Pull requests

- Keep changes focused; one topic per pull request, with a short description of
  the problem and the approach.
- Add or update tests for behaviour changes, and update the docs that describe
  it (`README.md`, `docs/user-manual.md`, `docs/keyboard-shortcuts.md`,
  `docs/performance.md`, `CHANGELOG.md`).
- Run the six commands above and paste the result in the pull request.
- Do not include screenshots or logs with real hostnames, usernames, paths or
  workload output (see [docs/assets/README.md](docs/assets/README.md)).
- User-visible changes need a `CHANGELOG.md` entry under *Unreleased*.

## Performance considerations

Measurements are documented in [docs/performance.md](docs/performance.md), and
the scripts are in `benchmarks/`. When touching the hot path (the per-cycle
`/proc` scan, attribution, aggregation or rendering):

- keep the one-shared-snapshot-per-cycle design (never scan `/proc` per
  session or per pane);
- keep allocations per cycle low; avoid cloning session and process vectors;
- do not add `capture-pane` calls for hidden panes or beyond the capped number
  of in-flight previews;
- do not block the UI thread: workers communicate over bounded channels and the
  UI only does `try_recv`/`try_send`;
- report before/after numbers from `bench_synthetic` and `measure.sh` in the
  pull request.

Correct accounting comes before micro-optimisation: an inaccurate number that
is cheap is not an improvement.

## Code style

- `cargo fmt` is the formatter; clippy warnings are errors.
- Comments explain *why* (invariants, accounting rules, safety, complexity),
  not *what* the next line does.
- Keep functions small enough to test and keep I/O out of the engine so it
  stays unit-testable.
- Prefer `Option` over sentinel values: unknown metrics stay `None` and are
  rendered as `N/A`.
