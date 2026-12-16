# ma-notes

Focus, items, memory and claims over the notes folder the `master-agent` skill uses
(`<project>/.claude/session-bridge-notes`): same paths, JSON keys, `flock` lock files, tmp + rename writes.
Unknown keys (kept in place) and unknown files are preserved. Every command returns the skill's `TAG\t...` lines.

| Skill | Rust (`Notes`) |
| --- | --- |
| `focus.py join/list/attach/own/move/prune/heartbeat/duty` | `join list attach own move_worker prune heartbeat duty` |
| `focus.py claim/release` | `claim release_claim` |
| `items.py add/done/list/render` | `items_add items_done items_list items_render` |
| `memory.py add/lock/unlock` | `memory_add memory_lock memory_unlock` |
| `bridge.py start` (notes folder, exclude) | `start` |

Records are `ma_notes::json::Value` (an order-preserving value; `serde_json`'s `preserve_order` feature is workspace-wide and would reorder other crates' JSON).

Not ported (workflow or legacy, not the harness): plan.py's gate on `own --remove`, the legacy single-bridge
`migrate`, `masters.json` / `set_master` (the TUI never writes `~/.claude/session-bridge`), the `do <TAG>:` hints
(tool layer), the skill's watcher, hooks check and NEXT lines. Ints above 2^64 and `-0` in JSON are not byte stable.

Tests (`cargo test -p ma-notes`): the skill's Python is the oracle (`python3 -I`, clock frozen by
`tests/support/driver.py`), skipped unless `MA_SKILL_DIR` names the skill folder of the Python predecessor.
`tests/golden/*.json` is Python's recorded output (`MASTER_AGENT_RECORD=1` rewrites it), so the golden tests run without it.
The real notes folder is only copied (`MA_REAL_NOTES` overrides the path), never written.
