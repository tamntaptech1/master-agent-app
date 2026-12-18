# Home screen of the master pane

Pass condition: started without `-- <cmd>`, the master pane shows a logo, the name and version and a menu of saved start commands; a choice runs
through `$SHELL -ic <line>` in the folder master-agent was started from, and the home screen is back when it ends. Nothing starts until a choice.
The dashboard's board is not drawn beside the home screen (it has the whole window); it appears when the chosen claude starts and goes when the home screen is back (see docs/dashboard).

| | |
| --- | --- |
| up / down, j / k | move (wraps) |
| enter, click | run the selected row |
| 1-9 | run the nth saved command |
| ctrl+n / ctrl+o | new command / one-off command (not saved) |
| ctrl+e / ctrl+d | edit / delete (asks y) the selected saved command |
| ctrl+q | quit (ends the window and every pane) |
| r, or enter on the first row | **Resume the last work** (only when the folder has saved work, see below) |

After a choice the master starts by itself, with no word from the user: the claude it started has the window's SessionStart hook (added to that one
claude with `--settings` by the `claude` shim, together with the `master` MCP server: nothing is written to `~/.claude`, and an alias, a function or another
`CLAUDE_CONFIG_DIR` changes nothing). On `source` startup (and `clear`: a new session has no focus) the hook (`master-agent hook SessionStart`, exit 0 and
silent without a window) answers with claude's `initialUserMessage`: the SESSION event, "call `master_start` now" with its full name `mcp__master__master_start` and the REPL form `tools.mcp__master__master_start` (attach the focus or create one).
Claude 2.1.352 reads the key but starts no turn from it in the interactive screen (measured), so when no prompt was submitted 3 s later the window
types the same words once through its normal event delivery: only into an idle, empty input box, never over a draft, never into a dialog (folder trust,
permission: only the user answers those; claude runs the hook after the trust answer). Once per session started, so the home screen again and another choice is
a new session with its own message. Never for `resume` / `compact` (`--resume`, `--continue`, a window restart: the context is there), and only the
master pane gets the hook, never a worker. A master started with `-- <cmd>` is a master pane too and gets the same. No setting.

**Resume the last work.** When the folder has saved work (the master's session and saved start command, the workers that were alive, at a dialog or
dead, and which turns were cut) that no window has any more, is at most 14 days old and is not owned by a live window, the first row is "Resume the last
work  saved 2 h ago · master + 3 workers" and it is the selected one; every other row and key works as before (the number keys stay the saved commands).
Choosing it runs the saved command with `--resume <session>` and the window resumes the workers (docs/restart: "Resume the last work"). Nothing starts
by itself, ever. A command typed as a one-off is never saved, so for a master started that way the row says "master (one-off)" and resumes only the workers.

Saved commands: `$MASTER_AGENT_CONFIG`, else `$XDG_CONFIG_HOME/master-agent/commands.toml`, else `~/.config/master-agent/commands.toml`
(never inside `~/.claude`). First run without the file: one `claude` entry, nothing written until the user changes something. The last
run command is remembered (`last = "name"`) and preselected. A file with lines it cannot read keeps working (notice on screen) and is copied to
`commands.toml.bak` before the first save.

```toml
last = "claude-sub"

[[command]]
name = "claude"
line = "claude"

[[command]]
name = "claude-sub"
line = "CLAUDE_CONFIG_DIR=~/.claude-sub claude"
```

Sizes: the logo shows from 60 columns (and 10 rows); under that only the menu, which scrolls to keep the selected row visible. Snapshots:
`crates/master-agent/tests/snapshots/ui__home_{100x30,60x20,40x15}.snap`, with the resume row `ui__home_resume_{100x30,60x20,40x15}.snap`.
