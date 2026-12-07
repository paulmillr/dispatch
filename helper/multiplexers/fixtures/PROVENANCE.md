# Fixtures

Extracted by `generate.py` from the Dispatch replay corpus (https://github.com/paulmillr/dispatch-replays, commit f2f50284d19b9760ead603d0db410a05298e1090): real tmux control-mode and herdr API/terminal-stream traffic recorded by Dispatch's tests. `in` lines are what the multiplexer sent, `out` lines what the recorded client wrote.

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
- `herdr-moves.lines`: 256 lines, 197026 bytes
  - `HerdrTests/testMovedSplitWindowKeepsItsServerSplitInNewAndExistingSpaces/c30497460f05991387d970c55cb7c079e70bed72722f07aaae8731745b866fd9.rpl.zst`
  - sha256 `9786d0fb0a084c392c25485570e2cb7401d0fd3108446e581ed37335f9c89012`
- `herdr-agents.lines`: 204 lines, 159455 bytes
  - `SSHClaudeIntegrationTests/testRemoteHerdrClaudeReattachmentRejectsOldApprovalAndRecoversQuestions/5951d37209a67120a50375e39157be476a8814a1fb246b04f5c4224e578e7348.rpl.zst`
  - sha256 `31f8a4ba8054c99e175ac28745849c5cac85d54baed111c9ba714f3efcb89aad`
- `herdr-frames.lines`: 108 lines, 263274 bytes, `pane:` lines only, cut after 262144 bytes
  - `ChatModelPickerTests/testRealSSHHerdrChatCommands/43762cf861a3c5d96da08046aa2784447f9eb74f15cbe94d658d3ea1c61f64f7.rpl.zst`
  - sha256 `7f830ab8ebac49105de9dbf0f672b34bb96f6a95987f6d89649456262f161eec`

- `tmux-linked.lines`: helper capture from `dispatch-replays`
  - `TmuxEdgeCaseTests/testLinkedWindowAliasesShareOneNativeSpace/fd8063ca04685110859cb71b95787ea53a8c3f27e9877bc6491c11e36c4322b3.rpl.zst`
  - recording SHA-256 `e2261a7b0a91440c7a2987515eba12964c2098cdfbec7a3ce611bd8e512fa868`
  - fixture SHA-256 `fc225c6ff0b9e5fe84ab5ec79eabee72c1f18b1e90fa47cbfc41662baf0dc05b`
  - Extracted without changing traffic using `python3 streams.py tmux REPLAY > tmux-linked.lines`; `streams.py` imports `extract.py`. Only complete control-mode conversations are retained.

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

- Native Herdr observation fixtures below use public JSON snapshots and actual CLI-rendered/native traffic. Reproduce with `record-herdr.py --binary HERDR --directory OUTPUT --cols 17` (300 for wide, --modes for modes); the recorder disables updates and runs private cat panes at /.
- `herdr-native19.lines`: Herdr0.8.0, protocol19; binary SHA-256 `b872ea7e40fa2cb17e857ac9b62b1bf26db7b403c622f5d2f3f5b35f6e9acd28`; fixture SHA-256 `fddb57efaf176379174cf89926f7263d805997a4ef1ec834395d920f94ea3bc4`.
- `herdr-native19-wide.lines`: Herdr0.8.0, protocol19; binary SHA-256 `b872ea7e40fa2cb17e857ac9b62b1bf26db7b403c622f5d2f3f5b35f6e9acd28`; fixture SHA-256 `279a4bf61f9f285cb4ea693b35e3300899e1db5fe0203378c87f3dbb0dfa26a5`.
- `herdr-native22.lines`: Herdr0.9.5, protocol22; binary SHA-256 `14d9e8bc8b4a9e0118d77c32266f76d461f09b40342eb23752960bd89f59929d`; fixture SHA-256 `b4752699262fd33e9f653ef6092763783635b0c8230c7636c5c0c71c601151ae`.
- `herdr-native22-wide.lines`: Herdr0.9.5, protocol22; binary SHA-256 `14d9e8bc8b4a9e0118d77c32266f76d461f09b40342eb23752960bd89f59929d`; fixture SHA-256 `22b2cbd186a157d857f245cfae711e97a086b1473a04ee1f9a561e0cdf8d4393`.
- `herdr-native22-modes.lines`: Herdr0.9.5, protocol22; binary SHA-256 `14d9e8bc8b4a9e0118d77c32266f76d461f09b40342eb23752960bd89f59929d`; fixture SHA-256 `2ba0d83afa3f99eba4b72e3f86bc5e6c2f9d650e093fecd6479078c96332623f`.
- `herdr-native22-release.lines`: Herdr0.9.0, protocol22; binary SHA-256 `4fa1a01158dd8043da92d31b270780b0dcc10603038d9b61cac4d81ab63fb71f`; fixture SHA-256 `ecf7f2b5546fe4a0b4d7ff6a7a343a2f197737b6cb3ac700874105f84d694c07`.
- `herdr-api-error.lines`: Herdr0.9.5, protocol22; binary SHA-256 `14d9e8bc8b4a9e0118d77c32266f76d461f09b40342eb23752960bd89f59929d`; fixture SHA-256 `3735c5bef32fef1ba06aad343eb934e0dad1e85df073d39d8bd936638d3a4c8a`.
  - Included recorder SHA-256 `c9c4c9cbbc272ae342b9a273ad23ca765d258775665e44a0ddc396182a1acb81`. Public error request/reply is retained from record-observation.py; native19 Hello uses its actual released discriminator1. Protocol20 is unreleased and unsupported; unknown versions use public reads.

- `herdr-rename19.lines`: actual Herdr0.8.0 API initial snapshot, three scoped rename request/reply pairs and their confirming snapshots. Native JSON bytes unchanged. Binary SHA-256 `b872ea7e40fa2cb17e857ac9b62b1bf26db7b403c622f5d2f3f5b35f6e9acd28`; full recording SHA-256 `17b77194f4cff2e7cb8fad2fb9791b0f206c21049904909ffabbce543b7a70e7`; recorder SHA-256 `eb38634336a037fe78a12d390292e69b7c17ab38380f0d22bc197b94a5625745`; fixture SHA-256 `c95165d067d2bea94865fbd8ba964020dcfd8a0164aa98c6a47727a0fbe34280`. Requests use command:41..43 and confirmation141..143; initial snapshot has its own channel.

- `herdr-rename22.lines`: actual Herdr0.9.5 API initial snapshot, three scoped rename request/reply pairs and their confirming snapshots. Native JSON bytes unchanged. Binary SHA-256 `14d9e8bc8b4a9e0118d77c32266f76d461f09b40342eb23752960bd89f59929d`; full recording SHA-256 `6ba0e34a19b80d3c52d26269c6d88c7abe0a52ecc707d7a3064f0a0eaed92e23`; recorder SHA-256 `eb38634336a037fe78a12d390292e69b7c17ab38380f0d22bc197b94a5625745`; fixture SHA-256 `7d7f00b54e4d08e0ea791fce99eb56f3aef4eca403b3c691d642e5331ae04c05`. Requests use command:41..43 and confirmation141..143; initial snapshot has its own channel.

- `herdr-io-error.json`: three unchanged `capture inspect` operation/rest records from `SSHLinuxIntegrationTests/testLinuxHerdrApprovalHooksAndCustomHomeTrust/79f9ffae1e2ac7d369ed8add6e9589b5d6027887fc51845f9fece32360c407a1.rpl.zst`, section mux/2, records12701(connect),12705(snapshot request),12714(read failure). This is captured IO metadata, not invented native bytes. Recording SHA-256 `196f4241fc5505542a9d488f1da21accc4e45e4bf4c9e6f1cc6d2e3109c12bd7`; inspector output SHA-256 `22b80df6e0de215fa0cc57aba7f428e946a31a4ba86e1548960b9d1cb9736512`; capture binary SHA-256 `0754465d3e4e9e3c0b3654004b0cb4f4c6a2eacb981efa989c4f645db72255e2`; fixture SHA-256 `b4845251da763c917311eee4c7dfbf4fb87f43c8ceb7f71366fa4bf95c3c3499`. The failed API job has no reply or buffered bytes.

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

- `herdr-restore.lines`: 10 control lines, 10144 bytes, from upstream Dispatch 2dc162c95d865a9e8ef16a2a34b6f1fdb64a2db4's own capture run (`./run.sh --test --capture`) of `HostNativeIntegrationTests/testSSHInsideHerdrSplitPreservesStableTerminalAndRestoresGeometry`, recording `helper-11690-1793337047398269000.rpl.zst` (SHA-256 `326269cf49da6e76dc0a61e1591da60cf75171da1242f555bfdda0627da801e0`; in that run's `build/captures`, archive SHA-256 `c05ca2616872227f6b57ccc4fe411f26bf494b955c774cde06984597a1b02fcd`), read with that revision's capture-built helper (`capture inspect`, SHA-256 `91f1a7212b9e6fdfa301d983cea2018b1226feeda041fc91a846954d80c492b1`) through `generate.py`'s `herdr(helper, path, 'mux/2')`, control channel only. Kept: the session snapshot reply just before the first `pane.move` (a 2-pane tab split right at 0.62), then each `pane.move` request, its reply and the first snapshot reply after that reply, through the second restore move: the extraction into workspace `Space A` and upstream's restore (the first terminal into a new tab of `w1`, the other beside it, right, 0.62). Native JSON bytes unchanged (upstream's numeric request ids). Fixture SHA-256 `d7f45804ab5710eddc52cd6a4963d79044ca15606bcaf5613ed9977499abbdde`.
