# Keyboard shortcuts

muxito's interactive dashboard is keyboard driven. This page is the complete
reference; `?` inside the dashboard shows the same list together with the
activity thresholds and accounting notes.

## Global

| Key | Action |
| --- | --- |
| `q` | Quit and restore the terminal |
| `Ctrl-C` | Quit and restore the terminal |
| `1` | Switch to the Overview |
| `2` | Switch to the Live Grid |
| `3` | Switch to the Session Inspector |
| `Tab` | Cycle Overview → Live Grid → Session Inspector |
| `r` | Request an immediate sample (all hosts) |
| `?` | Open / close the help overlay |
| `Esc` | One step back: close the help overlay → collapse an expanded preview → return to the Overview → clear an applied filter |

Any key closes the help overlay. While a filter (`/` in a list view) or a
preview search (`/` in the Inspector) is being typed, characters go into the
input line: `Enter` applies it, `Backspace` deletes, `Esc` cancels the edit
(the previously applied filter is restored). `q` in the input line types the
letter `q`; it does not quit. `Ctrl-C` always quits.

## Overview (`1`)

| Key | Action |
| --- | --- |
| `Up`, `k` | Select the previous session |
| `Down`, `j` | Select the next session |
| `PgUp`, `PgDn` | Move the selection by one page of visible rows |
| `Enter` | Open the Session Inspector for the selected session |
| `/` | Start a filter on session name / id |
| `c` | Sort by CPU; press again to reverse |
| `m` | Sort by RAM; press again to reverse |
| `g` | Sort by VRAM; press again to reverse |
| `n` | Sort by name; press again to reverse |
| `p` | Pin / unpin the selected session |
| `Space` | Freeze / resume the preview of the selected session's active pane |
| `z` | Expand the preview to the full body; `Esc` collapses it |
| `3` | Open the Session Inspector for the selected session |

## Live Grid (`2`)

| Key | Action |
| --- | --- |
| `Left`, `h` | Select the previous card |
| `Right`, `l` | Select the next card |
| `Up`, `k` | Select the card above |
| `Down`, `j` | Select the card below |
| `PgUp`, `PgDn` | Previous / next page of cards (the footer shows `page X/Y`) |
| `Enter` | Open the selected card's session in the Session Inspector |
| `p` | Pin / unpin the selected session (pinned sessions are the only ones shown once anything is pinned) |
| `Space` | Freeze / resume the preview of the selected card |
| `[` | Fewer grid columns (minimum 1) |
| `]` | More grid columns (maximum 4) |
| `/` | Start a filter on session name / id |
| `c`, `m`, `g`, `n` | Sort cards like in the Overview |

`z` (expand) is not available in the grid; use the Overview or the Inspector.

## Session Inspector (`3`)

| Key | Action |
| --- | --- |
| `Up`, `k` | Select the previous pane of the current window |
| `Down`, `j` | Select the next pane of the current window |
| `PgUp`, `PgDn` | Move the pane selection by 8 panes |
| `Left`, `h` | Previous window of the session |
| `Right`, `l` | Next window of the session |
| `/` | Search the captured preview (literal, case-insensitive); `Enter` keeps it, `Esc` cancels |
| `Space` | Freeze / resume the pane preview |
| `z` | Expand the pane preview to the full body; `Esc` collapses it |
| `Esc` | Return to the previously active view |
| `1`, `2`, `3`, `Tab` | Switch views |

Switching windows or panes in the Inspector only changes what muxito shows. It
never runs `tmux select-window`, `select-pane` or `attach`.

## What the keys do not do

- No key sends input to a monitored pane, attaches to a session, kills a pane
  or modifies tmux state.
- There is no mouse support and no key to reorder columns.
- Selection, filter, sort, pins, frozen/expanded state and the selected pane
  are kept while muxito runs; they are not saved between runs (muxito has no
  configuration file).
