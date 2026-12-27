# Installation

muxito is a single executable. There is no service to register and nothing to
configure. On Linux and macOS it monitors the local machine and remote Linux
hosts; on Windows 0.3.0 it monitors remote Linux hosts over SSH only.

Most users should install the prebuilt binary with one command — no Rust, no
Cargo and no compiler needed. Building from source is described further down.

Repository: <https://github.com/AkshitGupta2002/muxito>

## Prerequisites

| | |
| --- | --- |
| Operating system | Linux x86_64 (WSL 2 works), macOS 11+ (Apple Silicon, Intel) or Windows 10/11 x86_64 |
| For local monitoring | tmux and a running tmux server |
| For remote monitoring | an OpenSSH client (`ssh`) on the machine running muxito |
| On monitored remote hosts | tmux, Linux `/proc`, a POSIX shell; `nvidia-smi` only for GPU numbers |
| Optional GPU metrics | NVIDIA driver with NVML locally |
| For the one-command install | `curl`, `tar` and `sha256sum` (or `shasum`) |
| For installing from source | Rust 1.85 or newer with `cargo`; nothing else (no C compiler) |
| For `install.ps1` (Windows) | PowerShell 5.1 or PowerShell 7; no administrator rights |
| Never required | root, Python, a database, a browser, an agent on remote hosts |

On Ubuntu/Debian:

```bash
sudo apt-get update
sudo apt-get install -y tmux openssh-client
```

For the Rust toolchain only, when you build from source:

```bash
curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs | sh
# non-interactive, without touching your shell profile:
curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs \
  | sh -s -- -y --no-modify-path --profile minimal
```

`rustup` installs into your home directory and needs no root. Open a new shell
or run `export PATH="$HOME/.cargo/bin:$PATH"`. Distribution packages of
`rustc`/`cargo` also work if they are 1.85 or newer. A C compiler is not
needed: the only native library muxito uses (NVML) is loaded at runtime.

## Quick install (Linux and macOS)

One command, no Rust, no Cargo:

```bash
curl -fsSL https://raw.githubusercontent.com/AkshitGupta2002/muxito/main/install.sh | sh
```

On Windows use PowerShell (see [Windows: install.ps1](#windows-installps1)):

```powershell
irm https://raw.githubusercontent.com/AkshitGupta2002/muxito/main/install.ps1 | iex
```

### What the Unix script does

```bash
curl -fsSL https://raw.githubusercontent.com/AkshitGupta2002/muxito/main/install.sh | sh
```

What `install.sh` does:

1. detects the operating system and CPU architecture (Linux x86_64; macOS
   Apple Silicon and Intel; WSL 2 counts as Linux; other systems are refused
   with an explanation that points Windows users at `install.ps1`);
2. finds the latest release on GitHub (or uses the tag given with `--version`);
3. downloads `muxito-<tag>-<platform>.tar.gz` (`linux-x86_64`,
   `linux-x86_64-nogpu`, `macos-arm64`, `macos-x86_64`) and its published
   `.sha256` file over HTTPS;
4. verifies the SHA-256 checksum and refuses to continue on a mismatch;
5. inspects the archive (expected top-level directory, regular files only, no
   absolute paths or `..`) before extracting it;
6. checks that the binary can run here — glibc version and, via `ldd`, missing
   shared libraries;
7. installs the binary atomically as `~/.local/bin/muxito`, replacing an older
   muxito installation and refusing to overwrite anything that is not a muxito
   binary;
8. runs `muxito --version` and reports whether `tmux`/`ssh` are present and
   whether the install directory is on your `PATH`.

It never uses `sudo`, never installs system packages, never edits your shell
profile and never compiles from source. Temporary files are removed on exit,
including after failures; a failed download or verification leaves an existing
installation untouched.

### Options

| Option | Effect |
| --- | --- |
| `--version <TAG>` | install a specific release, for example `--version v0.3.0` (or `0.3.0`); a pre-release needs its tag, for example `v0.3.0-rc.2` |
| `--no-gpu` | install the build without NVIDIA/NVML support |
| `--dir <PATH>` | install into `<PATH>` instead of `~/.local/bin` |
| `-h`, `--help` | show usage |

The environment variables `MUXITO_VERSION`, `MUXITO_NO_GPU=1` and
`MUXITO_INSTALL_DIR` act as defaults for the same options.

When the installer runs through `sh -s`, pass options after `--`:

```bash
curl -fsSL https://raw.githubusercontent.com/AkshitGupta2002/muxito/main/install.sh \
  | sh -s -- --version v0.3.0
curl -fsSL https://raw.githubusercontent.com/AkshitGupta2002/muxito/main/install.sh \
  | sh -s -- --no-gpu --dir "$HOME/bin"
```

### Pre-release versions (release candidates)

Tags with a SemVer pre-release suffix, for example `v0.3.0-rc.2`, are published
as **GitHub pre-releases**. GitHub never marks a pre-release as "latest", so
the installer's default (the `/releases/latest` endpoint) keeps choosing the
latest stable release (`v0.2.0` while 0.3.0 is a candidate). To install a
pre-release, name its tag — and take the installer from that tag so the script
matches the release it installs:

```bash
curl -fsSL https://raw.githubusercontent.com/AkshitGupta2002/muxito/v0.3.0-rc.2/install.sh \
  | sh -s -- --version v0.3.0-rc.2
```

```powershell
# Windows: the installer of the pre-release, pinned to the same version
irm https://raw.githubusercontent.com/AkshitGupta2002/muxito/v0.3.0-rc.2/install.ps1 -OutFile install.ps1
powershell -ExecutionPolicy Bypass -File install.ps1 -Version v0.3.0-rc.2
```

The archives keep the usual names (`muxito-v0.3.0-rc.2-linux-x86_64.tar.gz`,
`…-macos-arm64.tar.gz`, `…-windows-x86_64.zip`, …) and are attached to the
pre-release with their `.sha256` files and `SHA256SUMS`.

### Inspect before running

```bash
curl -fsSL -o install.sh https://raw.githubusercontent.com/AkshitGupta2002/muxito/main/install.sh
less install.sh
sh install.sh
```

### PATH for `~/.local/bin`

If `muxito` is not found after installing into `~/.local/bin`, add that
directory to your shell profile yourself (the installer only prints the
commands):

```bash
# bash
echo 'export PATH="$HOME/.local/bin:$PATH"' >> ~/.bashrc
# zsh
echo 'export PATH="$HOME/.local/bin:$PATH"' >> ~/.zshrc
# fish
fish_add_path ~/.local/bin
```

Then open a new terminal, or run `export PATH="$HOME/.local/bin:$PATH"` in the
current one, and check with `command -v muxito`.

## Manual download (no script)

Every version tag (`v0.3.0`, …) publishes two archives on the GitHub Releases
page:

| File | Contents |
| --- | --- |
| `muxito-v0.3.0-linux-x86_64.tar.gz` | `muxito` with NVML support, `LICENSE`, `README.md`, `CHANGELOG.md`, `INSTALL.txt` |
| `muxito-v0.3.0-linux-x86_64-nogpu.tar.gz` | the same, built with `--no-default-features` |
| `muxito-v0.3.0-macos-arm64.tar.gz` | macOS Apple Silicon build |
| `muxito-v0.3.0-macos-x86_64.tar.gz` | macOS Intel build |
| `muxito-v0.3.0-windows-x86_64.zip` | `muxito.exe` (remote monitoring only) |
| `*.sha256` | SHA-256 of the matching archive |
| `SHA256SUMS` | all checksums (`sha256sum -c SHA256SUMS`) |

```bash
sha256sum -c muxito-v0.3.0-linux-x86_64.tar.gz.sha256
tar -xzf muxito-v0.3.0-linux-x86_64.tar.gz
mkdir -p ~/.local/bin
install -m 755 muxito-v0.3.0-linux-x86_64/muxito ~/.local/bin/muxito
muxito --version
```

## Build from source

```bash
# Method A — clone and install
git clone https://github.com/AkshitGupta2002/muxito.git
cd muxito
cargo install --path . --locked      # installs ~/.cargo/bin/muxito

# Method B — install directly from GitHub
cargo install --git https://github.com/AkshitGupta2002/muxito.git --locked
cargo install --git https://github.com/AkshitGupta2002/muxito.git --tag v0.3.0 --locked

# Method C — without NVIDIA/NVML support (either route)
cargo install --path . --locked --no-default-features
```

The no-GPU binary behaves identically, except that GPU columns show `N/A` and
`libnvidia-ml` is never loaded — about 22 MiB less resident memory on a
machine with an NVIDIA driver. `cargo install` compiles the release profile
(`opt-level = "s"`, LTO, one codegen unit, strip, panic=abort → ~1.4 MiB) and
copies the binary to `~/.cargo/bin/muxito` (or `$CARGO_HOME/bin`) for your
user only.

## Windows: install.ps1

```powershell
irm https://raw.githubusercontent.com/AkshitGupta2002/muxito/main/install.ps1 | iex
```

The script (PowerShell 5.1 and 7) resolves the latest release (or `-Version
v0.3.0`), downloads `muxito-<tag>-windows-x86_64.zip` over HTTPS, verifies the
published SHA-256, inspects the archive before extracting it, installs
`muxito.exe` into `%LOCALAPPDATA%\Programs\muxito` (or `-Dir`), refuses to replace a file that is
not a muxito binary and checks `muxito --version`. It needs no administrator
rights and changes no machine-wide settings.

| Option | Effect |
| --- | --- |
| `-Version <TAG>` | install a specific release |
| `-Dir <PATH>` | install directory |
| `-AddToPath` | append the directory to the *user* PATH |
| `-Archive <ZIP> -Checksum <FILE>` | install from a local archive (offline) |
| `-Help` | show usage |

Read it first if you prefer:

```powershell
irm https://raw.githubusercontent.com/AkshitGupta2002/muxito/main/install.ps1 -OutFile install.ps1
notepad install.ps1
powershell -ExecutionPolicy Bypass -File install.ps1
```

### PowerShell execution policy

On a default Windows installation the PowerShell execution policy is
`Restricted`, so running the downloaded script directly is refused:

```text
.\install.ps1 : File ...\install.ps1 cannot be loaded because running scripts
is disabled on this system.
```

Two ways that work without changing the machine's policy:

```powershell
# 1. Run it in a process that bypasses the policy for this invocation only
powershell -ExecutionPolicy Bypass -File .\install.ps1

# 2. Or pipe the download into the current session, which is not a script file
irm https://raw.githubusercontent.com/AkshitGupta2002/muxito/main/install.ps1 | iex
```

`-ExecutionPolicy Bypass` on the `powershell` command line applies to that one
process; `install.ps1` itself never touches the execution policy, and the
installer needs no administrator rights either way. In the **Windows
PowerShell 7** (`pwsh`) prompt the same command is
`pwsh -ExecutionPolicy Bypass -File .\install.ps1`.

### After installing: PATH in PowerShell and in Git Bash

`install.ps1` installs `muxito.exe` to `%LOCALAPPDATA%\Programs\muxito` and
prints the line to use it in the current PowerShell session:

```powershell
$env:Path = "$env:LOCALAPPDATA\Programs\muxito;$env:Path"
```

With `-AddToPath` it appends the directory to the *user* `PATH`; shells that
were already open (and Git Bash windows that started before the change) keep
the old `PATH` until they are restarted.

Git Bash does **not** get that directory from the Windows user `PATH` of an
already running session, so `muxito` can report `bash: muxito: command not
found` right after a successful install. Add it for the current Git Bash
window:

```bash
export PATH="$LOCALAPPDATA/Programs/muxito:$PATH"
muxito --version
```

or open a new Git Bash window (it reads the updated user `PATH` at start), or
call the absolute path `"$LOCALAPPDATA/Programs/muxito/muxito.exe"`.

If `ssh.exe` is missing, the installer explains how to enable the OpenSSH
client (`Add-WindowsCapability -Online -Name OpenSSH.Client~~~~0.0.1.0` in an
elevated PowerShell); without it muxito cannot reach remote hosts. Putting the
installation directory on the PATH is left to you (`-AddToPath` or the
Environment Variables dialog); the installer prints the line for the current
session.

## Binary compatibility

The Linux archives are built on `ubuntu-22.04` for x86_64 and are dynamically
linked against its glibc (2.35). They run on x86_64 Linux systems with glibc
2.35 or newer (Ubuntu 22.04+, Debian 12+, RHEL/Rocky 9+) and need no Rust, no
Cargo and no other libraries; NVML is loaded only at runtime, and only when
GPU monitoring is enabled. On an older glibc the installer stops with a clear
message; build from source there.

The macOS archives are built on GitHub's Apple Silicon runners (arm64 native,
Intel cross-compiled) and need macOS 11 or newer. They are **unsigned and not
notarised**: Gatekeeper may ask for confirmation the first time the binary is
run. The installer does not remove quarantine attributes or bypass Gatekeeper.

The Windows executable is built for `x86_64-pc-windows-msvc` and is
**unsigned**; Windows SmartScreen may ask for confirmation the first time.

There are no ARM64 Linux archives in 0.3.0; build from source for that.
Unsupported platforms (Windows on ARM, other architectures) are refused by
the installers instead of downloading a binary that cannot run.

## Verify

```bash
muxito --version     # muxito 0.3.0
muxito --help        # options, subcommands, --host / --hosts / --port
muxito list          # your tmux sessions, if a tmux server is running
```

`muxito list` with no tmux server running prints an empty table and a note from
tmux; that is expected, not an installation error. Continue with the
[user manual](user-manual.md#2-first-run).

## PATH troubleshooting

This section applies to Cargo installs (build from source); for the standalone
binary see the `~/.local/bin` section under "Quick install" above, and the
Windows/Git Bash notes under
[Windows: install.ps1](#after-installing-path-in-powershell-and-in-git-bash).

After `cargo install --path .`, `muxito` may still report
`muxito: command not found`. That usually means `~/.cargo/bin` is not on your
`PATH`:

```bash
$ command -v muxito              # nothing, or a copy you forgot about
$ ls -l ~/.cargo/bin/muxito      # the binary is there
```

```bash
export PATH="$HOME/.cargo/bin:$PATH"     # this shell only

# or permanently, for bash:
echo 'export PATH="$HOME/.cargo/bin:$PATH"' >> ~/.bashrc

# for zsh:
echo 'export PATH="$HOME/.cargo/bin:$PATH"' >> ~/.zshrc

# for fish:
fish_add_path ~/.cargo/bin
```

Notes:

- A new login or interactive shell picks the change up; some shells read their
  profile only as a login shell (`bash -l`).
- If `cargo install` reported a different location, use that directory instead.
- If `muxito --version` shows an older version, another `muxito` earlier in
  your `PATH` is winning: `type -a muxito` lists every match in order. Remove
  the stale copy or put `~/.cargo/bin` first.
- In containers, IDEs or `sudo -i` shells `~/.cargo/bin` may not be on `PATH`
  at all; use the absolute path there.

## Updating

```bash
# one-command install: run the same command again (latest), or pin a version
curl -fsSL https://raw.githubusercontent.com/AkshitGupta2002/muxito/main/install.sh | sh
curl -fsSL https://raw.githubusercontent.com/AkshitGupta2002/muxito/main/install.sh | sh -s -- --version v0.3.0

# build from source
cd muxito && git pull
cargo install --path . --force --locked

# direct GitHub install
cargo install --git https://github.com/AkshitGupta2002/muxito.git --force --locked
cargo install --git https://github.com/AkshitGupta2002/muxito.git --tag v0.3.0 --force --locked

# manual download: download, verify and install the new archive again
```

An existing `~/.local/bin/muxito` is replaced atomically; `--force` does the
same for Cargo installs. muxito keeps no state, cache or configuration, so
updating means replacing the executable.

## Uninstalling

```bash
rm ~/.local/bin/muxito       # one-command install or manual download
cargo uninstall muxito       # build from source (~/.cargo/bin/muxito)
```

On Windows delete `%LOCALAPPDATA%\Programs\muxito\muxito.exe` (or your `-Dir`); there is no
configuration, cache or data directory to remove.

There are no configuration, cache or data directories to remove. If you added
a `PATH` line to your shell profile, remove that as well.

No crates.io, Homebrew, APT, Snap or other package-manager packages exist for
muxito at this time.
