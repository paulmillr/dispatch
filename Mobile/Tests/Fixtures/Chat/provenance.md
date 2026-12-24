# Chat fixtures (iPhone)

The real helper's `chat.page` replies for transcripts read without a live terminal (the archive read), stored DECODED
as JSON: a list of pages, each `{records, earlier, state, snapshot}` as the codec of the helper that recorded them
produced it (the JSON protocol before `helper/protocol/messages/api`). `ChatSessionTests` replays them through a scripted
helper (`ChatTestSupport.swift`) inside that protocol's `chat.history` notifications.

| fixture | transcript | records |
| --- | --- | --- |
| claude-thread | constructed Claude Code transcript (`test/mobile-chat-fixtures.py`): the M4a mockup's two turns, five and four tool calls, 1m 26s and 52s | 26 |
| codex-formatting-0.154.0 | `DispatchTests/Fixtures/codex-formatting-0.154.0.jsonl` (real Codex 0.154.0 rollout) | 5 |
| codex-observed-0.153.2 | `DispatchTests/Fixtures/codex-observed-0.153.2.jsonl` (real Codex 0.153.2 rollout) | 5 |

Producer: `test/mobile-chat-fixtures.py` compiled `test/mobile-chat-record.swift` with the production client of that
protocol (HelperConnection), ran the helper's `--stdio` with a private HOME and wrote the replies. That client and that
command are not in this tree, so the script needs a checkout that has them.
Edits: the snapshot's generation and file identity (device, inode) are neutral values. Identifiers, paths and times
are those of the inputs (synthetic: /work and /tmp/project paths, 2000-01-01 times).

Approvals and questions have no archive read; the tests build `interaction.opened` values in the shape
that protocol's helper produced from the real PermissionRequest hook input in
`DispatchTests/Fixtures/hooks-observed-0.153.2.json`.
