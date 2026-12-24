# Native topology

- Source: Dispatch replays, commit `f2f50284`.
- Recording:
  `ChatComposerTests/testUnreadActivityFollowsMountedTabsAndSpaces/2bb802b4c1666b2116e9d1bef3f183682d94c868ab805907a2814599b854e3d9.rpl.zst`,
  record 80.
- Recording SHA-256: `abb1f27c5aa9608711a4c98a031422c19135f3da3e256c4528bce3ce0ab9f1db`.
- `extract.rs` selects the first native topology with at least three terminals in corpus path order. It preserves ids,
  parents, sizes, focus, layouts and node order; names become `terminal`, cwd becomes `/`, tty/agent become null.
- The fixture is one captured state. The test derives rotations, reversal and removals of its actual terminal nodes,
  representing native move/close operations. Those derived states are not claimed as captured transitions.
- `extract.rs` wrote `topology.json`: its standard output for the corpus directory; standard error names the
  recording. It compiles only against the `helper/core` of an earlier revision, which is not in this tree.
