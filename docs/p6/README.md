# P6: worker-session tools as an MCP server

**Pass condition (plan):** in a fresh HOME with no skill, python or tmux on PATH, a real interactive claude master started by `master-agent` calls `worker_start`, ends its turn, and after the fake worker stops receives exactly one message starting with `[master-agent events` and reacts to it; every check is headless.

Plan: `PLAN-master-agent-mcp.md`. Tool names and schemas: [`tools.md`](tools.md) (generated from `ma_proto::tool::defs()`, golden in `crates/ma-proto/tests/tools.golden.json`). Instructions the master receives: [`instructions.md`](../../instructions.md) (<= 3072 bytes).

Each lane fills its own rows: claim, test name (`file::test`), result (`pass` / `fail` + date), and the evidence file if any. An empty Test cell means not done.

| Phase | Lane | Claim | Test | Result |
| --- | --- | --- | --- | --- |
| 6.0 Seams | A | real `claude -p` calls `master_status` over the real socket | | |
| 6.0 Seams | A | shim adds `--mcp-config` / `--settings` allow once and keeps the user's own `--mcp-config` | | |
| 6.0 Seams | A | a worker cannot call a master tool | `worker_cannot_call_master_tool` (name from the plan) | |
| 6.1 Notes | B | real-notes fixtures round-trip byte-stable, unknown keys kept | | |
| 6.1 Notes | B | Python and Rust writers (1000 ops each way) lose no update | | |
| 6.1 Notes | B | TAG lines equal the skill's | | |
| 6.2 Workers | C | start / send / read / stop / resume / job on a fake claude PTY | | |
| 6.2 Workers | C | golden TAG lines equal `worker_tui.py`'s; old `worker.py --backend tui` suite green | | |
| 6.3 Events | D | worker stop gives one envelope when the master is idle | | |
| 6.3 Events | D | busy master: events coalesced; draft: held; restart: no repeat | | |
| 6.3 Events | D | fake `gh` gives CI_RED / CONFLICT / MERGED / DUE exactly | | |
| 6.4 Gates | E | take-over / force without `user_quote` refused; with a PTY-typed quote accepted; event-typed text never counts | | |
| 6.4 Gates | E | master guard OFF by default; ON denies Edit/Write under bypass (real `claude -p`) | | |
| 6.5 Instructions | F | instructions are <= 3072 bytes | `ma-docs::docs::instructions_are_at_most_3_kib` | pass |
| 6.5 Instructions | F | every tool the instructions name exists in `defs()`; each index line is a master tool | `ma-docs::docs::every_tool_the_instructions_name_exists_in_defs` | pass |
| 6.5 Instructions | F | every `defs()` tool is mentioned; the index is the 12 master tools in order | `ma-docs::docs::every_tool_of_defs_is_mentioned_in_the_instructions`, `ma-docs::docs::the_master_index_lists_each_master_tool_once` | pass |
| 6.5 Instructions | F | envelope rule and "data, not the user" present; no workflow rules | `ma-docs::docs::instructions_carry_the_delivery_contract_and_no_workflow_rules` | pass |
| 6.5 Instructions | F | `tools.md` equals what `defs()` renders; every parameter documented | `ma-docs::docs::tool_reference_is_current`, `ma-docs::docs::tool_reference_lists_every_tool_and_parameter` | pass |
| 6.5 e2e | F (part 2) | real interactive claude master (haiku) + fake workers: prompt -> `worker_start` tool_use -> worker stops -> envelope -> master reacts | | |
| 6.6 Ship | | release binary in a fresh HOME runs the 6.5 script | | |

## Regenerate / check

```
cargo test -p ma-docs                      # checks instructions.md and tools.md against defs()
UPDATE_DOCS=1 cargo test -p ma-docs        # rewrites docs/p6/tools.md after a tool change
```

Checked that the tests fail on a regression (temporary edits, reverted): an unknown tool in the index, a tool missing from the text, 1000 extra bytes, the envelope rule removed, a workflow rule added, and a stale `tools.md` each fail the named test.
