# Codex fixtures

Captured traffic, all against the loopback fixture with synthetic prompts. Injected instructions and unrelated records
are left out; paths and IDs are anonymized.

| File | What it holds |
| --- | --- |
| `codex-formatting-0.154.0.jsonl`, `codex-formatting-0.153.4.jsonl` | Rollout records of those Codex versions for the `formatting preview` prompt (`test/codex-chat.py`): user and agent items, tool arguments and output with exit code 7, model metadata, turn records. ChatFormattingTests feeds both in incrementally. |
| `codex-observed-0.153.2.jsonl` | Rollout records of the installed CLI running `tool check` against `scripts/codex_fixture.py`. Tool and message shapes are kept. |
| `hooks-observed-0.153.2.json` | Hook inputs collected after reviewing the fixture's hooks in Codex's own UI, submitting `approval test`, allowing its harmless printf, running `/compact` and quitting. PermissionRequest has no `tool_use_id` in this version. |

Constructed, not captured:

- `codex-content-items.jsonl`: separate status, Markdown, MCP and shell JSON text items, in the wire shapes of the
  Codex source: `protocol/src/models.rs` (`FunctionCallOutputBody`, `FunctionCallOutputContentItem`),
  `core/src/tools/code_mode/mod.rs` (`prepend_script_status`), `core/src/tools/context.rs`
  (`McpToolOutput::response_payload`).
- `codex-0.153.2.jsonl` and `hooks-0.153.2.json`: small boundary cases for partial writes, unknown records and
  overlap.

Not Codex traffic: `codex-command-models.json` is the model catalog the picker and hook tests give a real Codex
(`model_catalog_json`); `tmux-vt.py` is a full-screen program for the tmux tests; `ssh_stream_peer.py` is a scripted
transport peer.

The Codex 0.157 cases in `ChatCommandTests`, `ChatModelChoicesCacheTests` and `ChatRoutingIntegrationTests` are
constructed from the upstream
[Codex source](https://github.com/openai/codex/tree/00c972ed5d6ff6499317fd41b7f23605b8e6850d) at commit
`00c972ed5d6ff6499317fd41b7f23605b8e6850d`. Model names, identifiers and paths are synthetic. The source files and
SHA-256 hashes are:

| Source under `codex-rs/` | SHA-256 |
| --- | --- |
| `tui/src/chatwidget/snapshots/codex_tui__chatwidget__tests__custom_model_display_name_all_models.snap` | `bd1491206a13ac9d477917b530d9b6c303bd75ae6cf764d4b306b9fc266d44fa` |
| `tui/src/chatwidget/snapshots/codex_tui__chatwidget__tests__custom_model_display_name_reasoning.snap` | `2b05fa46372a09b6eaee5e4094b0afa4cd059a467513ef705742976d224a9fc6` |
| `tui/src/chatwidget/snapshots/codex_tui__chatwidget__tests__goal_edit_prompt.snap` | `2ca09140dd2a03f751dabf8721c7e14e0a027c97c1d15eec0597b0b73cf2f9e0` |
| `tui/src/chatwidget/snapshots/codex_tui__chatwidget__tests__review_during_mcp_startup.snap` | `02e77f412b835920ec17a4175339f8edc4a7ce4282a336c5041210d15b93af3b` |
| `tui/src/app/event_dispatch.rs` (Plan-only effort changes) | `bacc97e83ec3644f63e7b1050567bf1c5a67909f79287f9b9aa36823cc653b7e` |
| `protocol/src/protocol.rs` (`TurnStartedEvent.root_turn_id`) | `78c5ae9d664a3985c03caae1d42b7ad12d73e0afa59190bb2bec56d4a2277359` |
| `core/src/hook_runtime.rs` (review hooks use child turn IDs) | `7c1d358b03fbe9d9069ba54c2251368d6f59afa7dedf071b26d2c80d65339dd5` |

## Refreshing a capture

Record real traffic with `python3 test/codex-chat.py --keep /tmp/new-results`, using synthetic local prompts only.

- All identifiers are synthetic: thread, turn, message, tool-call, tool-output and process IDs, nested ones too.
- Each capture starts at 2000-01-01T00:00:00Z. Every other timestamp, nested epoch numbers included, moves by the same
  amount, so order and durations hold. UUIDv7 identifiers encode a time as well: changing the JSON dates is not
  enough.
- Constructed fixtures use neutral dates, with explicit clock times and time zone offsets where they test parsing or
  display.
- Review every nested field and tool output before committing; replacing the top-level session ID is not enough. Raw
  `rollout-*.jsonl` files are ignored by git and kept out of test resources and VM syncs.
