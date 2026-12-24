---
name: Bug report
about: Something does not work as documented
labels: bug
---

## What happened

A clear description of the bug and of what you expected instead.

## How to reproduce

1. tmux sessions involved (commands only, no secrets):
2. `muxito` command line used:
3. Keys pressed (for dashboard issues):

## Environment

```text
muxito --version:
uname -srm:
tmux -V:
rustc --version (if built from source):
GPU / driver (only if GPU columns are involved):
WSL / bare metal / container:
terminal and size (for UI issues):
```

## Output and logs

Paste the relevant output or the `muxito` error and warning messages. For
remote hosts, list the flags used and replace real hostnames and user names
with placeholders.

## Checklist

- [ ] I can reproduce this on an isolated tmux server, for example
      `tmux -S /tmp/muxito-issue.sock new-session -d -s demo 'sleep 60'`
      followed by `muxito --socket /tmp/muxito-issue.sock`.
- [ ] I checked `docs/troubleshooting.md` and (for remote hosts)
      `docs/remote-monitoring.md`.
- [ ] No real hostnames, user names, IP addresses, private paths or workload
      output are included above.
- [ ] For a suspected security problem I did not open a public issue (see
      `SECURITY.md`).
