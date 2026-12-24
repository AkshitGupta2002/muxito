# Roadmap

0.2.0 covers local monitoring (Overview, Live Grid, Session Inspector), CPU /
RAM / NVIDIA VRAM attribution, previews, activity indicators, the observed-event
timeline, and agentless SSH monitoring with multiple hosts and custom ports.
The list below is what is still open. Nothing here is implemented unless it is
also in the README and `CHANGELOG.md`.

## Remote monitoring follow-ups

What exists is described in [`ssh-architecture.md`](ssh-architecture.md).

- **Re-authentication inside a running dashboard.** Interactive prompts happen
  when muxito establishes the multiplexed master before the dashboard starts.
  If a connection dies later and the key or agent cannot re-authenticate, the
  host stays marked `!` until muxito is restarted. A helper that leaves the
  alternate screen briefly to re-run `ssh` for that host would remove the
  restriction.
- **Remote tmux server selection** per host (a remote socket path or
  `TMUX_TMPDIR` override); today the SSH user's default tmux server is used.
- **Payload encoding**: the line-oriented payload versus JSON (JSON is easier
  to extend but needs escaping rules in the remote `sh` script).
- **Per-host tuning**: a per-host interval or preview opt-out for very slow
  links.
- **Remote GPU details**: display per-process GPU compute utilization only
  where `nvidia-smi` reports it, never device-wide values per session.
- Whether the remote script should use `awk` opportunistically for large
  process tables (two code paths to maintain).

## Near term

- **Disk I/O per session/pane** (optional): read `/proc/<pid>/io` for attributed
  PIDs on a slower cadence and show read/write rates. Must stay optional and
  bounded; `/proc/<pid>/io` can be permission-denied for other users.
- **Input-latency measurement**: an automated pty benchmark for key-to-draw
  latency, so the responsiveness target becomes measurable.
- **Colour handling**: `NO_COLOR`, a monochrome theme, optional 24-bit accents.
- **Longer-running stability measurement** (hours, not seconds) to back up the
  bounded-memory claims with data instead of construction arguments.
- **Grid polish**: resizable card rows (height is currently fixed by the grid
  geometry) and a hint when a filter hides every card.

## Medium term

- **Per-process GPU compute utilization**, only where NVML exposes a reliable
  per-process value, and clearly separated from device-wide utilization.
- **Timeline scrolling** in the Inspector (currently the newest events for the
  selected session are shown).
- **Optional PSS sampling on demand** for the selected session only, clearly
  labelled as slower, to refine the RSS estimate.
- **Export the current snapshot as JSON** from the dashboard (same schema as
  `muxito all --json`).

## Explicit non-goals

- Sending keys, attaching, killing or renaming tmux sessions, windows or panes.
- Persisting captured terminal output or metrics to disk.
- A daemon, a database, a web server, a browser UI, AI/LLM integration or
  telemetry.
- Regular-expression engines; all matching stays literal and bounded.
- An SSH library or a remote agent: remote hosts are reached with the user's
  own OpenSSH client.
