# Worker grid (C), no paging

> The second arrangement of this page, the rail (B: one large pane and a card list), was replaced by the dashboard (a board with a column per state). What the rail did is not current; the dashboard is described in `docs/dashboard/README.md` (written with its implementation). This page keeps the grid, the cards of its overflow strip, the status bar and the measurements.

Pass condition: with 1, 2, 3, 5 and 12 workers in a 200x50 window every worker is on screen at once (a live pane or a collapsed card), in the
default grid (C); a click on a card of the overflow strip makes that worker a pane; no page indicator, no page key, no worker reachable only by paging.

Plan: PLAN-tui-worker-grid.md (revision 2, paging deleted). Decisions 1-10: the plan's defaults.

## What the user sees

| | C: grid (default) |
| --- | --- |
| right side | master left (divider as before), workers in a grid of live panes, a dim rule between every two panes (`│` between side-by-side, `─` between stacked rows, `├ ┤ ┬ ┴ ┼` where they meet; costs 1 column / 1 row each, see docs/pane-dividers/); the workers that do not fit are cards in a strip under the grid|
| switch | `prefix l`, a click on the chip `[ grid ]` / `[ dash ]` at the right end of the status bar, ctl `layout arrange_grid / arrange_dashboard / arrange_toggle` (`arrange_rail` is an alias of the dashboard), MCP `worker_view grid / dashboard` (`rail` is an alias of the dashboard) |
| saved | `ui.toml` next to commands.toml (`arrange = "dashboard"`), written only by the user's key or click; ctl / MCP change the window, never the file; missing / garbage = grid; a saved `"rail"` is read as the dashboard and not rewritten |
| card | row 1: icon (○ idle, ● working, ! asks you, ✓ done, ✗ dead, ◌ starting; the same dot, colour and animation as the status bar and the pane headers: a working one spins as a braille dot ⠋⠙⠹… at 10 frames a second, one that asks you blinks, the rest are still; `MASTER_AGENT_REDUCE_MOTION=1` or `NO_COLOR=1` turn the motion or the colour off), name, state + age; row 2: the last output line of the pane, `asks you: trust folder / permission / dialog`, or `ended (status N)` |
| click | on a card of the overflow strip: that worker takes a pane |
| narrow (< 100 columns) | tab bar as before, now windowed around the focus (`‹` `›`) and a click on a tab focuses it |
| status bar | the menu of the prefix key, no worker list: `prefix: Ctrl-]`, `1 ○master` (the master's dot and state), `Tab next`, `z full` / `z back`, `l layout`, `c col`, `[ copy`, `t log`, `p paste`, `] key`, `r revive`, `u update`, `m phone`, `d detach` (attach mode), `R restart`, `q quit`, `? help`. Where the `[ grid ]` / `[ dash ]` chip shows, it is the `l` entry (`l [ grid ]`). A click does what prefix + the key does. An entry is never cut: the bar takes as many rows as the window's width needs (1 from about 150 columns, 10 more in attach mode; 2 at 100), at most a third of its height (then the last entries before `? help` are left out whole). A banner covers the start of the first row. The hit areas are the drawn cells (layout `info` lists them as `bar`), the rest of the bar does nothing and no click on it reaches a pane |
| workers off screen | the workers on the "+N more" row are named there; while no worker side is on screen (fullscreen, column hidden, the master's tab of a narrow dashboard) a worker that waits for you is named after the shown pane's title (`!dlg(trust)`). On the tab bar of a narrow grid, a waiting worker whose tab is scrolled away is named at its right end. A click on any of these names brings the worker up (with the column hidden in the dashboard: the board, on its card) |
| zoom | wins over the grid (and over the dashboard) |

Grid rule (layout.rs `shape`/`grid`): at most (width + 1) / 37 panes per row, at most height / 11 rows, tall-biased (1, 1x2, 2x2, 2x3 ...); the last row stretches
over the full width; the largest k that fits takes the panes, the rest are 2-row cards (1-row, then "+N more: Tab", only when not even one pane + 2-row cards fits).
`MIN_ROWS = 11` (a pane row also needs the 1-row rule above it, so `rows <= (height + 1) / 12`) (the trust dialog's "Yes" option is visible: measured below), `MIN_COLS = 36`.

| workers | 160x40 | 200x50 | 240x60 |
| --- | --- | --- | --- |
| 1 | 1x1 | 1x1 | 1x1 |
| 2 | 1x2 | 1x2 | 1x2 |
| 3 | 1x3 | 2x2 | 2x2 |
| 4 | 1x3 +1 | 2x2 | 2x2 |
| 5 | 1x3 +2 | 2x3 | 2x3 |
| 8 | 1x2 +6 | 2x4 | 2x4 |
| 9 | 1x2 +7 | 2x4 +1 | 2x5 |
| 12 | 1x2 +10 | 2x3 +6 | 2x4 +4 |

(cols x rows, +m = m workers shown as cards; asserted for 1..12 by `grid_shapes_1_to_12_at_160_200_240`.)

## Tests

| Test | Proves |
| --- | --- |
| ma-ui layout::grid_shapes_1_to_12_at_160_200_240 | the table above, exact |
| layout::grid_panes_respect_min_cols_and_rows | every pane >= 36 x 11 (incl. header), n 1..40, 100x24 .. 300x80 |
| layout::no_paging_every_worker_is_a_pane_or_a_card | both modes, n 1..40, many sizes: panes + cards = all workers, disjoint; from 160x40 up `more == 0`; beyond capacity every worker is counted in "+N more" |
| layout::focused_worker_is_always_a_pane_in_grid | a card worker takes the last slot, nothing else moves; the master focused keeps the last worker |
| layout::last_row_stretches | 3 workers in 2 columns: the bottom pane has the full width, no uncovered cell |
| layout::narrow_is_tabbed_in_both_modes, zoom_wins_in_both_modes, every_cell_belongs_to_one_pane | tabs, zoom, no overlap (cards and rules included) |
| cards::last_line_skips_chrome, prefs::garbage_means_grid | card text heuristic; ui.toml parsing |
| ui (master-agent in a PTY) ui_grid_default_1_2_3_5_workers_200x50 | snapshots grid_1, grid_2, grid_3, grid_5; `layout info` grid = [1,1] [1,2] [2,2] [2,3]; every pane's pty size = its content rect |
| ui_overflow_becomes_cards_not_pages | 12 workers at 160x40: 2 panes + 10 cards, no "page", every name on screen; a click on a card makes that worker a pane |
| ui_card_states | ● busy, ! asks you: trust folder, ✓ ended (status 0), ✗ ended (status 1), last output line on the card |
| ui_chip_hidden_when_tabbed_zoomed_or_alone | no chip at 90 columns, zoomed, or with the master alone; `prefix l` still works and banners "applies at 100+ columns" |
| ui_arrange_persists_only_from_the_user | key and chip write ui.toml; ctl / worker_view do not; a new window reads it; garbage = grid |
| ui_mode_switch_resizes_each_visible_pane_once | C -> B: the large pane gets one SIGWINCH, cards none; B -> C one; focus changes in C none |
| ui_narrow_tab_bar_follows_the_focus_and_a_click_on_a_tab_focuses_it | decision 9 |
| ui_status_bar_lists_no_worker_and_shows_the_whole_menu_at_every_width | 200, 100, 60, 40 columns: every entry whole, no worker named |
| ui_status_bar_master_and_next_reach_every_session_in_every_layout_and_width | grid, fullscreen, 90 and 60 columns: `Tab next` reaches every session, the master's entry comes back |
| ui_a_worker_off_screen_that_asks_is_named_in_the_pane_title_and_a_click_brings_it_up | fullscreen and column hidden |
| ui_status_bar_items_with_a_key_open_the_same_action_on_click | each entry and the chip; the label does nothing; 60 columns has every entry |
| ui_status_bar_has_no_hit_areas_where_a_banner_covers_the_menu | no phantom entries under a banner |
| ui_the_prefix_indicator_shows_while_a_banner_is_up | the prefix hides the banner until the next key |
| ui_a_worker_whose_tab_is_scrolled_away_is_named_on_the_narrow_tab_bar_when_it_asks | 60 columns, 8 sessions |
| ui_a_click_on_a_named_worker_with_the_column_hidden_puts_the_dashboard_on_its_card | 110 and 160 columns, one click |
| ui_a_click_on_a_named_worker_at_the_home_screen_of_the_dashboard_shows_it | no board there: fullscreen |
| ui_a_click_on_the_status_bar_never_reaches_the_pane_below | a pane in mouse mode gets the click inside it and nothing from the bar |
| ui_dot_colours_have_3_to_1_contrast_on_black_and_white_in_the_bar_and_the_selected_card | real outer-screen cells, 3 colour depths, 2 themes |
| ui_resize_fuzz_never_panics | now with 3 workers and `prefix l` (both modes), 5 seeds |
| daemon arrange_works_through_attach | ctl / worker_view through the daemon, the user's key writes ui.toml, the next attach reads it |
| mcp worker_view_grid_and_dashboard; ma-master view_goes_to_the_windows_layout_and_prints_the_viewer_lines; ma-proto tool_list_golden; ma-docs | tool enum, golden schema, docs/p6/tools.md, instructions.md |

## Measured: what a worker pane needs (real claude 2.1.350, private tmux socket, fresh folder, trust dialog)

| pty rows x cols | visible of the trust dialog |
| --- | --- |
| 7 x 40, 7 x 60 (the old smallest pane: 8 rows minus the header) | only `❯ No, exit` and the footer: the option "Yes, I trust this folder" is cut off |
| 10 x 40 | both options + footer, text above truncated |
| 14 x 40, 14 x 60 | question, both options, most of the text |
| 18 x 36, 24 x 36 | the whole dialog, wrapped (36 columns is legible) |

So a pane needs 10 content rows + 1 header = `MIN_ROWS = 11`; `MIN_COLS = 36`.

## Deviations from the plan

- The last-output line of a card is read from the whole screen, scanned upward from claude's input box (the plan said the bottom 12 rows): a tall pane with blank rows between the output and the box still gives its last line.
- While the master has the focus, the last focused worker keeps its pane in the grid too so clicking the master does not demote a promoted worker.
- `HELP` is now `&[&str]` (decision 10).
