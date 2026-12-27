# Troubleshooting

This page lists symptoms, what they mean and what to do. Messages from muxito
start with `muxito: error:` (fatal) or `muxito: warning:` (something was skipped
and the rest keeps working).

## Installation and startup

### `muxito: command not found`

The binary is not on your `PATH`. After `cargo install --path .` it lives in
`~/.cargo/bin`; see [installation.md](installation.md#path-troubleshooting).
`type -a muxito` shows whether an older copy shadows the new one.

### `unexpected argument` or `no such subcommand`

A typo, or an older muxito. `muxito --help` lists the commands and options of
the version you actually run; `muxito --version` prints its version.

### The terminal is not restored after a crash

muxito restores the alternate screen and cursor on normal exit, on `Ctrl-C` and
from its panic hook. If the process is killed with `SIGKILL` (`kill -9`),
typing `reset` or `stty sane` in that terminal recovers it. No tmux session is
affected.

### Columns are missing or the layout looks cramped

Below roughly 90×22 columns the dashboard switches to a compact layout that
drops columns and detail. Widen the terminal (or the tmux pane muxito runs in).
Previews are capped at 240 characters per line and `--preview-lines` lines.

## Installer

The one-command installer (`install.sh`, see
[installation.md](installation.md#quick-install-linux-and-macos)) reports failures
as `muxito-install: error: …` and exits non-zero without touching an existing
installation.

| Message | Cause and fix |
| --- | --- |
| `checksum mismatch for muxito-…` | The download was truncated or altered, or the published `.sha256` is wrong. Nothing was installed. Retry; if it persists, verify by hand and open an issue. |
| `download failed: … 404` | The release tag has no linux-x86_64 asset (typo in `--version`?) or the network is blocked. Check the tags on the releases page. |
| `unsupported architecture: aarch64` | Release binaries exist for x86_64 only; build from source. |
| `macOS is not supported yet` | Native macOS support is planned for a future release; use Linux, WSL 2 or a container. |
| `needs glibc 2.39 but this system has glibc …` | The distribution is older than the build runner. Build from source (Rust 1.85 or newer). |
| `… exists and does not look like a muxito binary` | Another file named `muxito` is already in the install directory. Remove it or pass `--dir`. |
| `required command not found: …` | Install the missing tool (`curl`, `tar`, `sha256sum`/`shasum`). |
| `muxito: command not found` after installing | `~/.local/bin` is not on your `PATH`; the installer prints the exact `export` line to add. |
| `needs glibc 2.35 but this system has glibc …` | The Linux archives are built on Ubuntu 22.04. Build from source on an older distribution. |
| `unsupported operating system: …` on a Windows shell | Use `install.ps1` in PowerShell; `install.sh` is for Linux and macOS. |
| macOS refuses to start the binary (Gatekeeper) | The archives are unsigned and not notarised. Allow the binary in *Privacy & Security*, or build from source. |
| `irm … | iex` blocked by the execution policy | Run the script explicitly: `powershell -ExecutionPolicy Bypass -File install.ps1` (the policy itself is not changed). |
| `.\install.ps1 cannot be loaded because running scripts is disabled on this system` | Windows ships with the PowerShell execution policy `Restricted`. Run `powershell -ExecutionPolicy Bypass -File .\install.ps1` (that one process only) or `irm … \| iex`. Do not change the machine policy for an installer. |
| `bash: muxito: command not found` in Git Bash right after `install.ps1` | `install.ps1` installs to `%LOCALAPPDATA%\Programs\muxito`, which a Git Bash window opened before the install does not have on its `PATH`. Run `export PATH="$LOCALAPPDATA/Programs/muxito:$PATH"`, open a new Git Bash window, or use `"$LOCALAPPDATA/Programs/muxito/muxito.exe"`. |
| `-AddToPath` was used but `muxito` is still not found | The user `PATH` is read when a shell starts: open a new PowerShell/Git Bash window. |
| Windows: `ssh.exe` not found | Enable the OpenSSH client: `Add-WindowsCapability -Online -Name OpenSSH.Client~~~~0.0.1.0` in an elevated PowerShell. |
| `tmux was not found on PATH` / `ssh was not found on PATH` | Warnings only: the binary is installed, but local monitoring needs tmux and remote hosts need an OpenSSH client. |

## tmux

### `muxito: warning: tmux: tmux executable not found in PATH`

tmux is not installed, or `PATH` does not include it. muxito keeps running
with host metrics only:

```text
$ muxito list
muxito: warning: tmux: tmux executable not found in PATH
No tmux sessions on localhost (socket: /tmp/tmux-1000/default).
```

Install tmux; nothing needs to be restarted or reconfigured.

### `No tmux sessions on <host>` although sessions exist

muxito talks to the tmux server of *your user* on the default socket. Common
reasons:

- The sessions belong to another user (or were started with `sudo`): muxito
  cannot see another user's tmux server and does not try.
- The server uses a custom socket (`tmux -S /path/sock` or a different
  `TMUX_TMPDIR`): pass the same socket with `--socket /path/sock`.

### Nothing appears at all

No tmux server is running for your user. Start a session (`tmux new -s work`);
muxito picks it up on the next topology refresh (default 5 s), or immediately
after `r`.

### A session is missing from the list

Sessions are re-read every topology interval (5 s by default) or on `r`. If it
is still missing, check that it belongs to the same tmux server (above) and
that your user can read the server socket directory (`/tmp/tmux-<uid>`).

### Process counts look low, or a single pane shows `N/A`

A pane without a live root process (dead pane, or a process that exited
mid-cycle) has no metrics and shows `N/A`. Processes that double-forked,
detached into their own session, or belong to another user are not attributed;
`muxito all` prints how many processes were not attributable. This is a
property of process-tree attribution, not an error.

## Resources and indicators

### A session shows `0%` CPU while it is clearly working

- CPU is averaged over the last sampling interval (1 s by default), not since
  the process started, so short bursts can fall between samples.
- A process seen for the first time has unknown CPU for one cycle (`N/A`), not
  0 %. Wait one interval.
- Very short-lived child processes can exit before their counters are read.

### RAM totals look larger than `free` reports

Memory is summed RSS; shared pages can be counted more than once. A `~` prefix
marks sessions that share tmux windows. See
[resource accounting](user-manual.md#7-resource-accounting).

### `POSS.ERROR` appears although nothing is wrong

The indicator is a literal pattern match on captured output (`error:`,
`panic:`, `failed to `, ...) and a harmless line can match. Open the Inspector
to see the captured line in the preview; the label is a hint, not a diagnosis.

### `IDLE?` on a session that is doing useful work

`IDLE?` means "low CPU and no observed output change for 60 s", nothing more; a
computation that does not print is a normal cause. Change the threshold with
`--idle-cpu` or ignore the label.

## GPU

### GPU columns show `N/A`

In order of likelihood:

1. `--no-gpu` was passed, or the binary was built with `--no-default-features`.
2. No NVIDIA GPU or driver, so NVML cannot be loaded. Everything else works.
3. The session's processes hold no GPU memory the driver attributes to them
   (for example a CUDA context owned by a process that detached from the pane).
4. **WSL**: the driver may not report per-process GPU memory, so per-session
   VRAM is `N/A` while the device-wide values (utilization, memory,
   temperature, power) are still shown.
5. Remote host: `nvidia-smi` is missing from the remote `PATH`.

Device-wide rows are labelled as device-wide. Per-session GPU *utilization* is
not available and is not shown.

### muxito uses ~29 MiB resident memory instead of ~4 MiB

Loading `libnvidia-ml` maps roughly 22 MiB into the process. That is the NVML
driver library, not heap used by muxito's own data structures. Use `--no-gpu`
(or build with `--no-default-features`) if you do not need GPU figures.

### One-shot commands feel slow with GPU monitoring enabled

Loading NVML takes about 0.5–1.5 s on the development machine. Pass `--no-gpu`
in scripts that do not need GPU data.

## Remote hosts

The SSH-specific table (authentication, host keys, ports, timeouts,
`BatchMode`, payload limits) is in
[remote-monitoring.md](remote-monitoring.md#when-something-goes-wrong). The
most frequent entries:

| Symptom | Fix |
| --- | --- |
| `Permission denied (publickey)` | Test `ssh -p PORT user@host true`; fix keys, agent or `~/.ssh/config`. |
| `Permission denied (password,publickey)` right after a wrong password | An empty or wrong answer was sent. Retry (restart muxito) and type the password again; on Windows the prompt comes from muxito (see below). |
| No password prompt appears | The prompt is only shown when muxito runs in a terminal (PowerShell, cmd, Git Bash, a Unix terminal); it is asked before the dashboard takes over the screen. If `SSH_ASKPASS` is set in your environment, muxito leaves your helper in charge. |
| `Host key verification failed` | Verify the fingerprint and update `~/.ssh/known_hosts` yourself; muxito never disables verification. |
| `Connection refused` / `Connection timed out` | Wrong port or unreachable host: check `--port`, `Port` in `~/.ssh/config`, VPN, firewall. |
| Host marked `!` after a network interruption | Worker calls are non-interactive; restart muxito so it can re-authenticate. |
| `failed to run ssh: No such file or directory` | The OpenSSH client is not installed where muxito runs. |

### How muxito asks for SSH credentials

- **Unix (Linux, macOS):** OpenSSH's own prompt appears on your terminal when
  muxito opens the multiplexed connection (`ControlMaster=yes`) before the
  dashboard starts. `/dev/tty` is used, so piped stdin/stdout do not matter.
- **Windows:** the persistent session keeps `ssh`'s stdin/stdout for its
  protocol, so OpenSSH cannot prompt by itself (Microsoft's `ssh.exe` waits on
  a console it may not have, Git's MSYS2 `ssh` sends an empty password when
  `/dev/tty` is unreachable). muxito sets `SSH_ASKPASS` to its own executable
  and `SSH_ASKPASS_REQUIRE=force`, and marks that child with
  `MUXITO_SSH_ASKPASS=1`; started that way, muxito prints OpenSSH's prompt
  (`user@host's password:`, `Enter passphrase for key ...:`, or the host-key
  fingerprint question) on your terminal with echo turned off, reads one line
  and writes **only** the answer to the pipe OpenSSH reads.
- The answer is never stored, cached, logged or put on a command line, and
  host-key verification stays OpenSSH's: the fingerprint is shown, `no` or a
  wrong fingerprint aborts, and a changed known key is refused. An
  `SSH_ASKPASS` you set yourself is left untouched.

### Metrics stopped updating (STALE)

The header shows `(STALE)` when the newest sample is older than three sampling
intervals. Causes: a busy or stuck tmux server, a suspended machine, or a
remote connection hanging — every SSH call has a timeout, after which the host
is marked `!` and its data stays visible as stale. `r` requests an immediate
sample; the terminal stays responsive throughout.

## Platform-specific behaviour

- **Windows**: local monitoring is not supported in 0.3.0. Running `muxito`
  without `--host`/`--hosts` exits with an explanation and examples such as
  `muxito --host user@server.example.com`. Remote hosts are reached through
  one persistent SSH session per host; if it drops, restart muxito to
  reconnect.
  The SSH password, a key passphrase and the host-key fingerprint question are
  asked by muxito itself before the dashboard starts (echo is off; the
  fingerprint is still OpenSSH's, and answering `no` aborts the connection).
  Muxito sets `SSH_ASKPASS`/`SSH_ASKPASS_REQUIRE=force` for its `ssh` child for
  that; an `SSH_ASKPASS` you set yourself is left untouched.
  When a connection fails, the host shows `No sample received` together with
  OpenSSH's own message (for example `Permission denied (password,publickey).`,
  `Host key verification failed.` or `Connection refused`); that is different
  from a reachable host that simply runs no tmux sessions
  (`no tmux sessions found on <host>`).
- **macOS**: local monitoring uses libproc, Mach host statistics and sysctl
  without root or privacy prompts. Processes whose task info is not readable
  by your user are skipped (no zero values are shown). There are no local GPU
  metrics; remote Linux GPU metrics still work through `nvidia-smi`.
- **Linux ARM64**: no prebuilt archive in 0.3.0; build from source.

## Meaning of `N/A`

`N/A` (JSON `null`) means *not available or not known*, never zero. It appears
when:

- the GPU feature is disabled, or NVML / `nvidia-smi` is unavailable;
- a pane has no live root process, or no CPU baseline yet;
- a session has no processes holding GPU memory (VRAM only);
- a remote host has not delivered a payload yet (its data is stale or an error
  was reported).

`0%` and `0B` are measured zeros and mean what they say.
