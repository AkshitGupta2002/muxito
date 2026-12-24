---
name: Feature request
about: Suggest an improvement within muxito's scope
labels: enhancement
---

## Problem

What are you trying to do, and what gets in the way today? Concrete examples
help ("with 30 sessions I cannot tell which pane is ...").

## Proposed behaviour

What should happen instead. If it changes the UI, a sketch in text is enough.

## Scope check

muxito's ground rules (see `CONTRIBUTING.md`) are:

- read-only monitoring: no `send-keys`, no `attach`, no tmux state changes;
- no daemon, database, web server or network activity in local mode; remote
  hosts only through the user's own `ssh` client;
- no root, no configuration file, no persistent storage;
- bounded memory and CPU; no new dependency without justification.

- [ ] The proposal fits these rules (or I explain below why an exception is
      needed).

## Alternatives considered

Anything else you tried, including existing options or commands.
