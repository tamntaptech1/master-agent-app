# Security policy

## Reporting a vulnerability

Please do not open a public issue for a security problem. Use GitHub's private reporting: **Security** tab of https://github.com/trmquang93/master-agent-app, then **Report a vulnerability**.

Include the version (`master-agent --version`), macOS version, what you did and what happened. You should get an answer within a week.

## Supported versions

Only the latest release gets fixes.

## What is in scope

Master Agent starts `claude` processes, types into them and reads their output for a master session, so these matter most:

- the control socket (`/tmp/master-agent-<uid>/`, mode 0600 files, per-run token): another local user or process reaching it;
- the `user_quote` gate: a worker or event text making the master act as if the user approved something;
- redaction: a secret in a worker's output reaching the master's context, an event or a log;
- the `--guard-master` hook letting a write through;
- the restart manifest and the `claude` shim on `PATH`;
- the updater: an archive or a redirect that makes it install or run something that is not the release asset, write outside its folders, or leave a broken binary behind.

Out of scope: what a `claude` session does with the permissions you give it, and vulnerabilities in Claude Code itself (report those to Anthropic).

## Good to know

- Master Agent makes one kind of network call of its own: the update check (and, when a newer release exists, its download). A release build asks `api.github.com` for the latest release of `trmquang93/master-agent-app` 20 seconds after the window starts and every 6 hours after that (at most once an hour per machine), and then downloads the archive from `github.com` / `*.githubusercontent.com`. GitHub sees your IP address and `User-Agent: master-agent/<version>`; nothing else is sent: no identifier, no token, no usage data. Turn it off with `MASTER_AGENT_NO_UPDATE=1`, `master-agent --no-auto-update`, `auto_update = false` in `~/.config/master-agent/ui.toml` or `master-agent update auto off`. A build you compiled yourself (cargo build / install) never makes this call. Details: [docs/update](docs/update/README.md).
- The update is as trustworthy as the GitHub release it comes from: the archive is checked against its `.sha256` (and GitHub's own digest), its layout, its CPU, its code signature and its `--version`, and only then put in place by `rename`, with the old binary kept for `master-agent update --rollback`. The archive is not signed by a key of the maintainer yet, so a stolen GitHub account or release workflow could ship a binary that passes these checks.
- It writes nothing to `~/.claude`; project notes live in `<project>/.claude/session-bridge-notes`, saved commands in `~/.config/master-agent/`.
- Redaction is pattern-based: it catches common token and key shapes, not every secret. Do not rely on it as the only barrier.
