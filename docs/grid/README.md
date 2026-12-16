# Worker grid (C) with a rail + focus switch (B), no paging

Pass condition: with 1, 2, 3, 5 and 12 workers in a 200x50 window every worker is on screen at once (a live pane or a collapsed card), in the
default grid (C) and after switching to rail + focus (B) with the status-bar chip; a click on a card makes that worker the large pane;
switching back restores the same grid; no page indicator, no page key, no worker reachable only by paging.

Plan: PLAN-tui-worker-grid.md (revision 2, paging deleted). Decisions 1-10: the plan's defaults.

## What the user sees

| | C: grid (default) | B: rail |
| --- | --- | --- |
| right side | master left (divider as before), workers in a grid of live panes, a dim rule between every two panes (`│` between side-by-side, `─` between stacked rows, `├ ┤ ┬ ┴ ┼` where they meet; costs 1 column / 1 row each, see docs/pane-dividers/); the workers that do not fit are cards in a strip under the grid | one large live pane (the focused worker; the last focused one while the master has the focus) and a stable list of cards under it: every worker, in worker order, the card of the one in the large pane highlighted (reverse video); a lone worker has no list; when the list is capped ("+N more") it scrolls so the highlighted card stays on screen |
| switch | `prefix l`, a click on the chip `[ grid ]` / `[ rail ]` at the right end of the status bar, ctl `layout arrange_grid / arrange_rail / arrange_toggle`, MCP `worker_view grid / rail` | same |
| saved | `ui.toml` next to commands.toml (`arrange = "rail"`), written only by the user's key or click; ctl / MCP change the window, never the file; missing / garbage = grid | |
| card | row 1: icon (○ idle, ● working, ! asks you, ✓ done, ✗ dead, ◌ starting), name, state + age; row 2: the last output line of the pane, `asks you: trust folder / permission / dialog`, or `ended (status N)` | |
| click | on a card: that worker takes a pane (C) or the large pane (B) | |
| narrow (< 100 columns) | tab bar as before, now windowed around the focus (`‹` `›`) and a click on a tab focuses it | |
| zoom | wins over both | |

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
| layout::rail_one_large_pane_rest_cards | large = focus / last focused; 2-row cards, 1-row, 2 columns; large pane >= 11 rows for 1..60 workers |
| layout::narrow_is_tabbed_in_both_modes, zoom_wins_in_both_modes, every_cell_belongs_to_one_pane | tabs, zoom, no overlap (cards and rules included) |
| cards::last_line_skips_chrome, prefs::garbage_means_grid | card text heuristic; ui.toml parsing |
| ui (master-agent in a PTY) ui_grid_default_1_2_3_5_workers_200x50 | snapshots grid_1, grid_2, grid_3, grid_5; `layout info` grid = [1,1] [1,2] [2,2] [2,3]; every pane's pty size = its content rect |
| ui_overflow_becomes_cards_not_pages | 12 workers at 160x40: 2 panes + 10 cards, no "page", every name on screen; a click on a card makes that worker a pane |
| ui_switch_to_rail_by_key_chip_and_ctl | key, chip click and ctl give the same rail (snapshot rail_5); back = text equal to the grid |
| ui_rail_card_click_and_tab_swap_focus | click a card, prefix 4, master focus keeps the last worker large, Tab |
| ui_card_states | ● busy, ! asks you: trust folder, ✓ ended (status 0), ✗ ended (status 1), last output line on the card |
| ui_chip_hidden_when_tabbed_zoomed_or_alone | no chip at 90 columns, zoomed, or with the master alone; `prefix l` still works and banners "applies at 100+ columns" |
| ui_arrange_persists_only_from_the_user | key and chip write ui.toml; ctl / worker_view do not; a new window reads it; garbage = grid |
| ui_mode_switch_resizes_each_visible_pane_once | C -> B: the large pane gets one SIGWINCH, cards none; B -> C one; focus changes in C none |
| ui_narrow_tab_bar_follows_the_focus_and_a_click_on_a_tab_focuses_it | decision 9 |
| ui_resize_fuzz_never_panics | now with 3 workers and `prefix l` (both modes), 5 seeds |
| daemon arrange_works_through_attach | ctl / worker_view through the daemon, the user's key writes ui.toml, the next attach reads it |
| mcp worker_view_grid_and_rail; ma-master view_goes_to_the_windows_layout_and_prints_the_viewer_lines; ma-proto tool_list_golden; ma-docs | tool enum, golden schema, docs/p6/tools.md, instructions.md |

Red on main, green here: .local/qa-evidence/tui-worker-grid/red-on-main.txt (9 of 9 new ui tests fail on main's code; layout tests do not compile), mutation-regression.txt
(card placement removed -> no_paging fails; chip never shown -> the switch test fails).

Results (rebased on main 696652a): `cargo test --workspace` 310 passed, 0 failed, 17 ignored; `scripts/ship-check.sh` PASS; release binary in a private tmux server (`.local/qa-evidence/tui-worker-grid/release-tmux-*.txt`): C(5) and B(5) at 200x50, `Ctrl-] l`, back to C = same text.

## Pictures (cell grids from the harness's vt100 screen, rendered by tools/render_grid.py iterm2-dark)

200x50: [1 worker](grid-1-workers-200x50.png), [2](grid-2-workers-200x50.png), [3](grid-3-workers-200x50.png), [5](grid-5-workers-200x50.png); [rail with 5](rail-5-workers-200x50.png);
160x40: [12 workers: 2 panes + 10 cards](grid-12-workers-160x40-cards.png). Regenerate: `cargo test -p master-agent --test ui -- --ignored ui_grid_dump_grids`
(writes .local/qa-evidence/tui-worker-grid/*.json + .txt; before / during / after of the switch are switch-1/2/3 there, and `after == before` is asserted).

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
- While the master has the focus, the last focused worker keeps its pane in the grid too (the plan only said so for the rail), so clicking the master does not demote a promoted worker.
- Leaving rail for the grid resizes only the panes whose size changes (the large one): cards keep the size they had, so they are not touched when they come back at it.
- `HELP` is now `&[&str]` (decision 10).
