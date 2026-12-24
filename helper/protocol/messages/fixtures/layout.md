# Forty-pane layout fixture

`tmux-40.json` is a real tmux layout as the typed mux export: 39 binary dividers, 40 panes, 79 preorder records, logical
depth 39. Each record carries its child count outside its cell, so a reader can walk the tree past cells it does not
know, without recursive messages. `lib.test.rs` checks that, and that whole `Tiling` and `Window` values round trip.

- Recorded from tmux 3.5a (binary SHA-256 `2967b531cb415b19afbc153bc19eff1c2e461726781a36c27c855a166bb36d4b`) in control
  mode: a private 161x30 server with 40 cat panes at `/`. The 343-line recording has SHA-256
  `25550f5e387c2383a6121124219480a40fa28037127b680999d31ff510846861`, its recorder
  `112819c0eea5f5c10f7eaa252a62abefd876324159a7d7d53aef86d238c2bf16`.
- `tmux-40.json` has SHA-256 `c63e3d1d3fa9c785625855219494a76066674f654324f2b2a2d814ba762c9c2f`. The program that
  exported it (source SHA-256 `aa6178721c52248cd8cebcafd91f0627232885d88d8fa609aaddcf6b54abb26d`) folded tmux's splits
  to the right, in order, and is not in the tree.
- All original rectangles and exact integer weights are kept; the root has no weight. The pane ids are the ones that
  were allocated: 4, then 43 down to 5. Divider ids are absent because none had been allocated; none are invented.
- Regenerate the Rust fixture from `helper/protocol/messages` (standard library only):
  `python3 fixtures/layout.py fixtures/tmux-40.json rust > fixtures/layout.rs`.
