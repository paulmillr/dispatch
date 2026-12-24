# Provenance

Of the files beside this folder:

- `../archive.jsonl` is an unchanged 600-line prefix (bytes 0..388364) of the Claude transcript read in
  `ClaudeHistoryTests/testRecentClaudeHistoryKeepsEveryOlderTurnAndIndependentLiveCursor/e754982839d1dfa194e6e3c22ed335e19dba8870033643bada90274041944083.rpl.zst`
  (capture SHA-256 `458f72fb3646ae7e2976d42d3d82d5d779556e126ba7140c5cac4978f86db0ef`). Native `file.done` records
  34..114 cover the complete 2596947-byte file; stable before/after metadata and identical overlapping bytes were checked
  before extracting its prefix. Full source SHA-256: `1710512e53e3b60f95959d862a0d21e610fd758f05198bad0393e5eaf4126791`;
  prefix SHA-256: `d739384b26a7cb96fc06515f9a587c5f9c648d4829a7d1abfc1b61a78e3049fc`. The prefix ends at a newline and
  spans native recent (400 lines) and earlier (200 lines) pages; no native record was rewritten.
- `../turns-nanocodex.jsonl` is unchanged from Dispatch's `DispatchTests/Fixtures/nanocodex-0.6.5.jsonl` at commit
  `6624e1d1b0bbc5f31ec25a89a2f2530c983ae2e9`, 3494 bytes, SHA-256
  `a081ca5c0b80f80fac0e9c3ce474fbdf53402a4060a72441c5b8919d458e40e3`. The native rollout covers an accepted prompt,
  steer, tool result and completed turn.
- `../oracle.jsonl` holds the app's items (Dispatch/Chat at commit `6624e1d1b0bbc5f31ec25a89a2f2530c983ae2e9`, its item
  functions run as they are) of the chats in the recordings that `../../replays/copy.py` names, from corpus commit
  f2f50284d19b9760ead603d0db410a05298e1090. Those recordings are not in this tree.
