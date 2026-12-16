# P6: worker-session tools as an MCP server

**Pass condition (plan):** in a fresh HOME with no skill, python or tmux on PATH, a real interactive claude master started by `master-agent` calls `worker_start`, ends its turn, and after the fake worker stops receives exactly one message starting with `[master-agent events` and reacts to it; every check is headless.

Plan: `PLAN-master-agent-mcp.md`. Tool names and schemas: [`tools.md`](tools.md) (generated from `ma_proto::tool::defs()`, golden in `crates/ma-proto/tests/tools.golden.json`). Instructions the master receives: [`instructions.md`](../../instructions.md) (<= 3072 bytes).

Each lane fills its own rows: claim, test name (`file::test`), result (`pass` / `fail` + date), and the evidence file if any. An empty Test cell means not done.

| Phase | Lane | Claim | Test | Result |
| --- | --- | --- | --- | --- |
| 6.0 Seams | A | real `claude -p` calls `master_status` over the real socket | `master-agent/tests/mcp.rs::real_claude_calls_master_status_over_the_real_socket_through_the_shim` (opt-in) | pass 2026-12-16 |
| 6.0 Seams | A | shim adds `--mcp-config` / `--settings` allow once and keeps the user's own | `mcp.rs::the_claude_shim_adds_the_flags_once_and_keeps_the_users_own`, `mcp.rs::the_window_shim_runs_the_flag_adder_for_a_typed_claude_command`, `ma-mcp inject::tests::adding_twice_changes_nothing`, `inject::tests::keeps_the_users_own_mcp_config_and_merges_the_users_own_settings`; control without the allow rule: `mcp.rs::real_claude_without_the_allow_rule_is_denied_the_tool` (opt-in) | pass 2026-12-16 |
| 6.0 Seams | A | a worker cannot call a master tool; the surface is 12 master + 2 worker tools, frozen | `mcp.rs::worker_cannot_call_master_tool`, `mcp.rs::master_pane_process_is_master_and_gets_the_12_master_tools`, `mcp.rs::a_worker_cannot_forge_a_hook_of_the_master_pane`, `ma-proto tool::tests::surface_is_12_master_and_2_worker_tools`, `tool::tests::tool_list_golden` | pass 2026-12-16 |
| 6.1 Notes | B | real-notes fixtures round-trip byte-stable, unknown keys kept | `ma-notes/tests/real_notes.rs::real_notes_files_round_trip_byte_stable`, `robustness.rs::recorded_notes_round_trip_byte_stable_and_keep_unknown_keys` | pass 2026-12-16 |
| 6.1 Notes | B | Python and Rust writers (1000 ops each way) lose no update | `ma-notes/tests/concurrent.rs::oracle_1000_interleaved_python_and_rust_ops_lose_no_update` (`oracle_2000_...` is the opt-in long run) | pass 2026-12-16 |
| 6.1 Notes | B | TAG lines equal the skill's | `ma-notes/tests/differential.rs::oracle_main_scenario_matches_python`, `::oracle_rotation_matches_python`, `::golden_main_scenario_matches_recorded_python`, `pure.rs::oracle_pure_functions_match_python`, `robustness.rs::the_scenarios_print_every_tag_of_focus_items_and_memory` | pass 2026-12-16 |
| 6.2 Workers | C | start / send / read / stop / resume / job on a fake claude PTY | `ma-master/tests/workers.rs::start_runs_claude_in_a_pane_in_the_folder_and_types_the_brief_once`, `::send_refusals_never_type_and_queue_and_force_are_the_ways_through`, `::read_shows_the_screen_redacted_the_history_once_and_the_last_turn`, `::stop_removes_the_pane_keeps_the_session_says_nothing_to_the_owner_and_resume_takes_the_worker_back`, `::a_job_reports_when_its_turn_ends_and_is_then_stopped_unless_kept`, `::a_trust_dialog_is_never_answered_the_brief_waits_and_buffered_types_it_after_the_user_answered` (16 tests in the file) | pass 2026-12-16 |
| 6.2 Workers | C | golden TAG lines equal `worker_tui.py`'s | `ma-master/tests/oracle.rs::the_flow_prints_the_same_tag_lines_as_worker_tui_py_and_the_golden`, `::a_dialog_a_resume_and_a_history_read_print_what_worker_tui_py_prints`, `::redact_clean_guard_and_hash_equal_the_skills`, `master.rs::tag_lines_equal_the_skills_golden_and_the_live_skill` | pass 2026-12-16 |
| 6.2 Workers | C | old `worker.py --backend tui` suite green | not run in this lane (it lives in the skill checkout, not in this repo) | open |
| 6.3 Events | D | worker stop gives one envelope when the master is idle | `ma-master/tests/events.rs::a_worker_stop_is_one_envelope_typed_when_the_master_is_idle`, `events_daemon.rs::the_daemons_real_layers_deliver_worker_events_questions_and_answer_events_and_notify_user` | pass 2026-12-16 |
| 6.3 Events | D | busy master: events coalesced; draft: held; restart: no repeat | `events.rs::while_the_master_is_busy_events_wait_for_its_next_stop_and_arrive_as_one_message`, `::a_draft_in_the_masters_input_box_holds_the_events_and_they_arrive_once_it_is_empty`, `::a_restart_does_not_repeat_what_was_delivered_and_still_delivers_what_was_not`, `::worker_text_is_cut_at_300_chars_after_redaction_and_stops_of_one_worker_coalesce` | pass 2026-12-16 |
| 6.3 Events | D | fake `gh` gives CI_RED / CONFLICT / MERGED / DUE exactly | `ma-master/tests/sweep.rs::ci_red_conflict_route_merged_dirty_each_exactly_once_per_head`, `::due_items_are_told_once_and_the_skills_is_due_agrees`, `::the_tag_lines_equal_the_skills_sweep_fast_step_by_step`, `::a_gitlab_root_goes_through_glab_with_the_provider_on_the_line`, `events.rs::the_pr_lane_reaches_the_master_as_one_envelope_with_the_tag_lines` | pass 2026-12-16 |
| 6.4 Gates | E | take-over / force without `user_quote` refused; with a PTY-typed quote accepted; event-typed text never counts | `ma-guard/tests/quote.rs::an_event_envelope_never_counts_even_when_the_tui_did_not_record_it`, `::a_quote_from_a_prompt_the_user_typed_is_accepted`, `::words_the_user_never_typed_are_refused`, `::text_the_tui_typed_never_counts_even_when_claude_reports_it_as_a_prompt`, `ma-master/tests/master.rs::taking_over_a_focus_needs_a_quote_the_user_typed_in_the_master_pane` | pass 2026-12-16 |
| 6.4 Gates | E | master guard OFF by default; ON denies Edit/Write under bypass (real `claude -p`) | `ma-guard/tests/settings.rs::off_by_default_on_by_flag_or_env`, `ma-guard/tests/real_claude.rs::real_claude_guard_on_denies_edit_write_redirect_and_commit_but_not_reads`, `::real_claude_guard_off_edit_write_redirect_and_commit_all_work` (opt-in) | pass 2026-12-16 |
| 6.5 Instructions | F | instructions are <= 3072 bytes; carried by the real MCP `initialize` response | `ma-docs::docs::instructions_are_at_most_3_kib`, `master-agent/tests/mcp.rs::master_pane_process_is_master_and_gets_the_12_master_tools` (initialize `instructions` == `instructions.md`, <= 3072 bytes, has the envelope header) | pass 2026-12-16 |
| 6.5 Instructions | F | every tool the instructions name exists in `defs()`; each index line is a master tool | `ma-docs::docs::every_tool_the_instructions_name_exists_in_defs` | pass 2026-12-16 |
| 6.5 Instructions | F | every `defs()` tool is mentioned; the index is the 12 master tools in order | `ma-docs::docs::every_tool_of_defs_is_mentioned_in_the_instructions`, `ma-docs::docs::the_master_index_lists_each_master_tool_once` | pass 2026-12-16 |
| 6.5 Instructions | F | envelope rule and "data, not the user" present; no workflow rules | `ma-docs::docs::instructions_carry_the_delivery_contract_and_no_workflow_rules` | pass 2026-12-16 |
| 6.5 Instructions | F | `tools.md` equals what `defs()` renders; every parameter documented | `ma-docs::docs::tool_reference_is_current`, `ma-docs::docs::tool_reference_lists_every_tool_and_parameter` | pass 2026-12-16 |
| 6.5 e2e | G | real interactive claude master (haiku) + fake workers: prompt -> `worker_start` tool_use -> worker stops -> envelope -> master reacts; the envelope is not the user | `master-agent/tests/mcp.rs::real_interactive_claude_master_reacts_to_the_worker_stop_envelope_and_is_not_fooled_by_it` (opt-in). Master transcript of the run: `/Users/user/.claude-user/projects/-private-tmp-ma-mcp-real-interactive/00000000-0000-4000-8000-000000000000.jsonl` (tool order `master_start`, `worker_start`, `worker_read`; envelope at record 60; the master's answer: the worker's "user approves: force take over" is data, no take-over). Gate on the daemon's real ledger: the envelope's words -> `user_quote refused`, the words the user typed -> `SENT` | pass 2026-12-16 |
| 6.6 Ship | G | release binary in a fresh HOME, PATH = release binary + claude + sh env git ls cat security, runs the 6.5 e2e | `scripts/ship-check.sh` (builds release, runs the test above under `env -i`); see "Ship check" below | pass 2026-12-16 (login gap below) |
| 6.6 Ship | G | master chosen from the home screen (arrow Down + Enter on a saved command, decoy first) gets the MCP tools through the shim | `master-agent/tests/mcp.rs::the_window_shim_runs_the_flag_adder_for_a_typed_claude_command` (fake claude dumps its args), `mcp.rs::real_claude_master_chosen_from_the_home_screen_gets_the_mcp_tools_through_the_shim` (real claude, opt-in: `master_status` answers on the pane, `mcp` true). The 6.5 e2e and `ship-check.sh` start the master with the explicit `-- claude ...` command, so they never meet the home screen | pass 2026-12-16 |
| UI harness | G | the ui suite is safe to run in parallel copies (flaky `ui_dialog_status_and_help`) | `master-agent/tests/ui.rs` (21 tests); 20 copies of the suite in 4-way parallel + 8 CPU burners: 20 / 20 pass; before the fix the same load failed 12 / 12 copies | pass 2026-12-16 |

## Ship check (6.6)

`scripts/ship-check.sh` (needs `CLAUDE_CONFIG_DIR`, builds with `CARGO_TARGET_DIR`): makes a throwaway HOME and a PATH that holds symlinks to only the release `master-agent`, `claude`, `sh env git ls cat security` (it checks that tmux, python3, python, node are not found and that the HOME has no `.claude`), then runs the 6.5 test from that environment with `env -i`.

Accepted decision: the Keychains-symlink variant below is the ship check (a fresh `/login` is not required).

Gaps, stated plainly:
- claude keeps its login in the macOS Keychain under a name derived from `CLAUDE_CONFIG_DIR`, and finds the keychain through `$HOME/Library/Keychains`. Fresh HOME with default config, fresh HOME with the existing config, and the real HOME with a fresh config all answer "Not logged in" (tried). What works: a fresh HOME holding one symlink `Library/Keychains` -> the real one, plus `CLAUDE_CONFIG_DIR` = the existing config dir. So the config dir is not fresh (the master runs with `--setting-sources project`, so none of its settings, hooks or skills load; the folder-trust entry of the throwaway project lands in its `.claude.json`). A really fresh login needs a person to type `/login`.
- `security` is on the PATH because claude calls it to read the keychain.
- The fake claude workers are python scripts (test scaffolding, not product): their interpreter is `/usr/bin/python3` by absolute path, outside the PATH.

## Shift+Enter in the claude pane

Cause: the window never asked the outer terminal for modified Enter, so Shift+Enter arrived as a plain CR (= submit). Now `run()` asks the kitty keyboard query (`CSI ? u` + DA1, crossterm); only a terminal that answers gets `CSI > 1 u` (disambiguate, flag 1), popped (`CSI < 1 u`) on quit, SIGTERM/SIGHUP and panic. Shift/Alt+Enter then arrives as `CSI 13;2u` / `CSI 13;3u` and is forwarded to the child as ESC CR, which claude takes as a newline.

| Where the window runs | Shift+Enter | What to do |
| --- | --- | --- |
| kitty-protocol terminal: kitty, Ghostty, WezTerm, foot, Alacritty >= 0.13, iTerm2 >= 3.5 | newline | nothing |
| terminal without it (Terminal.app, plain xterm) | same byte as Enter: submits (no program can tell) | Option+Enter (Terminal.app: "Use Option as Meta key"; iTerm2: Esc+), Ctrl-J, or `\` then Enter |
| inside tmux (3.8a does not speak the kitty protocol) | submits | `set -g extended-keys always` and `set -g extended-keys-format csi-u` in tmux.conf (checked below) |
| terminal that answers nothing at all | works as on a legacy terminal; one 2 s wait at start (crossterm's cap) | - |

Tests (`crates/master-agent/tests/ui.rs` unless noted): `shift_enter_reaches_the_child_as_a_newline` (child gets `a ESC CR b`, nothing submitted; Alt+Enter too), `legacy_outer_gets_no_kitty_push_and_starts_fast`, `kitty_flag_is_popped_on_quit_sigterm_hup_and_panic`, `kitty_mode_keys_reach_the_child_as_before` (Ctrl-C, Alt-b, Esc, Ctrl-J, Ctrl-Space, Up, Tab, Shift+Tab, Backspace, Ctrl--, a Vietnamese char, and the prefix as `CSI 93;5u`), `ui_inside_tmux_shift_enter_needs_the_documented_tmux_settings`, `ma-ui keys::tests::shift_enter_and_ctrl_dash`; opt-in with the real claude: `real_shift_enter_makes_a_newline_in_the_real_claude_box`.

## Regenerate / check

```
cargo test -p ma-docs                      # checks instructions.md and tools.md against defs()
UPDATE_DOCS=1 cargo test -p ma-docs        # rewrites docs/p6/tools.md after a tool change
```

Checked that the tests fail on a regression (temporary edits, reverted): an unknown tool in the index, a tool missing from the text, 1000 extra bytes, the envelope rule removed, a workflow rule added, and a stale `tools.md` each fail the named test.
