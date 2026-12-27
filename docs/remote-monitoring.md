# Remote monitoring over SSH

muxito can include tmux sessions on other Linux machines in the same dashboard.
It is a local client: it runs your existing OpenSSH client and nothing else.
No muxito binary, agent, daemon, extra port or configuration file is needed on
the remote host, and the remote machine is only ever read.

## Command line

```text
--host <USER@HOSTNAME>   Monitor a remote host over SSH: [user@]host[:port] (repeatable)
--hosts <HOSTS>          Comma-separated hosts: [user@]host[:port],... ; localhost = this machine
--port <PORT>            Default SSH port for remote hosts without :port (default: OpenSSH config / 22)
```

```bash
muxito --host user@server.example.com
muxito --host user@server.example.com --port 2222
muxito --host workstation                       # alias from ~/.ssh/config
muxito --host host.example.com:2222
muxito --host user@[2001:db8::1]:2222           # IPv6 in brackets when a port is given
muxito --hosts localhost,workstation,hpc
muxito --hosts localhost,user@server.example.com:2222
muxito --hosts workstation,hpc --port 2222
muxito --host user@a.example.com --host user@b.example.com

muxito --host user@server.example.com list      # any subcommand works remotely
muxito --host user@server.example.com tree
muxito --host user@server.example.com search "error"
muxito --hosts localhost,hpc all --json
```

Rules:

- A target is `[user@]host[:port]`. The part after `:` is the port for that
  host; `--port` supplies the port for hosts that do not specify one. Without
  either, OpenSSH's own `Port` setting (or 22) applies.
- `localhost` (without a port) is the local machine and uses the local
  collector. `--socket` applies to it and is rejected when every target is
  remote.
- `--host` may be repeated; `--hosts` takes a comma-separated list. Both may be
  combined.
- At most 16 hosts. Whitespace, empty entries, ports outside 1–65535 and
  malformed `[ipv6]:port` values are rejected before anything connects:

```text
muxito: error: host specification 'bad host' must not contain whitespace
muxito: error: --port must be between 1 and 65535
muxito: error: invalid port in host specification 'u@h:notaport'
muxito: error: too many hosts (17); at most 16 are supported
muxito: error: --socket only applies to the local host; add 'localhost' to --hosts to monitor it together with remote hosts
```

## What the remote host needs

| | |
| --- | --- |
| SSH server | reachable with your existing configuration and credentials |
| tmux | the default tmux server of the SSH user is monitored |
| `/proc` | process, CPU, memory and load data (any Linux) |
| POSIX shell (`/bin/sh`) | receives the collector script on stdin |
| `nvidia-smi` (optional) | only for remote GPU metrics |
| `getconf` (optional) | `CLK_TCK` and page size; 100 / 4096 are assumed if absent |

Nothing else: no muxito, no agent, no Rust, no Python, no root, no extra port,
no files written, no configuration changed. The remote account does not need
sudo — it only needs to run tmux and read `/proc`.

## Authentication

muxito runs `ssh` and lets OpenSSH handle authentication, so everything you
already use works:

- **SSH keys and agents.** If your key or `ssh-agent` authenticates you, the
  connection is established without a prompt.
- **Passwords and passphrases.** Before the dashboard starts, muxito opens one
  connection per remote host with `ControlMaster=yes`, `ControlPath=<path>`,
  `ControlPersist=300`, `ConnectTimeout=10`. That first connection is
  interactive: OpenSSH itself prompts on your terminal for a password, a key
  passphrase or a new host-key confirmation. muxito never reads, stores,
  prints or forwards credentials.
- **Host keys.** Host-key verification is never disabled. An unknown host key
  produces OpenSSH's normal `The authenticity of host ... can't be established`
  question, and a changed key produces OpenSSH's warning and refusal, which
  muxito reports as a connection error.

After the master connection exists, every sample and preview uses it with
`BatchMode=yes` (so nothing can block on a prompt behind the dashboard) and the
same `ControlPath`. When muxito exits it closes the master (`ssh -O exit`) and
removes its control directory.

### Windows: one persistent session, prompts through `SSH_ASKPASS`

Windows OpenSSH has no `ControlMaster`, so muxito keeps **one** `ssh -T`
process per host instead and speaks a small line protocol over its
stdin/stdout (sample cycles, pane captures, `ping`, `quit`). Because those
pipes belong to the protocol, OpenSSH cannot prompt on its own there:
Microsoft's `ssh.exe` waits on a console that a redirected session may not
have, and Git's MSYS2 `ssh` cannot open `/dev/tty` under a native parent and
would send an empty password.

Muxito therefore uses OpenSSH's documented askpass hook for its `ssh` child:

- `SSH_ASKPASS=<path to muxito.exe>` and `SSH_ASKPASS_REQUIRE=force`, plus
  `MUXITO_SSH_ASKPASS=1` so muxito recognizes the invocation;
- OpenSSH runs `muxito.exe "<prompt>"` for a password, a key passphrase and
  the host-key confirmation question; muxito prints the prompt on your
  terminal with echo turned off (via the console, `CONIN$`/`CONOUT$`), reads
  one line and writes only the answer to the pipe OpenSSH reads;
- nothing is stored, cached, logged or added to a command line, and an
  `SSH_ASKPASS` you set yourself is left untouched;
- `BatchMode` is not forced for this initial connection, so the prompt can
  appear; after it, the authenticated session is reused for every cycle and
  preview. If the session dies later the host stays failed until muxito is
  restarted, as on Unix.

## SSH configuration, aliases and jump hosts

Because OpenSSH is invoked normally, your `~/.ssh/config` is honoured in full:
`Host` aliases, `User`, `Port`, `IdentityFile`, `IdentitiesOnly`, `HostName`,
`ProxyJump`, `Include` and `ssh-agent`. Nothing has to be added to your
configuration for a one-off host or port:

```bash
muxito --host workstation                      # alias with your own defaults
muxito --host user@server.example.com --port 2222
```

A host that is only reachable through a jump host works if it is reachable in
your configuration; muxito does not add `-J` itself. Put the jump host in
`~/.ssh/config` as usual:

```text
Host internal
    HostName internal.example.com
    User user
    ProxyJump bastion.example.com
```

then `muxito --host internal` uses it.

muxito runs the `ssh` found on `PATH`; set `MUXITO_SSH=/path/to/ssh` to use a
different client binary or a wrapper script.

## Connection reuse and cost

- One interactive master connection per remote host, reused for everything
  else: no handshake per metric and none per pane preview.
- One batched round trip per host and sampling cycle: a small POSIX `sh` script
  is streamed over stdin (`ssh ... sh -s -- +topo +gpu`) and prints one text
  payload. It runs `tmux -V`, `tmux list-sessions`, `tmux list-windows -a`,
  `tmux list-panes -a`, reads `/proc/stat`, `/proc/meminfo`, `/proc/loadavg`,
  `/proc/<pid>/stat` and (optionally) calls `nvidia-smi --query-gpu`,
  `--query-compute-apps` and `--query-graphics-apps`.
- Previews are separate `tmux capture-pane -p -J -t %N -S -<lines>` calls, only
  for the pane you are viewing (selected pane, visible grid cards).
- Limits: payload 8 MiB, 100,000 records, 64 GPU devices, 256 KiB of stderr per
  cycle; previews 2 MiB and 5 s; cycle timeout `clamp(3 × interval, 2.5 s …
  10 s)`; `ConnectTimeout=5` for workers and `10` for the master. On timeout
  the `ssh` process is killed.
- A failing host backs off instead of retrying on every tick, keeps its last
  data and is marked with `!` in the header; the other hosts are unaffected.

## Identities with several hosts

Remote tmux ids are namespaced as `<host tag>|<tmux id>`, where the host tag is
the destination (with `:port` when a port was given), for example
`user@server.example.com:2222|$0` and `user@server.example.com:2222|%1`. Two
hosts can therefore both have `$0`.

- Text tables show the plain tmux id plus a `HOST` column.
- JSON carries both: `id` (namespaced) and `id_raw` (plain).
- `muxito session` / `muxito pane` accept the namespaced id, the plain id or
  the session name.

## Remote GPU metrics

Remote GPU data comes from the host's own `nvidia-smi`:

```text
nvidia-smi --query-gpu=index,name,utilization.gpu,memory.used,memory.total,temperature.gpu,power.draw --format=csv,noheader,nounits
nvidia-smi --query-compute-apps=pid,used_memory --format=csv,noheader,nounits
nvidia-smi --query-graphics-apps=pid,used_memory --format=csv,noheader,nounits
```

- `nvidia-smi` must be on the remote user's `PATH`. If it is missing, the host
  reports `N/A` for GPU, temperature and power; everything else still works.
- Fields that report `[N/A]` (for example power on some laptop GPUs) become
  `N/A`, never 0.
- Per-process and per-session figures are VRAM only, attributed by PID through
  the same parent-chain logic as locally. Device-wide utilization is shown as
  device-wide and is never split between sessions.
- Multiple GPUs are supported (up to 64 devices per host); device names are
  prefixed with the host label when several hosts are monitored.
- Under WSL the remote side may report processes without memory; those show
  `N/A`.

## Security properties

- Read-only: only `tmux -V`, `tmux list-*`, `tmux capture-pane -p`, `/proc`
  reads and `nvidia-smi --query-*` are executed remotely.
- The remote script is a fixed, embedded string; it is never built from your
  input. Targets are validated (no whitespace) and no local shell is involved:
  `ssh` is spawned with an argument vector. Pane ids passed to `capture-pane`
  must match `%` followed by 1–11 digits.
- Host-key verification is never disabled: muxito never adds
  `StrictHostKeyChecking=no` or `UserKnownHostsFile=/dev/null`.
- Control sockets live in `$XDG_RUNTIME_DIR/muxito-control` (mode `0700`) or
  `/tmp/muxito-<uid>`, with names derived from a hash of the target. Only
  connections and sockets created by muxito are closed on exit.
- Captured pane text from a remote host is sanitized exactly like local text
  before it is drawn.

## When something goes wrong

| Symptom | Likely cause and fix |
| --- | --- |
| `ssh to ...: Permission denied (publickey)` | No usable key or agent for this host. Test `ssh -p PORT user@host true` in a terminal and fix keys or `~/.ssh/config`. |
| A prompt appears, then the host shows `!` | The master connection failed or was cancelled. Re-run muxito for a fresh prompt. |
| `Host key verification failed` | The host key is unknown or changed and was refused. Verify the fingerprint out of band and fix `~/.ssh/known_hosts` yourself. |
| `Connection refused` / `Connection timed out` | Wrong port or unreachable host. Check `--port`, `HostName`/`Port` in `~/.ssh/config`, VPN and firewall. |
| A host stays `!` after the network came back | Worker calls use `BatchMode=yes` and cannot prompt. Restart muxito to re-authenticate. |
| `failed to run ssh: No such file or directory` | The SSH client is not installed where muxito runs (install `openssh-client`), or `MUXITO_SSH` points at a missing binary. |
| `remote payload from ... exceeded ... bytes` | More than 8 MiB of process data per cycle. Monitor fewer hosts from that machine or reduce the process count. |
| GPU columns show `N/A` | No `nvidia-smi` on the remote host, no NVIDIA GPU, `--no-gpu`, or the driver returned `[N/A]`. |
| Remote ids look long | They are `<host tag>|<id>` on purpose; see [identities](#identities-with-several-hosts). |
| `muxito: error: --socket only applies to the local host` | Add `localhost` to the target list, or drop `--socket`. |

More general problems are covered in [troubleshooting.md](troubleshooting.md).
