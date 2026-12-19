# Releasing

One command makes the version commit and proves it; a person pushes, tags and watches the Release workflow.

| Step | Who | What |
| --- | --- | --- |
| 1 | `scripts/release.sh X.Y.Z` | from a clean `development`: the "Version X.Y.Z" edits, release build, `--version` check, `cargo test --workspace --locked --no-fail-fast`, then the commit |
| 2 | you | run the three commands it prints: push `development`, tag `vX.Y.Z`, push the tag; nothing is pushed or tagged by the script |
| 3 | Release workflow (`.github/workflows/release.yml`) | tag = crate version, the suite again on a runner, then the arm64 and x86_64 archives and the GitHub release |
| 4 | you, after 3 succeeded and the assets are verified | fast-forward `main` to the released commit (`git push origin vX.Y.Z^{commit}:refs/heads/main`), then install from the archive with `install -m 755`, never `cp`; `main` never moves before this |
| - | optional | `scripts/ship-check.sh`, when step 1's verdict says RECOMMENDED |

## scripts/release.sh X.Y.Z [--no-test]

Refuses: a dirty tree; a branch other than `development`; `development` behind `origin/development`; a version not greater than the last `v*.*.*` tag; a
`Cargo.toml` version that is not the last tag's (an earlier release left half done); an empty `[Unreleased]`.

The edits are the ones of the commits `bb27e39` and `649e7e0`: the workspace version and the inter-crate versions in the `Cargo.toml` files, `Cargo.lock`, the
version line of each snapshot that prints it (`ui__home_*.snap`, `ui__update_overlay_100x30.snap`), the `V=vX.Y.Z` line of the README install snippet, and in
`CHANGELOG.md` `[Unreleased]` becoming `[X.Y.Z] - date` with its link line above a fresh empty `[Unreleased]`. Snapshots are not accepted blindly: each
must change by exactly one line, and that line must differ only by the version (and the spaces that keep the box border in place); anything else stops the script
with the tree left as it is. Any other changed file stops it too.

Tests: one full run. Each test that failed in it is rerun alone once; the script prints which ones needed the rerun ("FLAKY") and fails only for a test that
fails twice. The known flaky ones: `api::serve_headless_binary`, `ui_done_snapshots_80x24_120x40_200x50`, `ui_dashboard_small_window_status_bar_chip_shows_the_masters_state`.
A red run leaves the edits in the tree (`git restore .` undoes them); the commit is made only after a green run. `--no-test` makes the edits and the commit only.

## Is the ship check needed?

`scripts/ship-needed.sh [FROM [TO]]` (default: last tag to `HEAD`; `release.sh` prints it at the end, and never runs the check) says:

- **RECOMMENDED**: a file the check exercises changed since the tag (`crates/ma-core/src/detect.rs`, `fixtures/screens`, `crates/ma-mcp`, `crates/ma-guard/src`,
  `crates/ma-master/src/events.rs`, `crates/ma-master/src/worker_tools.rs`, `crates/master-agent/src/main.rs` (the claude shim), `crates/master-agent/tests/mcp.rs`,
  `scripts/ship-check.sh`), or the installed `claude` is not the version named below;
- **not needed**: no path it covers changed and the claude version is the recorded one.

`scripts/ship-check.sh` is optional: it needs a logged-in `claude` and a quiet machine. When it fails under load (many claude sessions, a busy CPU),
rerun it on a quiet machine before suspecting the code. Run from a master-agent window, put the real claude first on PATH (the window's shim is a claude that does not run outside it). After a pass with a new claude, change the line below in the next commit.

Ship-check last passed with claude: 2.1.353
