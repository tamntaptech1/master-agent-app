# Quit and restart from inside the window

Pass condition: inside a running window, `Ctrl-] R` then `y` ends every pane and runs the same binary again in the same terminal (same pid, same
tty); the new window has the same master claude session (same session id, `--resume`), the workers the old window took along running again (their
own `--resume`) and the same notes / focus. `Ctrl-] q` then `y` ends everything and exits 0.

| Keys (after the prefix, default Ctrl-]) | |
| --- | --- |
| `q`, then `y` | quit: ends the master and every worker; worker sessions stay on disk (`worker_start` with `resume` continues them) |
| `R` (Shift-r), then `y` | restart (below). `r` is unchanged: it restarts a master pane that has ended |
| `d` | detach (attach mode): the panes keep running |
| ctl | `{"op":"shutdown"}` quits (both modes); `{"op":"layout","action":"restart"}` restarts without the box |

The boxes name what happens (`ui__restart_box_100x30.snap`) and the busy panes ("Busy: ana (their turn is cut)."). The status bar says
`prefix: Ctrl-]  q quit  R restart  ? help` (the old `prefix: Ctrl-]  ? help` under 64 columns).

## Restart flow

```
prefix R -> box "restart?" -> y
   preflight: <current_exe> --version in 3 s, exit 0         fail => banner "restart aborted: <why>", nothing touched
   standalone                                   attach (window = client, the daemon owns the panes)
   ui loop ends (panes still running)           client sends {"op":"shutdown","restart":true}
   wind_down(restart): shutdown flag,           daemon: same wind_down(restart) when its loop ends
     manifest (0600), SIGTERM every pane,       client waits <= 15 s for daemon.json to vanish, reaps the daemon
     rm socket / shim / state file
   exec current_exe + the same argv, env MASTER_AGENT_RESTART=<manifest>          (pid and tty stay)
   new process: take the manifest (deleted at once, TTL 120 s, variable removed before any pane starts)
     master: `-- <cmd>` gets `--resume <sid>`; the home screen's saved line runs once as `<line> --resume <sid>` (no home screen first)
     resume thread: master session id == sid (<= 90 s) -> worker_start {resume:true} per worker, as the master
     -> banner "restarted: master resumed, workers resumed: ana, bob" and one RESTARTED event for the master
```

Kept: the binary (re-exec of `current_exe`: a rebuilt binary at the same path is picked up), the command line, the master claude session, the
saved start command, the workers (those with `backend=tui`, not stopped, whose pane is alive, in a dialog or dead: `WorkerLayer::taken_along`),
notes and focus (on disk). Not kept: pane focus, zoom, column, divider. No session id known (master still at the home screen): a plain start.
Install with `install -m 755`, not `cp`: an in-place `cp` over the running binary makes the re-exec die with exit 137 (measured); the preflight
turns that into "restart aborted" before anything is ended.

Code: `crates/master-agent/src/restart.rs` (manifest, `with_resume`, preflight, exec, resume thread), `wind_down` / `ui` / `daemon` /
`attach_cmd` in `main.rs`, `Mode::Restart` and `ma_ui::Exit` in `ma-ui/src/app.rs`, `Request::Shutdown { restart }` in ma-proto,
`WorkerLayer::taken_along` in ma-master.

## Tests (headless; all green 2026-12-17)

| Pass condition | Test |
| --- | --- |
| `--resume` replaces `--resume/-r/--continue/-c/--session-id`, claude only | `master-agent` bin: `restart::tests::with_resume_replaces_session_flags_and_only_for_claude` |
| manifest 0600, taken once, expires after 120 s | `restart::tests::restart_manifest_is_0600_taken_once_and_expires` |
| shutdown flag up and manifest written before the first pane ends | `tests::wind_down_raises_the_shutdown_flag_and_writes_the_manifest_before_the_panes_end` |
| the prompt script runs the saved line first, once | `tests::default_master_shows_the_home_screen_first_and_never_starts_claude_itself` |
| exact workers taken along | `ma-master/tests/workers.rs::taken_along_lists_alive_dialog_dead_workers_not_stopped_or_gone` |
| box text, any other key stays, no pane touched | `ui.rs::ui_prefix_R_shows_the_restart_box_and_any_other_key_stays` (snapshots `prefix_hint_100x30`, `restart_box_100x30`, `help`) |
| same pid, master `--resume <sid>` with the hooks flags, banner, alternate screen | `ui.rs::ui_restart_re_execs_in_place_and_resumes_the_master_session` |
| home-screen choice runs again with `--resume`, no home screen first, home screen back after | `ui.rs::ui_restart_from_a_home_screen_choice_runs_the_same_saved_command_with_resume` |
| standalone workers resume, RESTARTED once, no stale "pane ended" | `ui.rs::ui_restart_resumes_the_workers_and_leaves_no_stale_events` |
| preflight failure aborts (box and ctl) | `ui.rs::ui_restart_aborts_when_the_new_binary_does_not_start` |
| quit box text, exit 0, terminal restored, no pane left | `ui.rs::ui_quit_box_names_what_ends_and_y_exits_0`, `ui_terminal_restored_on_quit_sigterm_and_panic` |
| attach: new daemon, old one reaped, same window pid, master + worker `--resume`, `master_status`, RESTARTED once, second restart | `daemon.rs::restart_in_attach_mode_replaces_the_daemon_and_resumes_the_workers` |
| quit by ctl = quit by keys | `daemon.rs::quit_from_ctl_and_from_the_window_end_the_same_things`, `quitting_the_window_with_q_ends_the_daemon_and_its_panes` |
| real claude (haiku) remembers a word across a restart, same session id | `ui.rs::real_claude_master_remembers_across_a_restart` (opt-in, `--ignored`, needs `CLAUDE_CONFIG_DIR`) |

Regression proof (each fails when its line is removed): dropping `--resume` from `with_resume` fails the unit test, `ui_restart_re_execs...`,
`ui_restart_resumes_the_workers...` and the daemon test; dropping it from the home line fails `ui_restart_from_a_home...`; dropping the shutdown
flag in `wind_down` fails the wind_down test.

## Deviations from the plan

- The code lives in `restart.rs` (a new module) instead of `main.rs`, to keep `main.rs` hunks small; the manifest has no `argv` field (the
  new process has the same argv: it re-applies `with_resume` to it).
- The box counts every worker pane ("N worker(s) resume"); the banner after the restart says which really resumed.
- Attach: when the daemon does not end within 15 s the window exits with an error on stderr (the terminal is already restored) instead of a banner.
- `--resume <sid>` goes before the window's injected flags (right after the command), not at the very end.
- A narrow status bar (< 64 columns) keeps the short hint so the pane list still fits.
- Test 10 (`quit_from_ctl...`) was already green on main: it pins the behaviour.
