# HelperClient fixtures

`mux-native-keys.json` holds 53 trees taken from recorded test runs: 26 of the helper's own terminals, 16 of tmux and
11 of herdr. `HelperAppTests.testMuxNativeKeysAreIndependentOfOpaqueNodeNumbers` decodes each one and checks that
every node the app shows keeps its server's own key, whatever number the helper gave it.

Each record has:

- `name`: the test whose recording it came from; `source`: that recording's app link capture (`link-<pid>-0.rpl.zst`);
  `sha256`: that file's hash; `record`: the record in it that held the tree;
- `backend` and `native`: which backend the tree is of, and whether it is the helper's own terminals (`native`);
- `tree`: the `mux_tree` value as the wire encodes it, in Base64. Protocol versions only append fields, so it still
  reads;
- `keys`: the native key expected for each node number.

The captures came from the replay corpus as it was when the file was added (commit `4c31c69c`, 2026-12-07). They are
not in `replays/` or its history, so the hashes name them but the records cannot be read again. No script in this
repository writes the file. The tmux keys carry the recording machine's user id and the test servers' process ids,
start times (2026-10-23) and socket inodes; no names or paths.
