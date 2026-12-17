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
- the restart manifest and the `claude` shim on `PATH`.

Out of scope: what a `claude` session does with the permissions you give it, and vulnerabilities in Claude Code itself (report those to Anthropic).

## Good to know

- Master Agent makes no network calls of its own.
- It writes nothing to `~/.claude`; project notes live in `<project>/.claude/session-bridge-notes`, saved commands in `~/.config/master-agent/`.
- Redaction is pattern-based: it catches common token and key shapes, not every secret. Do not rely on it as the only barrier.
