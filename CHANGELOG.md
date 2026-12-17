# Changelog

All notable changes to this project are documented here. The format follows [Keep a Changelog](https://keepachangelog.com/en/1.1.0/), and the project follows [Semantic Versioning](https://semver.org/).

## [0.1.0]

First public release.

### Added
- One window with a master `claude` session and worker sessions in live panes; works in any terminal.
- Worker layouts: a grid of panes with a card strip for the overflow, or a rail (one large pane plus a card list); switch with `prefix l` or the status-bar chip; fullscreen with `prefix z`; dividers you can drag; a tab bar under 100 columns.
- MCP tools for the master (`master_start`, `master_status`, `worker_start`, `worker_send`, `worker_read`, `worker_stop`, `worker_view`, `memory`, `items`, `focus`, `events`, `notify_user`) and for workers (`report`, `ask_master`).
- Daemon with detach and re-attach (`prefix d`, `master-agent attach`); quit and in-place restart (`prefix q`, `prefix R`) that resume the master and its workers.
- Home screen with saved start commands, including accounts via `CLAUDE_CONFIG_DIR`; workers run under the master's account.
- Copy mode, clean transcript view, OSC 52 clipboard.
- Redaction of secrets in everything a worker's output sends to the master; `user_quote` gate on actions that need the user's own words; opt-in `--guard-master`.
- `master-agent doctor` to explain a master without tools.

### Known limits
- macOS only; Claude Code only. See [docs/ROADMAP.md](docs/ROADMAP.md).

[0.1.0]: https://github.com/trmquang93/master-agent-app/releases/tag/v0.1.0
