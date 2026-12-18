# Dashboard (second arrangement)

A board with one column per state replaces the old rail. `prefix l` or the `[ grid ]` / `[ dash ]` chip switches between grid and dashboard; `ui.toml` keeps the choice (`arrange = "dashboard"`, written only by the user's key or click; a saved `"rail"` reads as dashboard and is not rewritten).

## Columns

| Column | Holds |
| --- | --- |
| Open items | the open items of the focus this master is attached to (overdue first, then kind, then oldest); read-only |
| Working | busy workers and workers still starting |
| Needs you | a dialog (trust, permission) or a crash (non-zero or unknown exit) |
| Idle | alive and waiting for a brief |
| Done | the 10 workers that ended last, newest first; older ones stay panes (status bar, `prefix 2-9`) |

A worker card shows the state glyph, name, time since its last output, and a second row: the last output line, the dialog it asks, or `ended (status N)`.

## Layout

| Window | Result |
| --- | --- |
| 120 columns or more | master left (40 cells at 120, growing with the window), board right, never under 79 cells; the divider drag is clamped to 79 |
| 79 to 119 | the board takes the window; tab bar `master | board`; `prefix Tab` or `prefix 1` switch |
| under 79 | the columns stack as bands |

Cards shrink 4-row bordered, 2-row, 1-row; a lane that still overflows scrolls with exact `▲ N` / `▼ N` counts. No paging.

## Keys (board focused)

| Key | Does |
| --- | --- |
| ← → | previous / next non-empty lane, same row (clamped) |
| ↑ ↓, Home, End | move inside the lane |
| Tab, Shift-Tab | next / previous card in reading order; past the last card the keyboard goes to the master |
| Enter, Space | worker: fullscreen; item: its worker fullscreen, or a read-only box with the full text |
| Esc | keyboard back to the master |

Nothing else is typed anywhere: with the board focused no key reaches a worker's pty. `prefix z` opens / closes fullscreen on the cursor's worker, `prefix 2-9` selects the nth worker's card, `prefix Tab` cycles master, cards, master, `prefix c` hides / shows the column.

## Mouse

Click a worker card: fullscreen (`[ back ]` or `prefix z` returns to the board on the same card). Click an item: as Enter. Wheel over a lane scrolls that lane. Click the master pane: keyboard to the master. Drag the divider to resize.

## Control

ctl `layout arrange_dashboard / arrange_grid / arrange_toggle` (`arrange_rail` is an alias); MCP `worker_view dashboard` (`rail` is an alias, not in the schema). Neither writes `ui.toml`. Layout info (`layout info`) gains `lanes[]` {name, count, scroll, above, below, cards[]}, `board_focus`, `cursor` and `done_hidden`.

## Tests

| Test | Proves |
| --- | --- |
| ma-ui board::*, dashboard::* | column mapping is total, item links and sort, Done keeps 10, density ladder, scroll, cursor moves, split rule |
| ui_dashboard_columns_by_state_120x40 | each state lands in its column (info and snapshot) |
| ui_dashboard_click_opens_fullscreen_and_back | click, `[ back ]`, `prefix z` |
| ui_dashboard_keyboard_only | the `no-mouse` profile reaches and opens 12 workers and an item; nothing typed into a worker |
| ui_dashboard_overflow_scrolls_inside_the_lane | 60 workers at 80x24 and 120x40, every name reachable |
| ui_dashboard_done_shows_the_last_10 | Done cap, newest first, crashed workers stay in Needs you |
| ui_dashboard_zero_sigwinch | switching grid / dashboard resizes no worker pty |
| ui_dashboard_narrow_tab_and_master | tab bar and chip under 120 columns |
| ui_dashboard_items_live | items added, done, hand-edited, unreadable, linked, unlinked |
| ui_dashboard_draws_and_takes_keys_in_every_terminal | silent, legacy and kitty terminals |
| ui_dashboard_snapshots_80x24_120x40_200x50 | the same scene at three sizes |
| daemon arrange_works_through_attach, worker_view_focus_by_name_reaches_every_worker_in_grid_and_dashboard | ctl, tool, alias and focus through the daemon |
