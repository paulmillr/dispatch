# Fixtures

Extracted by `generate.py` from the Dispatch replay corpus (https://github.com/paulmillr/dispatch-replays, commit f2f50284d19b9760ead603d0db410a05298e1090): real tmux control-mode traffic recorded by Dispatch's tests. `in` lines are what the multiplexer sent, `out` lines what the recorded client wrote.

- `tmux-control.lines`: 4842 lines, 278803 bytes
  - `TmuxIntegrationTests/testControlModeCreatesNativePanesAndReconnectsToSurvivingShells/2bddd4f9bcef1f4135788c6ec0db8986ff50e92e8f786628007394eaa4bfa1dc.rpl.zst`
  - sha256 `6b17760ed5aca77d46b1122b563a1098ef07d9c5c74a1e9f869c4635ccba9bcc`
- `tmux-layouts.lines`: 1562 lines, 123684 bytes
  - `TmuxChatIntegrationTests/testLayoutsRearrangeFourExistingWindowsWithoutCreatingShells/31e7c56318f6a6fca78971986ad458e5f25e4ff0f2b176415b0e4973e7d52d31.rpl.zst`
  - sha256 `3ebce4ed3ec86cf5946549731698d5cabac428a940ecfd0aa4c41b667830cdb8`
- `tmux-session.lines`: 1088 lines, 73978 bytes
  - `TmuxEdgeCaseTests/testInitialFocusNativeWindowSelectionAndSessionSwitch/17cedbb6fe78d4868259cc8c5afcbc95b7e095c7709b2ba2fc334c364bf660dc.rpl.zst`
  - sha256 `409189ec87a17bd9791047851cd6b81b453cd1efe780d21e25dbb1eb7b19c52f`
- `tmux-find.lines`: 1017 lines, 262284 bytes, cut after 262144 bytes
  - `TmuxOutputPerformanceTests/testFindAndLargeOutputKeepNativePaneResponsive/4830d5a8a234dafdf71283669a27a43234da082347f977215d53a9eac1c81fb8.rpl.zst`
  - sha256 `a7be085ef4efa7f14f3ad85b15a91c47644c0ebf9ad5d1bf877c31813cef3051`
- `tmux-tui.lines`: 1529 lines, 262781 bytes, cut after 262144 bytes
  - `SSHPiIntegrationTests/testRemoteTmuxPiChatAndBranchReconnect/737bccf308d4b041226072569ffa452bb412a0555e9c735614352377bae80df3.rpl.zst`
  - sha256 `9c1c2577e563e1d627c92f8b446e13af8963ffc110649283ee30533dfc934cf4`
- `tmux-linked.lines`: helper capture from `dispatch-replays`
  - `TmuxEdgeCaseTests/testLinkedWindowAliasesShareOneNativeSpace/fd8063ca04685110859cb71b95787ea53a8c3f27e9877bc6491c11e36c4322b3.rpl.zst`
  - recording SHA-256 `e2261a7b0a91440c7a2987515eba12964c2098cdfbec7a3ce611bd8e512fa868`
  - fixture SHA-256 `fc225c6ff0b9e5fe84ab5ec79eabee72c1f18b1e90fa47cbfc41662baf0dc05b`
  - Extracted without changing traffic by a script that is not in this tree. Only complete control-mode conversations are retained.

- `tmux-groups.lines`: captured by `record-tmux.py`.
  - Producer: tmux 3.5a
  - Binary SHA-256: `2967b531cb415b19afbc153bc19eff1c2e461726781a36c27c855a166bb36d4b`
  - Recorder SHA-256: `fdff65277195905bd0629af55eea52dbc32da203928670a20456b086d9aeea33`
  - Fixture SHA-256: `fdd155335904409bcfb99ee70c913fd186c4e4e24f96567ef9dc92164800733d`
  - 356 recorded input/output lines from a private server and cat panes at /.
  - Includes window-group creation/order/moves, break/join, layout/zoom, native commands, raw/literal/named keys, pause/continue, prefix table, and a failed command-list member followed by successful calls.
  - Reproduce with `python3 record-tmux.py --directory ./recordings`; group UUIDs and native stamps vary. Every pane is explicitly titled.

- `tmux-startup.lines`: `HostLinuxIntegrationTests/testLinuxIdentityAndCreationInRemoteTmux/c0fa729c5d6bd9ae93d3ff29fe9c2ec6695ff631e7222a516c768c041fd49846.rpl.zst`; recording SHA-256 `c0a5c05e4600f590bc181e21f270cadf6eb1508adcf73d02899da4bdc9f37049`; section `mux/1`, fd27, uncut.
  - Fixture SHA-256 `40ac1df6cbd569f6c764151d7dfb8e073f174d77846714f2358e7d8deff2e233`; extracted with `generate.py::tmux` (generator SHA-256 `5d2c56e1dc4a4ce952c6b011b1d928164f1245d2f511ee3e35bc05373bbc2e85`, capture binary SHA-256 `0754465d3e4e9e3c0b3654004b0cb4f4c6a2eacb981efa989c4f645db72255e2`).
- `tmux-border.lines`: `TmuxEdgeCaseTests/testPaneBorderRowsAndRestoredTitles/208d9fa3c0e233ef5f30b321ca34f6741caa50ad07a1d3e0e1ef6fb7ec4ce691.rpl.zst`; recording SHA-256 `0362c290d21c52e9706080160146676f5a1008eb1a02f5a8c16a4e9f93bf63e2`; section `mux/1`, fd22, uncut.
  - Fixture SHA-256 `73cc0905f3c775b6f9ed28597bac9f9553cec2b88a890785be38ff9dc624cdbf`; extracted with `generate.py::tmux` (generator SHA-256 `5d2c56e1dc4a4ce952c6b011b1d928164f1245d2f511ee3e35bc05373bbc2e85`, capture binary SHA-256 `0754465d3e4e9e3c0b3654004b0cb4f4c6a2eacb981efa989c4f645db72255e2`).

- `tmux-prefix-3.5a.lines`: actual tmux 3.5a private control client, cat pane at `/`, title `fixture`, complete native topology, custom prefix `C-a`, repeat-time777, two native bindings (x/display-message and repeatable Right/resize-pane), followed by the actual missing-prefix-table error after unbinding. Reproduce by setting these native options/bindings, then `show-options -gv prefix`, `show-options -gv repeat-time`, `list-keys -T prefix`; after `unbind-key -a -T prefix`, repeat those three reads. Native bytes unchanged. Binary SHA-256 `2ebd2e3a1c671f8d03bb6dbe70fbef8c50745787fb26e9ec9551b17d01274091`; recorder SHA-256 `c3de47a42abc4bb0cc0cec8ca0ca9582d63c8f1dc327cd979184c068cab170f9`; recording/fixture SHA-256 `cd1ef8e2843e7c734071f73a38d3860ef293f060acc628f9ec7aae3edfa13c98`.

- `tmux-prefix-3.7.lines`: actual tmux 3.7 private control client, cat pane at `/`, title `fixture`, complete native topology, custom prefix `C-a`, repeat-time777, two native bindings (x/display-message and repeatable Right/resize-pane), followed by the actual missing-prefix-table error after unbinding. Reproduce by setting these native options/bindings, then `show-options -gv prefix`, `show-options -gv repeat-time`, `list-keys -T prefix`; after `unbind-key -a -T prefix`, repeat those three reads. Native bytes unchanged. Binary SHA-256 `b154c8febcbdd58427da85c9a9e39e32c49b210abac0adef229219b853663535`; recorder SHA-256 `c3de47a42abc4bb0cc0cec8ca0ca9582d63c8f1dc327cd979184c068cab170f9`; recording/fixture SHA-256 `af8545ce71db918de861cec708dbf33d2ae7d4d9ebefbd9ac91692ec524e0fd8`.

- `native-input.lines` and `native-processes.lines`: real helper Native/Core API capture, four `/bin/cat` PTYs at100x30, with an empty child environment and working directory `/`.
  - Source: Dispatch revision `6624e1d1b0bbc5f31ec25a89a2f2530c983ae2e9`; exact Native `helper/multiplexers/native/src/mux.rs` SHA-256 `08eea323771c8f9543e7d4da4a7396f2c609f2fdf2515e97e82aebf6383b1679`, Core `helper/core/src/api.rs` SHA-256 `d2210467828c0bbb9f71d274cd0ab259bcbb1d8559e203a9692abedd5663fc99`.
  - Input calls: raw `recorded\n`, `Input::Paste("paste")` then `Key::Enter`, and65536bytes repeating `recorded\n`. The19actual writes preserve the17+1intent boundary and a11776-byte first short write followed by15writes of3584bytes.
  - Original certified2265-record capture SHA-256 `737d8c2a5becba1c41414c27c4b0673fccf4e57f3434f297e5b0c556a850a414`. `native-input.lines` retains each original write argument body and its actual returned bytes; no fabricated progress. SHA-256 `8749e158da5a0417285eee72a78e1bc65c90c1cb1b8cd1bd8c94e4243ed3025d`.
  - Four complete public API Processes are decoded/re-encoded with Process::read/value and wire::body plain encoding, with whole readback equality. No kernel-only identity fields enter that API projection. `native-processes.lines` SHA-256 `89bdd89c8c85266d6b3c616acd03288cf72f4d52c20be562bbb6a185809057ca`.
  - `native-foreground.lines` carries all9complete native foreground replies from the same capture. Existing plain-job codec round trips the whole group/member values. SHA-256 `71fdf9428f183db21f1d27c49aa40fe3b9d4d890de8c2b6f29317909a5324d19`.

- `native-group-foreground.lines` and `native-group-processes.lines`: the same Native/Core sources with one real `/bin/sh` PTY running `{ printf 'native-group-ready\\n'; exec /bin/cat; } | /bin/cat`, environment cleared, cwd `/`,100x30. The output marker proves both pipeline children are ready before Control; no timing assumption. The original Native returns control_process_unavailable for this complete3-process foreground group.
  - Certified65-record capture SHA-256 `7ba3c52f0d98069021dee1e6219c9efb5e07480f3e77c87c8dc0d66e85dff310`;2complete foreground replies and3complete public API Processes, extracted with the same whole plain-codec checks.
  - `native-group-foreground.lines` SHA-256 `0aa101e06cf24ae35a95db418b5b641dfd8641f65805432943d62f6aa1e38fd6`.
  - `native-group-processes.lines` SHA-256 `79a7a0902ee16e3b025d34d90cd53d6ef0fa2f0e5f9c9c766e50b1da19997b0c`.
