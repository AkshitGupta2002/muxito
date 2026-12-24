#!/bin/sh
# Regenerate the text renders in this directory (overview.txt, grid.txt,
# inspector.txt) from the release binary.
#
#   cargo build --release && sh docs/assets/capture-text.sh
#
# It starts two *isolated* tmux servers on private sockets under /tmp:
#   - the demo server, holding five synthetic sessions that only print
#     placeholder lines ("Iteration 12 complete", "compiling crate 24 ..."),
#   - the TUI server, in which muxito runs at a fixed 140x40 size so that
#     `tmux capture-pane` can save the rendered screen as plain text.
# Your own tmux sessions are never touched, and the servers are removed again.
# The machine hostname is replaced by "localhost" in the saved files.
set -u

BIN=${BIN:-target/release/muxito}
OUTDIR=$(dirname "$0")
TAG=$$
DEMO="/tmp/muxito-shot-demo-$TAG.sock"
TUI="/tmp/muxito-shot-tui-$TAG.sock"

cleanup() {
    tmux -S "$TUI" kill-server 2>/dev/null
    tmux -S "$DEMO" kill-server 2>/dev/null
    rm -f "$DEMO" "$TUI"
}
trap cleanup EXIT INT TERM

if [ ! -x "$BIN" ]; then
    echo "binary not found: $BIN (run: cargo build --release)" >&2
    exit 1
fi

burst() {
    # $1 = session name, $2 = command body started after a 45-line burst
    tmux -S "$DEMO" new-session -d -s "$1" -x 100 -y 30 \
        "sh -c 'i=1; while [ \$i -le 45 ]; do echo \"$1 step \$i started\"; i=\$((i+1)); done; $2'"
}

burst simulation 'sleep 600'
burst preprocessing 'n=1; while :; do echo "preprocessing batch $n"; n=$((n+1)); i=0; while [ $i -lt 60000 ]; do i=$((i+1)); done; sleep 1; done'
burst experiment 'n=1; while [ $n -le 400 ]; do echo "Iteration $n complete"; echo "Progress: $((n % 100))%"; n=$((n+1)); sleep 2; done'
burst build 'n=1; while [ $n -le 400 ]; do echo "compiling crate $n (release)"; n=$((n+1)); sleep 1; done'
burst backend 'echo "error: database connection refused"; sleep 600'
tmux -S "$DEMO" split-window -t backend -d 'sh -c "echo worker ready; sleep 600"'
sleep 2

tmux -S "$TUI" new-session -d -s tui -x 140 -y 40 \
    "exec env TERM=xterm-256color \"$BIN\" --no-gpu --socket $DEMO"
sleep 9

send() { tmux -S "$TUI" send-keys -t tui:0 "$@"; }
save() { tmux -S "$TUI" capture-pane -p -t tui:0 | sed "s/$(hostname)/localhost/g" > "$OUTDIR/$1"; }
# Select a session through the filter (deterministic), optionally pin it, and
# clear the filter again; the selection stays on that session.
pick() {
    send '/'; sleep 0.5
    send -l "$1"; sleep 0.5
    send 'Enter'; sleep 0.5
    if [ "${2:-}" = pin ]; then send 'p'; sleep 0.5; fi
    send 'Escape'; sleep 0.5
}

send 'n'; sleep 1
pick experiment
sleep 4
save overview.txt

pick backend pin
pick build pin
pick experiment pin
send '2'; sleep 6
save grid.txt

send 'Right'; sleep 0.5
send 'Right'; sleep 0.5
send 'Enter'; sleep 5
save inspector.txt

send 'q'
sleep 1
echo "wrote $OUTDIR/overview.txt $OUTDIR/grid.txt $OUTDIR/inspector.txt"
