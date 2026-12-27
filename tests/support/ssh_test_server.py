#!/usr/bin/env python3
"""Throw-away SSH server for the live tests in `tests/ssh_live.rs`.

Runs as an ordinary user (no root, no sshd, no system configuration) and
speaks enough of the SSH protocol for real OpenSSH clients to authenticate
and run commands:

* password authentication against one test password,
* public-key authentication against the given `.pub` files,
* an "exec" request that runs the command string with `/bin/sh -c` - exactly
  like sshd hands the client's command to the login shell,
* stdout over the channel, stderr as SSH stderr data, stdin from the channel.

It is a *test* tool: start it through `tests/ssh_live_test.sh`, which creates
temporary keys, starts an isolated tmux server and runs the Rust tests.

Requires Python 3 and paramiko (Ubuntu/Debian: `python3-paramiko`).
"""
import argparse
import base64
import os
import socket
import subprocess
import sys
import threading

import paramiko


class Server(paramiko.ServerInterface):
    def __init__(self, opts):
        self.opts = opts
        self.exec_command = None
        self.event = threading.Event()

    def log(self, msg):
        line = f"{msg}\n"
        with open(self.opts.log, "a", encoding="utf-8") as fh:
            fh.write(line)

    def check_auth_password(self, username, password):
        ok = username == self.opts.user and password == self.opts.password
        self.log(f"auth-password user={username} ok={ok}")
        return paramiko.AUTH_SUCCESSFUL if ok else paramiko.AUTH_FAILED

    def check_auth_publickey(self, username, key):
        ok = username == self.opts.user and key.asbytes() in self.opts.authorized
        self.log(f"auth-publickey user={username} type={key.get_name()} ok={ok}")
        return paramiko.AUTH_SUCCESSFUL if ok else paramiko.AUTH_FAILED

    def get_allowed_auths(self, username):
        return "password,publickey"

    def check_channel_request(self, kind, chanid):
        if kind == "session":
            return paramiko.OPEN_SUCCEEDED
        return paramiko.OPEN_FAILED_ADMINISTRATIVELY_PROHIBITED

    def check_channel_exec_request(self, channel, command):
        self.exec_command = command.decode("utf-8", "replace")
        self.log(f"exec {self.exec_command.splitlines()[0][:120]!r}")
        self.event.set()
        return True


def pump_out(fd, chan, log):
    """Copy process stdout (`fd`) to the SSH channel until EOF."""
    try:
        while True:
            data = os.read(fd, 4096)
            if not data:
                break
            chan.sendall(data)
    except Exception as e:  # noqa: BLE001
        log(f"pump_out error: {e}")


def pump_err(fd, chan, log):
    """Copy process stderr (`fd`) to the channel's stderr stream until EOF."""
    try:
        while True:
            data = os.read(fd, 4096)
            if not data:
                break
            chan.sendall_stderr(data)
    except Exception as e:  # noqa: BLE001
        log(f"pump_err error: {e}")


def pump_in(chan, fd, log):
    """Copy channel input to the process stdin (`fd`) until the channel closes."""
    try:
        while True:
            data = chan.recv(4096)
            if not data:
                break
            os.write(fd, data)
    except Exception as e:  # noqa: BLE001
        log(f"pump_in error: {e}")
    finally:
        try:
            os.close(fd)
        except Exception:
            pass


def serve_connection(conn, addr, opts, host_key):
    transport = paramiko.Transport(conn)
    transport.add_server_key(host_key)
    server = Server(opts)
    try:
        transport.start_server(server=server)
    except Exception as e:  # noqa: BLE001
        server.log(f"handshake failed from {addr}: {e}")
        transport.close()
        return
    chan = transport.accept(20)
    if chan is None:
        server.log("no channel from client")
        transport.close()
        return
    if not server.event.wait(10) or server.exec_command is None:
        server.log("no exec request")
        chan.close()
        transport.close()
        return
    cmd = server.exec_command
    proc = subprocess.Popen(
        ["/bin/sh", "-c", cmd],
        stdin=subprocess.PIPE,
        stdout=subprocess.PIPE,
        stderr=subprocess.PIPE,
    )
    t_in = threading.Thread(
        target=pump_in, args=(chan, proc.stdin.fileno(), server.log), daemon=True
    )
    t_out = threading.Thread(
        target=pump_out, args=(proc.stdout.fileno(), chan, server.log), daemon=True
    )
    t_err = threading.Thread(
        target=pump_err, args=(proc.stderr.fileno(), chan, server.log), daemon=True
    )
    t_in.start()
    t_out.start()
    t_err.start()
    proc.wait()
    server.log(f"exec exited rc={proc.returncode}")
    t_out.join(5)
    t_err.join(5)
    try:
        chan.send_exit_status(proc.returncode)
        chan.shutdown_write()
        chan.close()
    except Exception:
        pass
    try:
        transport.close()
    except Exception:
        pass


def load_authorized(paths):
    """Public-key blobs (base64-decoded) from OpenSSH .pub files."""
    keys = set()
    for path in paths:
        with open(path, "r", encoding="utf-8") as fh:
            for line in fh:
                fields = line.split()
                if len(fields) >= 2 and not line.startswith("#"):
                    keys.add(base64.b64decode(fields[1]))
    return keys


def main():
    ap = argparse.ArgumentParser(description=__doc__)
    ap.add_argument("--bind", default="127.0.0.1")
    ap.add_argument("--port", type=int, default=2222,
                    help="TCP port, or 0 to let the kernel choose one")
    ap.add_argument("--port-file", default="",
                    help="write the bound port to this file")
    ap.add_argument("--user", default="muxito")
    ap.add_argument("--password", default="muxito-test-pw")
    ap.add_argument("--authorized-key", action="append", default=[],
                    help="public key file to authorise (repeatable)")
    ap.add_argument("--host-key", required=True,
                    help="RSA host key generated with ssh-keygen")
    ap.add_argument("--log", required=True)
    opts = ap.parse_args()
    opts.authorized = load_authorized(opts.authorized_key)
    host_key = paramiko.RSAKey(filename=opts.host_key)
    srv = socket.socket(socket.AF_INET, socket.SOCK_STREAM)
    srv.setsockopt(socket.SOL_SOCKET, socket.SO_REUSEADDR, 1)
    srv.bind((opts.bind, opts.port))
    srv.listen(16)
    port = srv.getsockname()[1]
    if opts.port_file:
        with open(opts.port_file, "w", encoding="utf-8") as fh:
            fh.write(f"{port}\n")
    print(f"listening on {opts.bind}:{port}", flush=True)
    try:
        while True:
            conn, addr = srv.accept()
            threading.Thread(
                target=serve_connection, args=(conn, addr, opts, host_key), daemon=True
            ).start()
    except KeyboardInterrupt:
        pass
    finally:
        srv.close()


if __name__ == "__main__":
    sys.exit(main())
