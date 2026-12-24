#!/bin/sh
# Lightweight, reproducible measurements for the muxito release binary.
#
#   sh benchmarks/measure.sh
#
# It starts an *isolated* tmux server on a private socket under /tmp, creates
# N sleeping sessions (default 5), measures
#   1. one-shot CLI wall time and peak RSS (`list`), and
#   2. interactive dashboard RSS and CPU utilisation over a few seconds,
# then kills the isolated server again. The user's own tmux sessions are
# never touched. Requirements: tmux, script (util-linux), /usr/bin/time, awk.
set -u

BIN=${BIN:-target/release/muxito}
N=${N:-5}
TAG=$$
SOCK="/tmp/muxito-bench-$TAG.sock"
TUI_OUT="/tmp/muxito-bench-$TAG.tui"

cleanup() {
    tmux -S "$SOCK" kill-server 2>/dev/null
    rm -f "$SOCK" "$TUI_OUT"
}
trap cleanup EXIT INT TERM

if [ ! -x "$BIN" ]; then
    echo "binary not found: $BIN (run: cargo build --release)" >&2
    exit 1
fi
if ! command -v tmux >/dev/null 2>&1; then
    echo "tmux is required for the end-to-end measurements" >&2
    exit 1
fi

echo "== environment"
echo "host: $(uname -srm)"
echo "cores: $(getconf _NPROCESSORS_ONLN)   processes on host: $(ls -d /proc/[0-9]* | wc -l)"
echo "binary: $BIN ($(wc -c < "$BIN") bytes)"
echo "sessions created for the measurement: $N"
echo

echo "== starting isolated tmux server on $SOCK"
i=0
while [ "$i" -lt "$N" ]; do
    tmux -S "$SOCK" new-session -d -s "bench$i" "sleep 600" || exit 1
    i=$((i + 1))
done

echo
echo "== one-shot CLI: muxito --no-gpu --socket <sock> list"
if [ -x /usr/bin/time ]; then
    /usr/bin/time -v "$BIN" --no-gpu --socket "$SOCK" list 2>&1 >/dev/null | \
        grep -E "Elapsed \(wall clock\)|Maximum resident set size|User time|System time"
else
    start=$(date +%s%N)
    "$BIN" --no-gpu --socket "$SOCK" list >/dev/null
    end=$(date +%s%N)
    echo "wall: $(( (end - start) / 1000000 )) ms (install GNU time for RSS)"
fi

echo
echo "== interactive dashboard (pty via script): RSS and CPU over 6 s"
( sleep 12; printf 'q' ) | \
    script -q -e -c "stty rows 32 cols 120; exec \"$BIN\" --no-gpu --socket \"$SOCK\"" "$TUI_OUT" \
    >/dev/null 2>&1 &
sleep 3
PID=$(pgrep -n -f "muxito --no-gpu --socket $SOCK" || true)
if [ -z "$PID" ]; then
    echo "interactive dashboard did not start" >&2
    exit 1
fi
HZ=$(getconf CLK_TCK)
RSS1=$(awk '/VmRSS/{print $2}' "/proc/$PID/status")
T1=$(awk '{print $14+$15}' "/proc/$PID/stat")
W1=$(date +%s%N)
sleep 6
RSS2=$(awk '/VmRSS/{print $2}' "/proc/$PID/status")
T2=$(awk '{print $14+$15}' "/proc/$PID/stat")
W2=$(date +%s%N)
echo "VmRSS: $RSS1 kB -> $RSS2 kB"
awk -v t1="$T1" -v t2="$T2" -v hz="$HZ" -v w1="$W1" -v w2="$W2" 'BEGIN {
    cpu = ((t2 - t1) / hz) / ((w2 - w1) / 1e9) * 100.0;
    printf "CPU over 6 s: %.2f%% of one logical core (%d ticks, %d Hz)\n", cpu, t2 - t1, hz;
}'
wait

echo
echo "== done (isolated tmux server cleaned up)"
