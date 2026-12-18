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
| Enter, Space | worker: the quick look (below); item: its worker fullscreen, or a read-only box with the full text |
| Esc | keyboard back to the master |

Nothing else is typed anywhere: with the board focused no key reaches a worker's pty. `prefix z` opens / closes fullscreen on the cursor's worker (no quick look), `prefix 2-9` selects the nth worker's card, `prefix Tab` cycles master, cards, master, `prefix c` hides / shows the column.

## Mouse

Click a worker card: the quick look (below). Click an item: as Enter. Wheel over a lane scrolls that lane. Click the master pane: keyboard to the master. Drag the divider to resize.

## Quick look

A click, Enter or Space on a worker's card (any lane, ended ones too) opens that session in a small window over the board: a pane in a frame, about four fifths of the body (at most 102 x 38 cells). It is a pane, not a preview:

- The session is resized to the window's content while it is open and gets its old size back when you dismiss it (one SIGWINCH each way; going fullscreen from it resizes to the fullscreen instead). No other session is touched.
- It is live, and it has the keyboard: every key, Esc included, goes to the session, and so do pastes and the mouse (wheel, drag to select and copy) as in any pane. The window's own keys are the prefix keys: `prefix x` dismisses, `prefix z` is fullscreen. `prefix Tab`, `o`, `n` and `1`-`9` leave it and move on; `l` and `c` leave it too (the layout changes).
- Two buttons sit in its top edge: `[ full ]` (the fullscreen `prefix z` gives, `[ back ]` returns to the board) and `[ x ]` (dismiss). A click anywhere outside the frame, the status bar included, dismisses it and goes no further.
- Item cards keep their behaviour (Enter or a click opens the linked worker fullscreen, or the read-only box).

## Control

ctl `layout arrange_dashboard / arrange_grid / arrange_toggle` (`arrange_rail` is an alias); MCP `worker_view dashboard` (`rail` is an alias, not in the schema). Neither writes `ui.toml`. Layout info (`layout info`) gains `lanes[]` {name, count, scroll, above, below, cards[]}, `board_focus`, `cursor` and `done_hidden`.

## Tests

| Test | Proves |
| --- | --- |
| ma-ui board::*, dashboard::* | column mapping is total, item links and sort, Done keeps 10, density ladder, scroll, cursor moves, split rule |
| ui_dashboard_columns_by_state_120x40 | each state lands in its column (info and snapshot) |
| ui_dashboard_click_opens_fullscreen_and_back | click (quick look), `[ full ]`, `[ back ]`, `prefix z` |
| ui_popup_click_on_a_card_opens_a_small_pane_in_every_lane | a click on a card of each lane opens the quick look; the pty is the box's size; dismissing puts it back |
| ui_popup_click_full_screen_zooms_the_pane_as_the_click_did_before | `[ full ]` in the box: the fullscreen, for a live and an ended pane |
| ui_popup_click_dismiss_button_closes_it_and_restores_the_size | `[ x ]`; one SIGWINCH on open, one on close, nobody else touched |
| ui_popup_click_outside_closes_it_and_a_click_inside_does_not | outside (master pane, row above, status bar) dismisses and goes no further |
| ui_popup_typing_reaches_the_session_and_prefix_x_leaves | text, Enter and Esc reach the session; `prefix x` / `z` / Tab are the window's |
| ui_popup_mouse_drag_selects_and_copies_like_in_a_pane | a drag in the box copies |
| ui_popup_shows_the_live_output_of_the_pane_while_it_is_open | the session's output shows with no key or click |
| ui_popup_snapshots_80x24_120x40_200x50, ui_popup_16color_draws_only_the_16_theme_colours | three sizes; 16 colours: no RGB, no 256-colour index |
| ui_dashboard_keyboard_only | the `no-mouse` profile reaches and opens 12 workers and an item; nothing typed into a worker |
| ui_dashboard_overflow_scrolls_inside_the_lane | 60 workers at 80x24 and 120x40, every name reachable |
| ui_dashboard_done_shows_the_last_10 | Done cap, newest first, crashed workers stay in Needs you |
| ui_dashboard_zero_sigwinch | switching grid / dashboard resizes no worker pty |
| ui_dashboard_narrow_tab_and_master | tab bar and chip under 120 columns |
| ui_dashboard_items_live | items added, done, hand-edited, unreadable, linked, unlinked |
| ui_dashboard_draws_and_takes_keys_in_every_terminal | silent, legacy and kitty terminals |
| ui_dashboard_snapshots_80x24_120x40_200x50 | the same scene at three sizes |
| daemon arrange_works_through_attach, worker_view_focus_by_name_reaches_every_worker_in_grid_and_dashboard | ctl, tool, alias and focus through the daemon |
