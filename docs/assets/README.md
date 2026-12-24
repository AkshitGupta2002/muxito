# Screenshots and dashboard captures

This directory holds captures of the running dashboard.

## What is in here

| File | What it is |
| --- | --- |
| `overview.txt` | the Overview view (session table plus selected-pane preview) |
| `grid.txt` | the Live Grid with three pinned sessions |
| `inspector.txt` | the Session Inspector for one session |
| `capture-text.sh` | the script that produced the three files above |

Status of the screenshots planned for the public documentation:

| Wanted shot | Status |
| --- | --- |
| Overview | captured as text (`overview.txt`) |
| Live Grid | captured as text (`grid.txt`) |
| Session Inspector | captured as text (`inspector.txt`) |
| Local and remote monitoring (`HOST` column, two hosts) | not captured: needs a second reachable host; capture it with a placeholder SSH target or an anonymised host |
| GPU monitoring (VRAM columns, GPU gauges) | not captured: needs a machine with an NVIDIA GPU; capture it with a synthetic CUDA workload |

The last two need a PNG screenshot from a real terminal, taken by a maintainer
on a machine that has the hardware or a second host, and checked against the
privacy list below before it is published.

The three `.txt` files are **genuine captures** of muxito 0.2.0 rendered by
`ratatui`: the binary is started inside a 140×40 tmux pane, and
`tmux capture-pane -p` saves that pane as plain text after the script has driven
the keyboard. Colours, bold and reverse video do not survive plain-text
capture, so the files show the layout and content but not the palette.

The workload is synthetic: five sessions named `simulation`, `preprocessing`,
`experiment`, `build` and `backend` that print placeholder lines
(`Iteration 12 complete`, `compiling crate 24 (release)`) or sleep. No real
workload, path, username or hostname appears in them; the machine hostname was
replaced by `localhost` in the captured header and `HOST` column, and that is
the only edit made to the captured text.

A PNG screenshot of a real terminal has not been committed yet. The section
below explains how to take one.

## Regenerating the text captures

```bash
cargo build --release
sh docs/assets/capture-text.sh
```

The script creates two isolated tmux servers on private sockets under `/tmp`
(one for the demo sessions, one for the TUI), sends the same keys a person
would, writes the three files and removes both servers. Your own tmux sessions
are not touched. Requirements: `tmux`, `script`-free POSIX shell. It takes
about 40 seconds.

## Taking a PNG screenshot

For a README hero image, capture a real terminal rather than the text files:

1. Start a **synthetic** demo server on a private socket, for example:

   ```bash
   SOCK=/tmp/muxito-demo.sock
   tmux -S "$SOCK" new-session -d -s simulation 'sleep 600'
   tmux -S "$SOCK" new-session -d -s build \
     'sh -c "n=1; while :; do echo compiling crate $n; n=\$((n+1)); sleep 1; done"'
   tmux -S "$SOCK" new-session -d -s backend \
     'sh -c "echo starting service; echo error: database connection refused; sleep 600"'
   ```

2. Run `./target/release/muxito --socket "$SOCK"` in a terminal of at least
   120×32 columns (add `--no-gpu` if the machine has no GPU).
3. Press `1`, `2` and `3` to capture the three views; `?` shows the help
   overlay; `z` expands the preview.
4. Take the screenshot with your terminal's own feature or a screenshot tool
   (`scrot`, `gnome-screenshot`, `grim`, the Windows/WSL screenshot tool, ...).
5. Save it here as `overview.png`, `grid.png`, `inspector.png` and reference
   it from `README.md`.
6. Kill the demo server: `tmux -S "$SOCK" kill-server`.

### What must not end up in a public screenshot

- real research or production terminal output (use placeholder workloads);
- paths containing your username or home directory (`pwd` inside a pane shows
  the pane's path in the Inspector);
- your machine hostname (it appears in the header and in the `HOST` column —
  blank it out or use a scratch host);
- SSH destinations, user names, IP addresses, keys or tokens;
- anything from `~/.ssh`, shell history or environment files.

If a capture contains any of these, do not publish it — regenerate it with
placeholder sessions instead.
