import DispatchCore
import Foundation
import XCTest
#if canImport(AppKit)
@testable import DispatchApp
#else
@testable import DispatchMobile
#endif

/// A test case's app capture and replay (spec "Replays": the helper writes every capture, the app's I/O goes to it as
/// system.call), the same for the Mac's and the iPhone's tests: before anything of the case runs it replays its
/// recorded case from the corpus (`Corpus.journal`), else records into its capture staging folder when the runner
/// captures (DISPATCH_TEST_CAPTURE=1); its end (`finish`, the case's last teardown: after everything it started has
/// stopped) is AppReplay's verdict.
enum AppCase {
    /// The runner's id of `testCase`: `<bundle>/<Class>/<test>`.
    static func identifier(_ testCase: XCTestCase, bundle: String) -> String {
        let parts = testCase.name.trimmingCharacters(in: CharacterSet(charactersIn: "-[]"))
            .replacingOccurrences(of: ".", with: "/").replacingOccurrences(of: " ", with: "/")
            .split(separator: "/")
        // XCTest also supplies "-[Class test]" without the module; callers always use runner ids.
        return ([bundle] + parts.suffix(2).map(String.init)).joined(separator: "/")
    }

    /// test/suites.json's `transports` (the cases that run in their own transport), read from the checkout when the
    /// runner names none (upstream's runner does not pass them).
    private static let suiteTransports: [String: String] = {
        struct Suites: Decodable { let transports: [String: String]? }
        let url = System.checkout.appendingPathComponent("test/suites.json")
        return (try? JSONDecoder().decode(Suites.self, from: Data(contentsOf: url)))?.transports ?? [:]
    }()

    /// How a case began: replaying its recorded case, or recording into `folder` (none: live).
    struct Begun { let replaying: Bool; let folder: URL?; var previous: String? = nil }

    /// Begins the case `identifier` before anything of it runs: its recorded case in `corpus` replays (no I/O; it fails
    /// where the app does what the recording did not), else, when the runner captures, it records into its staging
    /// folder. Setup errors throw before any case fixture or body runs.
    static func begin(_ identifier: String, corpus: Corpus) async throws -> Begun {
        // The case's transport, read by its helpers and their panes as they start (relay.rs `Mode`; unset: auto):
        // test/suites.json's for this case, else the run's (test/selection.py `transport`).
        let cases = try System.environment("DISPATCH_TEST_TRANSPORTS").map { try JSONDecoder().decode([String: String].self, from: Data($0.utf8)) }
            ?? suiteTransports
        let transport = cases[identifier] ?? System.environment("DISPATCH_TEST_TRANSPORT") ?? "auto"
        if transport == "auto" { unsetenv("DISPATCH_TRANSPORT") } else { setenv("DISPATCH_TRANSPORT", transport, 1) }
        try AppReplay.reset()
        if let journal = try corpus.journal(identifier) {
            try await AppReplay.begin(url: journal, replaying: true)
            return Begun(replaying: true, folder: nil)
        }
        guard System.environment("DISPATCH_TEST_CAPTURE") == "1" else { return Begun(replaying: false, folder: nil) }
        guard let previous = System.environment("DISPATCH_CAPTURE") else {
            throw HelperFailure(code: "capture", message: "Whole capture requires DISPATCH_CAPTURE")
        }
        let folder = try staged(identifier)
        try FileManager.default.createDirectory(at: folder, withIntermediateDirectories: true, attributes: [.posixPermissions: 0o700])
        setenv("DISPATCH_CAPTURE", folder.appendingPathComponent("helper-%p.rpl.zst").path, 1)
        do { try await AppReplay.begin(url: folder, replaying: false) }
        catch { setenv("DISPATCH_CAPTURE", previous, 1); throw error }
        return Begun(replaying: false, folder: folder, previous: previous)
    }

    /// The case's end, once everything it started has stopped: what the app sent reaches its helper, which stops; a
    /// replay that left its recording fails the case with where.
    static func finish(_ identifier: String, _ begun: Begun) async {
        defer { if let previous = begun.previous { setenv("DISPATCH_CAPTURE", previous, 1) } }
        do {
            try await AppReplay.finish()
            if begun.replaying { print("App replay verified: \(identifier)") }
        } catch { XCTFail("App journal incomplete: \(error)") }
    }

    /// A capture's staging root (the runner's DISPATCH_CAPTURE=<root>/helper-%p.rpl.zst): each case records into
    /// <root>/<TestFile>/<test>/, the runner's tests.json naming each class's file.
    static let staging = System.environment("DISPATCH_CAPTURE").map { URL(fileURLWithPath: $0).deletingLastPathComponent() }
    private static let files = staging.flatMap {
        try? JSONDecoder().decode([String: String].self, from: Data(contentsOf: $0.appendingPathComponent("tests.json")))
    } ?? [:]

    /// Where a capture stages the case `identifier`.
    static func staged(_ identifier: String) throws -> URL {
        let parts = identifier.split(separator: "/").map(String.init)
        guard let staging, parts.count == 3, let file = files[parts[1]] else {
            throw HelperFailure(code: "capture", message: "No test file declares \(parts.dropFirst().first ?? identifier) (tests.json)")
        }
        return staging.appendingPathComponent(file).appendingPathComponent(parts[2])
    }

    /// The app journal folder of each case recording now (`begin`'s), until its end is logged.
    nonisolated(unsafe) static var journals: [String: String] = [:]

    /// A capture's case boundaries beside its staging (`cases.jsonl`, by which helper/captures/store.py selects the
    /// passed cases): the case's start, and its end with its journal folder and outcome. Nothing outside a capture.
    static func log(_ testCase: XCTestCase, _ identifier: String, _ event: String) {
        guard let cases = staging?.appendingPathComponent("cases.jsonl") else { return }
        var value: [String: Any] = ["case": identifier, "event": event, "time": Date().timeIntervalSince1970]
        if event == "end", let journal = journals.removeValue(forKey: identifier) {
            value["journal"] = journal
            value["outcome"] = testCase.testRun?.hasSucceeded == true
                ? ((testCase.testRun?.skipCount ?? 0) > 0 ? "skipped" : "passed") : "failed"
        }
        guard var line = try? JSONSerialization.data(withJSONObject: value) else { return }
        line.append(0x0a)
        if !FileManager.default.fileExists(atPath: cases.path) { FileManager.default.createFile(atPath: cases.path, contents: nil) }
        guard let file = try? FileHandle(forWritingTo: cases) else { return }
        defer { try? file.close() }
        _ = try? file.seekToEnd()
        try? file.write(contentsOf: line)
    }

}

/// A test bundle's replay corpus, `<root>/<TestFile>/<test>/` (DISPATCH_REPLAYS: another root than the checkout's
/// replays/): a test with a recorded case there replays it, one without runs live (recorded when the runner captures).
/// DISPATCH_LIVE=1 runs every test live; DISPATCH_REPLAY_REQUIRED=1 fails a test without one.
struct Corpus {
    let root: URL
    /// The file declaring each class (`class Name:` in the bundle's `sources`).
    let files: [String: String]

    init(sources: [URL], checkout: URL) {
        root = System.environment("DISPATCH_REPLAYS").map { URL(fileURLWithPath: $0) } ?? checkout.appendingPathComponent("replays")
        var files: [String: String] = [:]
        for source in sources {
            let urls = FileManager.default.enumerator(at: source, includingPropertiesForKeys: nil)?.compactMap { $0 as? URL } ?? []
            for url in urls where url.pathExtension == "swift" {
                for line in (try? String(contentsOf: url, encoding: .utf8))?.split(separator: "\n") ?? [] {
                    guard let range = line.range(of: "class "), range.lowerBound == line.startIndex || line[line.index(before: range.lowerBound)] == " " else { continue }
                    let name = line[range.upperBound...].prefix { $0.isLetter || $0.isNumber || $0 == "_" }
                    if line[range.upperBound...].dropFirst(name.count).drop(while: { $0 == " " }).first == ":" {
                        files[String(name)] = url.deletingPathExtension().lastPathComponent
                    }
                }
            }
        }
        self.files = files
    }

    /// Tests that always run live: Secure Enclave keys must exercise the hardware; the others passed live but their recordings
    /// did not replay, so they are never replayed.
    static let alwaysLive: Set<String> = [
        "DispatchMobileTests/KeyStoreTests/testSecureEnclaveKeyWhenAvailable",
        "DispatchMobileTests/ChatRedesignTests/testASideQuestionForksReadsAndEndsItsOwnConversation",
        "DispatchMobileTests/ChatRedesignTests/testAllowChangesReopensTheSideWritable",
        "DispatchMobileTests/FilesListingTests/testCountsAreBoundedCancelledAndRememberFailures",
        "DispatchMobileTests/PlainShellFeedTests/testALostShellExitsWithoutAStatus",
        "DispatchTests/ChatPatchTests/testRealAppServerStreamsPatchBeforeCompletion",
        "DispatchTests/ChatRoutingIntegrationTests/testTwoRealCodexProcessesInSameDirectoryAndResumeRouting",
        "DispatchTests/ChatSideCustomConfigTests/testCodexSideRunsOnTheParentsOverriddenProviderModelAndCredential",
        "DispatchTests/ClaudeChatIntegrationTests/testLocalDiscoveryComposerThinkingToolsAndExit",
        "DispatchTests/HerdrChatIntegrationTests/testChatFollowsRealHerdrTerminalsAcrossTabsSplitsMovesAndReattach",
        "DispatchTests/HerdrTests/testHandoffClosesOnlyLaunchingTabAndRemovesEmptySpace",
        "DispatchTests/HerdrTests/testQueuedHerdrFocusPreservesLatestSpaceAndInnerPaneSelection",
        "DispatchTests/HerdrTests/testSnapshotIdentitySelectionNamespaceAndDetach",
        "DispatchTests/HostNativeIntegrationTests/testChangedAndMissingTmuxOriginsKeepTheLivePaneSeparate",
        "DispatchTests/HostNativeIntegrationTests/testSSHInsideHerdrSplitPreservesStableTerminalAndRestoresGeometry",
        "DispatchTests/MainMockupPresentationTests/testOverflowAttentionJumpSwitcherAndLastSpaceShortcut",
        "DispatchTests/NativeTabCloseTests/testPreparedNativeCloseRestoresOnDisconnect",
        "DispatchTests/PaneTests/testALocalHelperThatKeepsEndingIsShownAsFailed",
        "DispatchTests/PaneTests/testTheWorkspaceComesBackWhenTheLocalHelperEnds",
        "DispatchTests/PiChatIntegrationTests/testNativeDiscoveryStreamingQueueStopModelAndSessionLifecycle",
        "DispatchTests/SSHClaudeIntegrationTests/testRemoteIntegrationRevocationRejectsPendingApprovals",
        "DispatchTests/SSHClaudeIntegrationTests/testRemotePlainApprovalAllowDenyAndRevocation",
        "DispatchTests/SSHConfigurationIntegrationTests/testOptionsTypedAfterTheHostAreFollowed",
        "DispatchTests/SSHConfigurationIntegrationTests/testRelativeConfigurationReconnectsFromTheFolderSSHWasTypedIn",
        "DispatchTests/SSHConfigurationIntegrationTests/testResumedShellForwardsNoAgentTheConnectionDidNotRequest",
        "DispatchTests/SSHConsumerCleanupTests/testResetAllDetachesHerdrAndPreservesRemoteServer",
        "DispatchTests/SSHHerdrIntegrationTests/testQuitAndRelaunchRetainsHerdrUntilExplicitReconnect",
        "DispatchTests/SSHHerdrIntegrationTests/testRemoteHerdrHandoffLayoutsScrollAndDetachKeepRemoteShell",
        "DispatchTests/SSHHostIsolationIntegrationTests/testDistinctAuthenticatedHostsIsolateCollidingHerdrAndCodexIdentities",
        "DispatchTests/SSHLinuxIntegrationTests/testLinuxTmuxChatCompatibilityAndRemoteFiles",
        "DispatchTests/SSHLinuxPiIntegrationTests/testLinuxHerdrTransportAndSessionLifecycle",
        "DispatchTests/SSHLinuxPiIntegrationTests/testLinuxTmuxTransportAndSessionLifecycle",
        "DispatchTests/SSHPiIntegrationTests/testRemoteHerdrTransportAndSessionLifecycle",
        "DispatchTests/SSHPiIntegrationTests/testRemoteManagedPiExtensionInstallReloadAndRevocation",
        "DispatchTests/SSHPiIntegrationTests/testRemotePlainTransportAndSessionLifecycle",
        "DispatchTests/SSHPiIntegrationTests/testRemoteTmuxTransportAndSessionLifecycle",
        "DispatchTests/SSHReconnectIntegrationTests/testBrokerOnlyFailureRetiresOldMasterBeforeResumingLauncher",
        "DispatchTests/SSHReconnectIntegrationTests/testClosingMissingTabAfterFailedRelaunchRestoreKillsNothingAndRestoresTheRest",
        "DispatchTests/SSHReconnectIntegrationTests/testDisconnectDuringReplacementShellStartupCanRetry",
        "DispatchTests/SSHReconnectIntegrationTests/testInputImmediatelyAfterShellRecoveryReachesRemoteShell",
        "DispatchTests/SSHReconnectIntegrationTests/testOfflineTmuxPaneClosureAndMissingServerNeverRecreateCommands",
        "DispatchTests/SSHReconnectIntegrationTests/testPermissionRevocationDuringReplacementShellStartupCanRetry",
        "DispatchTests/SSHReconnectIntegrationTests/testReconnectAnywayAfterFailedRelaunchRestoreShowsTheServerAsItIs",
        "DispatchTests/SSHReconnectIntegrationTests/testReconnectAnywayAfterLiveDropDropsGoneTabsAndSpaces",
        "DispatchTests/SSHReconnectIntegrationTests/testTypedAttachAfterFailedRelaunchRestoreNewTabAddsNoSpace",
        "DispatchTests/SSHSpaceTests/testConnectingSpinnerPrecedesAuthenticationAndClearsOnFailure",
        "DispatchTests/SSHSpaceTests/testNewPlainSpaceFromImportedRemotePaneStaysRemote",
        "DispatchTests/SSHStatisticsStoreTests/testFailoverUsesOnlyAlreadyLiveSameAccountConnections",
        "DispatchTests/TabCloseSelectionTests/testSSHCloseSelection",
        "DispatchTests/TmuxChatIntegrationTests/testChatDiscoversInactiveWindowsRoutesPromptsAndSurvivesMovesAndReconnect",
        "DispatchTests/TmuxEdgeCaseTests/testWindowTabsOwnLayoutsAndCommandShortcuts",
        "DispatchTests/TmuxIntegrationTests/testControlModeCreatesNativePanesAndReconnectsToSurvivingShells",
        "DispatchTests/TmuxIntegrationTests/testHerdrAndTmuxCoexistWithoutSharingLayoutsOrInput",
        "DispatchTests/TmuxIntegrationTests/testNewTabInSplitWhilePaneIsInCopyMode",
        "DispatchTests/TmuxPresentationTests/testSplitCreationPreservesTheOriginalWindow",
        "DispatchTests/UIWalkthroughTests/testCompactSplitKeepsSelectedTabClosableWithChatControls",
        "DispatchTests/UIWalkthroughTests/testLargeFontKeepsTabCloseButtonInsideVisibleStrip",
        "DispatchTests/UIWalkthroughTests/testLongTabTitlesKeepCloseButtonInsideVisibleStrip",
    ]

    /// The test's recorded case (`<bundle>/Class/test`): its folder, whose helpers' app links (`link-<name>-0`) hold
    /// the app's rows and answer the replay (the replay crate's peer); nil: it runs live.
    func journal(_ name: String) throws -> URL? {
        let required = System.environment("DISPATCH_REPLAY_REQUIRED") == "1"
        if System.environment("DISPATCH_LIVE") == "1" {
            guard !required else { throw HelperFailure(code: "replay", message: "A required replay cannot run live: \(name)") }
            return nil
        }
        if Self.alwaysLive.contains(name) {
            if required { throw XCTSkip("\(name) always runs live; it has no replay") }
            return nil
        }
        let parts = name.split(separator: "/").map(String.init)
        guard parts.count == 3, let file = files[parts[1]] else {
            guard !required else { throw HelperFailure(code: "replay", message: "No test source declares \(name)") }
            return nil
        }
        let directory = root.appendingPathComponent(file).appendingPathComponent(parts[2])
        let names = (try? FileManager.default.contentsOfDirectory(atPath: directory.path)) ?? []
        if names.contains(where: { $0.hasPrefix("link-") && $0.hasSuffix("-0.rpl.zst") }) { return directory }
        // Replaying a run (the runner's --replay): a test without its recorded case cannot run live.
        if required {
            throw HelperFailure(code: "replay", message: "No journal for \(name) in \(directory.path)")
        }
        return nil
    }
}

/// The capture transaction is a test lifecycle: setup failure skips fixtures/body, and finalization follows subclass
/// teardown. The bundle's observer installs its platform preparation before XCTest starts any cases.
class RecordedCase: XCTestCase {
    /// A case's begin, awaited by its async setUp: nothing in it may block its thread on async work (a semaphore there
    /// held a cooperative thread while the case's replay helper started, and setUp hung).
    nonisolated(unsafe) static var prepare: ((XCTestCase) async throws -> (() async -> Void))?
    private var end: (() async -> Void)?

    override func record(_ issue: XCTIssue) {
        if let error = issue.associatedError {
            print("Test error type (\(name.prefix(256))): \(String(reflecting: type(of: error)).prefix(256))")
        }
        super.record(issue)
    }

    override final func setUp() async throws {
        try await super.setUp()
        guard let prepare = Self.prepare else { throw HelperFailure(code: "replay", message: "The test lifecycle is not installed.") }
        end = try await prepare(self)
        // Each case observes its own helper calls and transports, as a fresh upstream fixture does.
        AppHelper.asked.withLock { $0 = [] }
        AppHelper.carriers.withLock { $0 = [:] }
        #if canImport(AppKit)
        await MainActor.run { ChatLink.resetShared() }
        #endif
        #if os(iOS)
        await TestSupport.isolate()
        #endif
        try await setUpCase()
    }

    override final func tearDown() async throws {
        guard let finish = end else { try await super.tearDown(); return }
        var failure: (any Error)?
        do { try await tearDownCase() } catch { failure = error }
        end = nil
        await finish()
        try await super.tearDown()
        if let failure { throw failure }
    }

    func setUpCase() async throws {}
    func tearDownCase() async throws {}
}
