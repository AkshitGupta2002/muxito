#!/bin/sh
# Live SSH tests: the real OpenSSH client against a real SSH server.
#
# Starts a throw-away SSH server (tests/support/ssh_test_server.py: paramiko,
# ordinary user, random port, temporary host/client keys) and an isolated tmux
# server, then runs tests/ssh_live.rs with tests/ssh_live_test.sh's exports:
# password authentication, key authentication, a key passphrase, a custom
# port, host-key verification (accept, reuse, refuse a changed key), a rejected
# password, collection cycles and a pane capture over one reused connection.
#
#   sh tests/ssh_live_test.sh
#
# Requirements: ssh, ssh-keygen, tmux, python3 with paramiko. On Ubuntu/Debian:
#
#   sudo apt-get install openssh-client tmux python3-paramiko
#
# Everything happens in a temporary directory. No real host, no real
# credential and no existing tmux session is touched; the temporary server and
# tmux server are stopped and removed at the end.

set -eu

ROOT=$(CDPATH= cd -- "$(dirname -- "$0")/.." && pwd)
SERVER="$ROOT/tests/support/ssh_test_server.py"

missing=""
for tool in ssh ssh-keygen tmux python3; do
    command -v "$tool" >/dev/null 2>&1 || missing="$missing $tool"
done
if [ -n "$missing" ]; then
    echo "ssh_live_test: missing required tools:$missing" >&2
    exit 2
fi
if ! python3 -c 'import paramiko' >/dev/null 2>&1; then
    echo "ssh_live_test: python3 cannot import paramiko (install python3-paramiko)" >&2
    exit 2
fi

WORK=$(mktemp -d "${TMPDIR:-/tmp}/muxito-ssh-live.XXXXXX") || exit 1
SERVER_PID=""
cleanup() {
    if [ -n "$SERVER_PID" ]; then
        kill "$SERVER_PID" 2>/dev/null || true
        wait "$SERVER_PID" 2>/dev/null || true
    fi
    if [ -d "$WORK/tmux" ]; then
        TMUX_TMPDIR="$WORK/tmux" tmux kill-server 2>/dev/null || true
    fi
    rm -rf -- "$WORK"
}
trap cleanup 0
trap 'cleanup; exit 129' HUP
trap 'cleanup; exit 130' INT
trap 'cleanup; exit 143' TERM

PASSWORD='live-pw-123'
PASSPHRASE='live-passphrase-9'

# --- temporary keys ---------------------------------------------------------

ssh-keygen -q -t rsa -b 2048 -N '' -f "$WORK/host_rsa"
ssh-keygen -q -t ed25519 -N '' -f "$WORK/id_plain"
ssh-keygen -q -t ed25519 -N "$PASSPHRASE" -f "$WORK/id_enc"

# --- isolated tmux server (the "remote" side runs on this machine) ----------

mkdir -p "$WORK/tmux"
TMUX_TMPDIR="$WORK/tmux" tmux new-session -d -s live \
    'printf "live-pane-marker\n"; sleep 300'
PANE=$(TMUX_TMPDIR="$WORK/tmux" tmux list-panes -a -F '#{pane_id}' | head -n 1)

# --- askpass helpers (throw-away credentials for the local test server) -----

cat > "$WORK/askpass.sh" <<EOF
#!/bin/sh
case "\$1" in
  *password*) printf '%s\n' '$PASSWORD' ;;
  *passphrase*) printf '%s\n' '$PASSPHRASE' ;;
  *) printf 'yes\n' ;;
esac
EOF
cat > "$WORK/bad-askpass.sh" <<'EOF'
#!/bin/sh
case "$1" in
  *passphrase*) printf '%s\n' 'wrong-passphrase' ;;
  *password*) printf '%s\n' 'wrong-password' ;;
  *) printf 'no\n' ;;
esac
EOF
chmod 700 "$WORK/askpass.sh" "$WORK/bad-askpass.sh"

# --- start the SSH server ---------------------------------------------------

TMUX_TMPDIR="$WORK/tmux" python3 "$SERVER" \
    --bind 127.0.0.1 --port 0 --port-file "$WORK/port" \
    --user muxito --password "$PASSWORD" \
    --authorized-key "$WORK/id_plain.pub" \
    --authorized-key "$WORK/id_enc.pub" \
    --host-key "$WORK/host_rsa" \
    --log "$WORK/sshd.log" > "$WORK/server.out" 2>&1 &
SERVER_PID=$!

PORT=""
i=0
while [ $i -lt 100 ]; do
    if [ -s "$WORK/port" ]; then
        PORT=$(cat "$WORK/port")
        break
    fi
    i=$((i + 1))
    sleep 0.1
done
if [ -z "$PORT" ]; then
    echo "ssh_live_test: the test SSH server did not start:" >&2
    cat "$WORK/server.out" >&2
    exit 1
fi
echo "ssh_live_test: test server muxito@127.0.0.1:$PORT, pane $PANE"

# --- run the tests ----------------------------------------------------------

MUXITO_TEST_SSH_TARGET="muxito@127.0.0.1" \
MUXITO_TEST_SSH_PORT="$PORT" \
MUXITO_TEST_SSH_ASKPASS="$WORK/askpass.sh" \
MUXITO_TEST_SSH_BAD_ASKPASS="$WORK/bad-askpass.sh" \
MUXITO_TEST_SSH_KEY="$WORK/id_plain" \
MUXITO_TEST_SSH_ENCRYPTED_KEY="$WORK/id_enc" \
MUXITO_TEST_SSH_PANE="$PANE" \
MUXITO_TEST_SSH_LOG="$WORK/sshd.log" \
    cargo test --locked --manifest-path "$ROOT/Cargo.toml" --test ssh_live \
    -- --test-threads=1 --nocapture
