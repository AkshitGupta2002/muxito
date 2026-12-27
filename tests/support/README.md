# Test support: throw-away SSH server

`ssh_test_server.py` is a small SSH server for the **live** tests in
`tests/ssh_live.rs`. It runs as an ordinary user (no root, no `sshd`, no system
configuration) and speaks enough of the protocol for a real OpenSSH client to
authenticate and run commands:

- password authentication against one test password,
- public-key authentication against the `--authorized-key` files,
- an `exec` request that runs the command string with `/bin/sh -c` (what sshd
  does with the login shell),
- stdout over the channel, stderr as SSH stderr data, stdin from the channel.

It is a test tool only; muxito itself does not use Python.

## Running the live tests

```bash
sh tests/ssh_live_test.sh
```

The script needs `ssh`, `ssh-keygen`, `tmux` and Python 3 with paramiko
(Ubuntu/Debian: `sudo apt-get install openssh-client tmux python3-paramiko`).
It

1. creates temporary keys (an RSA host key, an unencrypted and an encrypted
   client key),
2. starts an isolated tmux server (only for this test; `TMUX_TMPDIR`),
3. starts `ssh_test_server.py` on a random localhost port with those keys,
4. exports `MUXITO_TEST_SSH_*` (see the header of `tests/ssh_live.rs`),
5. runs `cargo test --locked --test ssh_live -- --test-threads=1`,
6. stops the server and the tmux server and removes its temporary directory.

No real host, no real credential and no existing tmux session is involved.
`cargo test` without the environment variables skips `tests/ssh_live.rs`.

What the live tests cover with the real OpenSSH client:

| Test | Covers |
| --- | --- |
| `password_authentication_runs_the_protocol_and_a_capture` | password via askpass, host-key confirmation via askpass, `ping`, a collection cycle, a pane capture from the isolated tmux server, clean shutdown |
| `key_authentication_and_a_key_passphrase` | unencrypted key with no prompt at all; encrypted key with the passphrase asked through askpass |
| `a_rejected_password_is_reported_with_the_openssh_diagnostic` | `Permission denied` + exit status in the error, repeated for later requests |
| `host_key_verification_still_prompts_and_refuses_a_changed_key` | unknown host accepted only after confirmation, known host accepted strictly without prompting, a changed key refused |
| `one_connection_serves_many_cycles_and_is_closed_cleanly` | one authenticated connection reused for three cycles, closed on `close()` |
