# master-agent

A terminal window that hosts one master claude session and its worker sessions side by side, in any terminal. The master starts, steers and stops workers through MCP tools the window provides; the workers are ordinary claude sessions in their own panes. The app manages sessions only: how you plan, approve or verify work stays in your own `CLAUDE.md` and skills.

## Install

One binary. No skill folder, python, tmux or iTerm needed, and nothing is written to `~/.claude`.

```
cargo build --release
cp target/release/master-agent ~/.local/bin/     # any directory on PATH
```

## Use

```
cd your-project
master-agent                  # opens the window, starts the daemon if needed; detach with Ctrl-] d
master-agent attach           # come back to the same window later
```

Start your own `claude` (any alias or flags) in the master pane. The window's `claude` shim adds the `master` MCP server, so the master sees the tools in [docs/p6/tools.md](docs/p6/tools.md) and the instructions in [instructions.md](instructions.md). A master started outside the window has no tools.

If the tools do not show up (status bar `MCP ✗`), run `master-agent doctor`: it says why (for example an alias that calls claude by absolute path and bypasses the shim). The window puts its shim first on PATH again right before your command runs, so a shell rc that prepends its own `claude` directory (zsh, bash, sh, dash, ksh, fish) does not bypass it; an alias, function or script that names claude by absolute path still does.

## Docs

- [docs/p6/README.md](docs/p6/README.md): the MCP tools: pass condition and tests
- [docs/p6/tools.md](docs/p6/tools.md): tool reference, generated from the code
- [instructions.md](instructions.md): the text the master receives (<= 3 KB)
