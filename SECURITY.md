# Security policy

## Reporting a vulnerability

Please report security issues privately rather than in a public issue.

- Use GitHub's **Report a vulnerability** button on the repository's
  *Security* tab (private advisory), or
- if that is not available, open a minimal issue that asks for a private
  channel and do not include exploit details.

Include the muxito version (`muxito --version`), the affected subsystem (local
collection, terminal previews, SSH collection, CLI, ...), a description of the
impact and, if possible, a reproduction. Please give the maintainer a
reasonable window to respond before publishing details.

Do not send credentials, private keys or harvested terminal output.

## Supported versions

| Version | Supported |
| --- | --- |
| 0.2.x | yes |
| < 0.2 | no |

## What muxito is expected to guarantee

These are the properties a report can rely on; a deviation is a vulnerability.

- **Read-only monitoring.** muxito never attaches to a tmux session, never
  sends keys (`send-keys`), never changes tmux state (`set-*`, `kill-*`,
  `resize-*`, `new-*`, `select-*`), never writes to the monitored host and
  never writes files of its own (no config, cache, log or database).
- **No unexpected network activity.** Local monitoring opens no socket and
  starts no network process. `ssh` is executed only for hosts named with
  `--host`/`--hosts`.
- **No credential handling.** muxito does not read, store, log or forward
  passwords, key passphrases or key material. SSH authentication is performed
  by the user's own OpenSSH client on the user's terminal.
- **Host-key verification is never disabled.** muxito does not pass
  `StrictHostKeyChecking=no`, `UserKnownHostsFile=/dev/null` or equivalents,
  and does not edit `~/.ssh`.
- **Untrusted terminal output is neutralised.** Captured pane text is stripped
  of escape sequences and control characters and length-bounded before it is
  drawn, so a monitored program cannot inject terminal control sequences into
  the dashboard.
- **Bounded resource use.** All caches, histories and subprocess outputs are
  bounded; SSH subprocesses have timeouts and size caps; a slow or hostile host
  cannot block the UI thread.
- **Least privilege.** No root, no setuid, no capabilities, no system-wide
  installation.

## Scope

In scope:

- command/argument injection through tmux ids, host specifications, filters,
  search patterns or captured terminal text;
- terminal escape-sequence injection into the dashboard;
- local privilege issues, memory-safety issues (the only `unsafe` code is
  three `extern "C"` calls to `sysconf` and `getuid` with no pointer
  arguments), denial of service through unbounded memory, file descriptors or
  subprocesses;
- SSH issues: weakening host-key verification, leaking credentials into argv,
  environment, files or error messages, or connecting to hosts that were not
  requested; issues in the Windows persistent transport (unvalidated request
  text, unbounded replies, a remote loop that is not fixed);
- installers (`install.sh`, `install.ps1`): path traversal or absolute paths
  in archives, accepting a checksum mismatch, overwriting a file that is not
  muxito, writing outside the chosen install directory, requiring or using
  elevated rights;
- the macOS collector: reading data the user is not entitled to see, requiring
  privacy prompts or root, or fabricating metrics for unreadable processes;
- reading files outside `/proc`, the tmux socket and the SSH control directory.

Out of scope:

- vulnerabilities in tmux, OpenSSH, the NVIDIA driver or NVML, or the operating
  system (report them upstream);
- what an attacker with the same user account can already do (they can read
  `/proc` and attach to your tmux themselves);
- the accuracy of the activity heuristics (see the user manual);
- missing features listed in [docs/roadmap.md](docs/roadmap.md).

## How muxito handles external input

| Input | Handling |
| --- | --- |
| tmux session names, pane commands, process names | treated as text, sanitized, truncated for display; never interpreted |
| captured pane content | escape sequences and control characters stripped, 240 chars/line, bounded line count, never written to disk |
| `--host` / `--hosts` / `--port` | validated (no whitespace, port 1–65535, at most 16 hosts); passed to `ssh` as separate argv elements, no local shell |
| pane ids for previews | must match `%` followed by 1–11 digits before being passed to `capture-pane` |
| remote command | a fixed embedded POSIX `sh` script streamed over stdin; flags are one of `+topo`, `+gpu`. On Windows the same script is streamed into a fixed `sh` request loop over one persistent SSH session; replies are framed and bounded in size and time |
| release archives | SHA-256 verified before extraction; entry list checked (single top-level directory, no absolute paths, no `..`, regular files only, <= 64 entries); macOS and Windows binaries are unsigned and documented as such |
| SSH control sockets | created in `$XDG_RUNTIME_DIR/muxito-control` (0700) or `/tmp/muxito-<uid>`; only muxito's own sockets are removed on exit |

## Privacy

muxito collects no telemetry and sends nothing anywhere. The only data it
displays is what it reads from the local `/proc`, the local tmux server, and —
for hosts you name — the remote host over your own SSH connection.
