# Home screen of the master pane

Pass condition: started without `-- <cmd>`, the master pane shows a logo, the name and version and a menu of saved start commands; a choice runs
through `$SHELL -ic <line>` in the folder master-agent was started from, and the home screen is back when it ends. Nothing starts until a choice.

![home 100x30](home-100x30.png)

`home-100x30.png` is the real 100x30 outer screen (pane header and status bar included, iTerm2 profile colours) rendered offscreen by
`tools/render_grid.py` from `home-100x30.json` (written by `cargo test -p master-agent --test ui -- --ignored ui_home_dump_grid`). The renderer
draws braille cells as dots (no font on the Mac has them all). Reference: Grok Build's home (dot-matrix mark left, bold name + dim version,
dim tagline, menu with right-aligned key hints, rounded box).

| | |
| --- | --- |
| up / down, j / k | move (wraps) |
| enter, click | run the selected row |
| 1-9 | run the nth saved command |
| ctrl+n / ctrl+o | new command / one-off command (not saved) |
| ctrl+e / ctrl+d | edit / delete (asks y) the selected saved command |
| ctrl+q | quit (ends the window and every pane) |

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
`crates/master-agent/tests/snapshots/ui__home_{100x30,60x20,40x15}.snap`.
