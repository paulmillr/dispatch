#!/usr/bin/env python3
"""copy.py CORPUS: copies the recordings the tests read from Dispatch's replay corpus (the `replays` repository, a
checkout of it at CORPUS): the replays tests' into this folder, the chat tests' into ../chat/replays, the read tests'
into ../reads, the surface's terminals' into ../terminals; writes PROVENANCE.md in each with each file's SHA-256."""
import hashlib, pathlib, shutil, subprocess, sys

TESTS = [
    # files.read: whole files and revision-guarded windows (binary results in chunks).
    "FilesSourceTests/testReadsWholeFilesAndRevisionGuardedWindows",
    # A greeting over ssh, cancelled, and late callbacks.
    "SSHTransportTests/testGreetingCancellationAndLateCallbacksStayWithTheirConnection",
    # A remote end that answers the greeting with bytes that are not the wire, on purpose.
    "SSHBootstrapFallbackIntegrationTests/testInvalidGreetingPreservesShellTmuxAndCommandStatus",
    # Read-only git commands of a real repository.
    "GitEndToEndTests/testQueriesReadARealRepository",
    # Statistics: samples (memory and swap as pairs) and process rows.
    "HostStatisticsStoreTests/testLocalFirstRatesAreUnknownAndMemoryIsExplicitlyCollected",
    # Windows moved between spaces: memberships.place in its variants.
    "TmuxEdgeCaseTests/testSuccessivePendingWindowPlacementsKeepTheLatestSpaceIdentity",
    # A codex chat: history pages that replace what the viewer holds, records, state.
    "CodexMainThreadTests/testStopWithoutTurnIdentityUsesTerminalAndKeepsCLIUsable",
    # A queued message whose delivery failed: a chat queue with an error.
    "SSHSubmissionIntegrationTests/testLocalHerdrExitAfterPastePreservesDraftAndDoesNotSendReturnToShell",
]

# Chats whose records the app merges into items in every way the corpus has (crate::chat).
CHAT = [
    # claude: a tool's call and its result as two records under one id.
    "ClaudeChatIntegrationTests/testLocalDiscoveryComposerThinkingToolsAndExit",
    # pi: its whole transcript resent, `completed` set on an item after the next record began.
    "PiChatIntegrationTests/testHerdrPiChatTransport",
    # codex: a background command's tool item finished after its turn ended.
    "ChatModelPickerTests/testRealLocalChatCommands",
]

# Reads over one block, replayed through the app's surface (surface.test.rs).
READS = [
    # files.read of a whole 8 MiB file.
    "SSHTransportTests/testLargeRemoteReadDoesNotBlockIndependentRequests",
]

# Terminal output played through the pty part (parts/pty.test.rs): codex asking for the terminal's colors, then zsh
# ringing its bell once it is back at the prompt; a shell over ssh writing the clipboard (OSC 52).
TERMINALS = [
    "ChatTests/testChatSwitchInstallsAgentHooksAndReportsRestartForOlderAgents",
    "SSHShellIntegrationTests/testProgramClipboardWritesFollowSettingOnlyOverHelperConnections",
]

corpus, here = pathlib.Path(sys.argv[1]), pathlib.Path(__file__).parent
commit = subprocess.run(["git", "-C", corpus, "rev-parse", "HEAD"], capture_output=True, text=True).stdout.strip()
for folder, tests in [(here, TESTS), (here.parent / "chat" / "replays", CHAT), (here.parent / "reads", READS),
                     (here.parent / "terminals", TERMINALS)]:
    lines = ["# Provenance", "", f"Copied by `copy.py` from Dispatch's replay corpus (`replays/`), commit {commit or 'unknown'}.", ""]
    for test in tests:
        sources = sorted((corpus / test).glob("*.rpl.zst"))
        assert sources, f"no recordings of {test} in {corpus}"
        for source in sources:
            target = folder / test / source.name
            target.parent.mkdir(parents=True, exist_ok=True)
            shutil.copyfile(source, target)
            digest = hashlib.sha256(target.read_bytes()).hexdigest()
            lines.append(f"- `{test}/{source.name}`: SHA-256 {digest}")
    (folder / "PROVENANCE.md").write_text("\n".join(lines) + "\n")
