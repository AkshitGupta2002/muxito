# Installation

muxito is a single executable. There is no installer, no service to register
and nothing to configure. You can install it from source with Cargo, or
download a ready-made Linux binary from the release page.

Replace `AkshitGupta2002` below with the GitHub account that hosts the repository:
`https://github.com/AkshitGupta2002/muxito`.

## Prerequisites

| | |
| --- | --- |
| Operating system | Linux (x86_64 built and tested; WSL 2 works). macOS and BSD are not supported. |
| For local monitoring | tmux and a running tmux server |
| For remote monitoring | an OpenSSH client (`ssh`) on the machine running muxito |
| On monitored remote hosts | tmux, Linux `/proc`, a POSIX shell; `nvidia-smi` only for GPU numbers |
| Optional GPU metrics | NVIDIA driver with NVML locally |
| For installing from source | Rust 1.85 or newer with `cargo`; nothing else (no C compiler) |
| Never required | root, Python, a database, a browser, an agent on remote hosts |

On Ubuntu/Debian:

```bash
sudo apt-get update
sudo apt-get install -y tmux openssh-client
```

For the Rust toolchain only, when you install from source:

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

## Method A — clone and install

```bash
git clone https://github.com/AkshitGupta2002/muxito.git
cd muxito
cargo install --path . --locked      # installs ~/.cargo/bin/muxito
muxito
```

## Method B — install directly from GitHub

```bash
cargo install --git https://github.com/AkshitGupta2002/muxito.git --locked
muxito
```

For a specific release, pin the tag:

```bash
cargo install --git https://github.com/AkshitGupta2002/muxito.git --tag v0.2.0 --locked
```

## Method C — build without GPU support

```bash
git clone https://github.com/AkshitGupta2002/muxito.git
cd muxito
cargo install --path . --locked --no-default-features
muxito
```

The binary behaves identically, except that GPU columns show `N/A` and
`libnvidia-ml` is never loaded — about 22 MiB less resident memory on a
machine with an NVIDIA driver. `cargo install --git ... --no-default-features`
works the same way.

`cargo install` compiles the release profile (`opt-level = "s"`, LTO, one
codegen unit, strip, panic=abort → ~1.4 MiB) and copies the binary to
`~/.cargo/bin/muxito` (or `$CARGO_HOME/bin`). It installs for your user only.

## Method D — standalone release binary (no Rust required)

Every version tag (`v0.2.0`, …) publishes two archives on the GitHub Releases
page of the repository:

| File | Contents |
| --- | --- |
| `muxito-v0.2.0-linux-x86_64.tar.gz` | `muxito` with NVML support, plus `LICENSE`, `README.md`, `CHANGELOG.md`, `INSTALL.txt` |
| `muxito-v0.2.0-linux-x86_64-nogpu.tar.gz` | the same, built with `--no-default-features` |
| `muxito-v0.2.0-linux-x86_64.tar.gz.sha256` | SHA-256 of the archive |
| `muxito-v0.2.0-linux-x86_64-nogpu.tar.gz.sha256` | SHA-256 of the archive |
| `SHA256SUMS` | both checksums in one file (`sha256sum -c SHA256SUMS`) |

```bash
sha256sum -c muxito-v0.2.0-linux-x86_64.tar.gz.sha256
tar -xzf muxito-v0.2.0-linux-x86_64.tar.gz
mkdir -p ~/.local/bin
install -m 755 muxito-v0.2.0-linux-x86_64/muxito ~/.local/bin/muxito
muxito --version
```

### PATH for `~/.local/bin`

If `muxito` is not found after installing into `~/.local/bin`, add that
directory to your shell profile:

```bash
# bash
echo 'export PATH="$HOME/.local/bin:$PATH"' >> ~/.bashrc
# zsh
echo 'export PATH="$HOME/.local/bin:$PATH"' >> ~/.zshrc
# fish
fish_add_path ~/.local/bin
```

Open a new terminal, or `export PATH="$HOME/.local/bin:$PATH"` in the current
one, and check with `command -v muxito`.

### Binary compatibility

The archives are built on GitHub's `ubuntu-latest` runner for x86_64 and are
dynamically linked against its glibc (2.39). They run on x86_64 Linux systems
with that glibc or newer and need no Rust, no Cargo and no other libraries;
NVML is loaded only at runtime, and only when GPU monitoring is enabled. On
older distributions, or on other architectures, build from source.

## PATH troubleshooting

This applies to Cargo installs (methods A–C); for the standalone binary see
the `~/.local/bin` PATH section under method D above.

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

## Verify

```bash
muxito --version     # muxito 0.2.0
muxito --help        # options, subcommands, --host / --hosts / --port
muxito list          # your tmux sessions, if a tmux server is running
```

`muxito list` with no tmux server running prints an empty table and a note from
tmux; that is expected, not an installation error. Continue with the
[user manual](user-manual.md#2-first-run).

## Updating

```bash
# source install (method A or C)
cd muxito && git pull
cargo install --path . --force --locked
muxito --version

# direct GitHub install (method B)
cargo install --git https://github.com/AkshitGupta2002/muxito.git --force --locked
cargo install --git https://github.com/AkshitGupta2002/muxito.git --tag v0.2.0 --force --locked

# standalone binary (method D)
sha256sum -c muxito-vX.Y.Z-linux-x86_64.tar.gz.sha256
tar -xzf muxito-vX.Y.Z-linux-x86_64.tar.gz
install -m 755 muxito-vX.Y.Z-linux-x86_64/muxito ~/.local/bin/muxito
```

`--force` replaces an already installed binary of the same name; `--locked`
makes the build use the committed `Cargo.lock`. muxito keeps no state, cache or
configuration, so updating means replacing the executable.

## Uninstalling

```bash
cargo uninstall muxito       # removes ~/.cargo/bin/muxito
rm -f ~/.local/bin/muxito    # if you installed a standalone binary
```

Verify with `ls ~/.cargo/bin ~/.local/bin`. There are no configuration, cache
or data directories to remove. If you added a `PATH` line to your shell
profile, remove that as well.

No crates.io, Homebrew, APT, Snap or other package-manager packages exist for
muxito at this time.
