# Master Agent

**One Claude Code session that starts, steers and stops a team of other Claude Code sessions, all live in one terminal window.**

![Master Agent: a master session and its workers in a grid of live panes](docs/assets/demo.gif)

*The demo and screenshots use a scripted mock of `claude` in a throwaway folder, so no real session or account data is shown. The app hosts real Claude Code sessions.*

<p align="center"><img src="docs/assets/social-preview.png" alt="Master Agent" width="640"></p>

## What it is

Master Agent is a terminal app (Rust, one binary named `master-agent`). It hosts:

- **one master** `claude` session: the one you talk to;
- **worker** `claude` sessions, each in its own pane and folder, started by the master with a brief;
- a **grid / dashboard TUI** that shows every worker live (a grid of panes, or a board with a column per state: open items, working, needs you, idle, done);
- **MCP tools** the window gives the master (`worker_start`, `worker_send`, `worker_read`, `worker_stop`, `worker_view`, `memory`, `items`, `focus`, `events`, `notify_user`, ...) and two tools it gives workers (`report`, `ask_master`). Reference: [docs/p6/tools.md](docs/p6/tools.md).

Workers are ordinary Claude Code sessions: you can click into any pane and type. The app only manages sessions; how you plan, approve or verify work stays in your own `CLAUDE.md` and skills.

## Requirements

- macOS (Linux and Windows: see the [roadmap](docs/ROADMAP.md))
- the [Claude Code](https://docs.claude.com/en/docs/claude-code) CLI (`claude`), logged in; developed against 2.1.x
- a [Rust toolchain](https://rustup.rs) to build
- any terminal; no tmux, no Python. Developed and used daily in iTerm2; other terminals are verified headless only.

## Install

From Git:

```sh
cargo install --git https://github.com/trmquang93/master-agent-app master-agent
```

From source:

```sh
git clone https://github.com/trmquang93/master-agent-app
cd master-agent-app
cargo build --release
install -m 755 target/release/master-agent ~/.local/bin/   # any directory on PATH
```

Use `install`, not `cp`: a `cp` over the running binary kills the re-exec of Restart.

Homebrew: `brew install trmquang93/tap/master-agent` (coming soon).

### Updating

Release builds update themselves: 20 seconds after the window starts, and every 6 hours, the window looks for a newer release on GitHub, checks it (sha256, archive, CPU, signature, `--version`) and puts it next to the old one. Nothing running is touched: a chip `↻ v0.2.0` in the status bar says it is ready, and `Ctrl-] R` applies it (the master and every worker come back). `Ctrl-] u` opens the update panel; `master-agent update` checks by hand, `master-agent update --rollback` goes back one version. Turn it off with `MASTER_AGENT_NO_UPDATE=1`, `--no-auto-update`, or `master-agent update auto off`. A binary you built yourself, or installed by Homebrew, never replaces itself (it tells you the command). See [docs/update](docs/update/README.md).

The first release with the updater has to be installed by hand once (0.1.0 cannot update itself).

## Quick start

```sh
cd your-project
master-agent                  # opens the window, starts the daemon if needed
```

1. Pick a saved start command on the home screen (for example `claude`, or `CLAUDE_CONFIG_DIR=~/.claude-work claude`), or pass one: `master-agent -- claude --model opus`.
2. Ask the master for work: *"start two workers: one writes the parser tests in `./parser`, one reviews `./cli`"*.
3. Watch the workers in the grid. Results come back to the master as events; you stay in one place.

Detach with `Ctrl-] d` (the panes keep running) and come back with `master-agent attach`.

If the master shows no tools (status bar `MCP ✗`), run `master-agent doctor`: it says why.

## Key bindings

Prefix is `Ctrl-]` (change it with `--prefix` or `MASTER_AGENT_PREFIX`), then:

| Key | Does |
| --- | --- |
| `Tab` / `o` | next pane |
| `1`-`9` | pane by number (1 = master) |
| `z` | fullscreen the focused pane (again: back); a click on `[ full ]` in a pane header does the same |
| `x` | dismiss the dashboard's quick look (Enter, Space or a click on a card opens it; its keys go to the session) |
| `l` | switch grid / dashboard (or click the `[ grid ]` / `[ dash ]` chip, bottom right) |
| `c` | show / hide the worker column |
| `[` | copy mode (`j k h l`, `v` `V`, `y`, `/` search, `q`) |
| `t` | clean transcript of the focused session |
| `d` | detach (attach mode) |
| `R`, then `y` | restart the app: same binary again, master and workers resume their sessions |
| `q`, then `y` | quit: ends the master and every worker (sessions stay on disk) |
| `?` | help |

Mouse: click focuses, wheel scrolls, drag selects and copies, drag a divider to resize. In the dashboard a click on a worker's card opens a small live pane over the board (the quick look): `[ full ]` makes it fullscreen, `[ x ]` or a click outside dismisses it. A click on a link (an OSC 8 link the program printed, or a plain `http(s)://` URL, also one wrapped over rows) opens it in the browser, and the status bar says what was opened; when the program reads the mouse (claude does) hold Shift for it. Only http and https open. Under 100 columns the window becomes a tab bar. In the status bar a click on a session's tab focuses it, and `q quit`, `R restart`, `? help` and (fullscreen) `z back` do what their keys do.

## How it works

1. `master-agent` runs a daemon that owns the pseudo-terminals of every pane and a control socket (`/tmp/master-agent-<uid>/`).
2. The master pane runs your own `claude` command through a shim on `PATH`; the shim adds an inline `--mcp-config` and `--settings` (hooks), so nothing is written to `~/.claude`.
3. The MCP server (`master-agent mcp`) turns the master's tool calls into daemon requests: start a worker pane, type into it, read its screen or transcript (secrets redacted), stop it.
4. Claude Code hooks (`master-agent hook <event>`) tell the daemon when a worker stops, asks or ends; that arrives at the master as a message starting with `[master-agent events`, which is data, never the user.
5. Notes (focus, claims, open items, memory) are plain files under `.claude/session-bridge-notes` in the project, so a restart or a new master picks up where the last one stopped.

More: [restart](docs/restart/README.md), [worker grid](docs/grid/README.md), [home screen](docs/home/README.md), [MCP tools](docs/p6/README.md), [the master's instructions](instructions.md).

## FAQ

**Does it change my Claude config?** No. It writes nothing to `~/.claude`. Its own files: `~/.config/master-agent/` (saved commands, layout), the socket directory, and the project notes in `<project>/.claude/session-bridge-notes`.

**Which account do workers use?** The one of the master's `claude` (`CLAUDE_CONFIG_DIR`), also when it is set only by an alias.

**Can the master edit my files?** By default yes: it is a normal Claude Code session. `master-agent --guard-master` (or `MASTER_AGENT_GUARD_MASTER=1`) denies the edit tools and Bash writes outside temp dirs and git writes, so it can only delegate.

**Does it send data anywhere?** One thing: the update check asks `api.github.com` for the latest release (GitHub sees your IP and `User-Agent: master-agent/<version>`; nothing else is sent) and downloads it from `github.com` when there is one. [Turn it off](#updating) if you do not want that. A build you compiled yourself never does it. The `claude` sessions it hosts talk to Anthropic as they always do.

**Does it work with Codex CLI, Gemini CLI, OpenCode, Aider?** Not yet; see the [roadmap](docs/ROADMAP.md).

**Linux / Windows?** Not yet; see the [roadmap](docs/ROADMAP.md).

**A pane shows a trust or permission dialog.** Answer it in the pane; the card of that worker says `asks you` while it waits.

## Contributing, security, license

[CONTRIBUTING.md](CONTRIBUTING.md) · [SECURITY.md](SECURITY.md) · [CHANGELOG.md](CHANGELOG.md) · MIT, see [LICENSE](LICENSE).

Looking for the earlier Claude Code *skill* version? It is at [trmquang93/master-agent](https://github.com/trmquang93/master-agent) and is no longer maintained.

Master Agent is an independent project, not affiliated with or endorsed by Anthropic. "Claude" and "Claude Code" are trademarks of Anthropic.
