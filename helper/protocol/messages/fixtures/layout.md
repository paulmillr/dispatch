# Forty-pane layout fixture

- Producer: tmux3.5a, binary SHA-256 `2967b531cb415b19afbc153bc19eff1c2e461726781a36c27c855a166bb36d4b`.
- Original343-line control recording SHA-256 `25550f5e387c2383a6121124219480a40fa28037127b680999d31ff510846861`; recorder SHA-256 `112819c0eea5f5c10f7eaa252a62abefd876324159a7d7d53aef86d238c2bf16`. Private161x30 server with40 cat panes at `/`, recorded by tmux control mode.
- `tmux-40.json` is the exact typed mux export, SHA-256 `c63e3d1d3fa9c785625855219494a76066674f654324f2b2a2d814ba762c9c2f`. Export source SHA-256 `aa6178721c52248cd8cebcafd91f0627232885d88d8fa609aaddcf6b54abb26d` transforms the observed model using `helper/multiplexers/tmux/src/topology.rs::Layout::split`'s ordered right fold, then iteratively emits records. All original rectangles and exact integer incoming width/height weights survive; root weight is absent. Actual allocated mux pane ids are4,43..5. Divider ids are absent because that observing source had not allocated them; none are invented.
- The result has39 binary dividers/40 leaves/79 preorder records and logical depth39. Each record carries its child count outside its cell union. Counts permit traversal even for unknown cell variants; no recursive messages, duplicate edges or increased wire depth limit.
- From `helper/protocol/messages`, reproduce both generated fixtures with the standard-library-only renderer:
  - `python3 fixtures/layout.py fixtures/tmux-40.json rust > fixtures/layout.rs`
  - `python3 fixtures/layout.py fixtures/tmux-40.json swift > ../swift/Tests/DispatchWireTests/LayoutFixture.swift`
- Tests compare whole standalone Tiling and Window frames, and the complete parentage/pane order after all split cells become unknown. Independent metadata fixtures preserve absent/zero/full-range divider ids and incoming weights.
