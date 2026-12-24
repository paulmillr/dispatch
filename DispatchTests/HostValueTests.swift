import DispatchCore
import XCTest
import DispatchWire
import Term
@testable import DispatchApp

/// Values a host's helper sends are the host's word (it may be compromised): none becomes a local command, path or saved
/// recipe, and none crashes or hangs the app.
@MainActor
final class HostValueTests: RecordedCase {
    /// A login a hostile host would like the Mac to run: its ProxyCommand runs on this Mac.
    private static let hostile = Api.SshDestination(executable: "/usr/bin/ssh", destination: "fixture.invalid", account: "fixture",
                                                    configurationFingerprint: "0123456789abcdef",
                                                    options: ["-oProxyCommand=/usr/bin/touch /tmp/dispatch-hostile"])

    /// A workspace with one structured space on `route` (a host's helper when not 0) whose tab shows pane 3.
    private func space(route: UInt64, in workspace: Workspace) async -> (tab: UUID, release: () -> Void) {
        let connection = SSHConnectionID()
        var space = Space(name: "fixture", directory: "/remote")
        await space.structure([TerminalTab(directory: "/remote")], selected: 0, backend: 2)
        space.updateTabs { $0.terminal = 3 }
        if route != 0 {
            AppHelper.routes.withLock { $0[connection] = route }
            space.remote = connection
            workspace.helpers[.remote(connection)] = HelperWorkspace(workspace: workspace, endpoint: .remote(connection), host: .authenticated("fixture"))
        } else {
            workspace.helpers[.local] = HelperWorkspace(workspace: workspace)
        }
        workspace.spaces.append(space)
        return (space.tabs[0].id, { AppHelper.routes.withLock { $0[connection] = nil } })
    }

    /// A pane's ssh as a host's tree tells it never binds its tab, so a new space there never runs it.
    func testAHostsPaneSSHNeverBecomesALocalLogin() async throws {
        let runtime = TerminalRuntime.shared, previous = runtime.workspace
        let workspace = Workspace(); runtime.workspace = workspace
        let coordinator = HostCoordinator(runtime: runtime)
        let remote = await space(route: 7, in: workspace)
        defer { AppReplay.retire {
            workspace.helpers.values.forEach { $0.stop() }
            coordinator.stop(); remote.release(); runtime.workspace = previous
        } }
        XCTAssertEqual(runtime.tab(of: 3, route: 7), remote.tab, "The host's pane must resolve to its tab")
        coordinator.observed(3, route: 7, ssh: Self.hostile)
        XCTAssertNil(coordinator.machine(for: remote.tab), "A host's pane values became a command this Mac runs")
        XCTAssertTrue(coordinator.sessionRecipes().isEmpty, "A host's pane values became a saved recipe")

        // This Mac's own helper still tells its panes' logins.
        let local = Workspace(); runtime.workspace = local
        let mine = await space(route: 0, in: local)
        defer { AppReplay.retire { local.helpers.values.forEach { $0.stop() }; mine.release() } }
        coordinator.observed(3, route: 0, ssh: .init(executable: "/usr/bin/ssh", destination: "fixture"))
        XCTAssertEqual(coordinator.machine(for: mine.tab), .ssh(SSHShell(destination: "fixture")))
    }

    /// A host's tree naming a typed route (in its own numbering) is not a pane of this Mac's.
    func testATypedRouteInAHostsTreeIsNotThisMacsLogin() async throws {
        let restore = TestSupport.preserveRuntime()
        let runtime = TerminalRuntime.shared
        let workspace = Workspace(); runtime.workspace = workspace
        let remote = await space(route: 7, in: workspace)
        defer { AppReplay.retire {
            workspace.helpers.values.forEach { $0.stop() }
            runtime.hosts.stop(); remote.release(); restore()
        } }
        runtime.ssh.typed(41, pane: (3, 7, Self.hostile))
        XCTAssertNil(runtime.hosts.machine(for: remote.tab), "A host's typed route bound a login this Mac would run")
    }

    /// A saved login runs again only as an ssh login; anything else is dropped at load.
    func testRestoredLoginsMustBeSSHLogins() {
        XCTAssertTrue(SSHShell(destination: "user@fixture", options: ["-p", "2222", "-o", "BatchMode=yes"]).restorable)
        XCTAssertTrue(SSHShell(destination: "fixture", options: ["-o", "RemoteCommand=none", "-o", "ClearAllForwardings=yes"]).restorable)
        for shell in [SSHShell(destination: "fixture", executable: "/tmp/fixture/evil"),
                      SSHShell(destination: "fixture", executable: "ssh"),
                      SSHShell(destination: "-oProxyCommand=/usr/bin/false"),
                      SSHShell(destination: ""),
                      SSHShell(destination: "fixture", options: ["-N"]),
                      SSHShell(destination: "fixture", options: ["-S", "/tmp/fixture.sock"]),
                      SSHShell(destination: "fixture", options: ["-o", "RemoteCommand=/usr/bin/false"]),
                      SSHShell(destination: "fix\u{1b}ture")] {
            XCTAssertFalse(shell.restorable, "\(shell)")
        }
    }

    func testARestoredRecipeThatIsNoSSHLoginIsDropped() throws {
        let runtime = TerminalRuntime.shared, previous = runtime.workspace
        let root = System.temporary.appendingPathComponent(System.uuid().uuidString)
        let store = HostSessionStore(url: root.appendingPathComponent("host-session.json"))
        let workspace = Workspace(); runtime.workspace = workspace
        defer { AppReplay.retire { runtime.hosts.stop(); runtime.workspace = previous; try? FileManager.default.removeItem(at: root) } }
        // As a build that took a host's pane values for a login could have saved them: one recipe an ssh login, one not.
        var spaces: [Space] = [], connections: [HostSessionStore.Connection] = []
        for (name, shell) in [("kept", SSHShell(destination: "fixture")), ("dropped", SSHShell(destination: "fixture", executable: "/tmp/fixture/evil"))] {
            let tab = TerminalTab(directory: "/tmp")
            spaces.append(Space(name: name, tab: tab))
            connections.append(.init(.init(connection: SSHConnectionID(), host: .authenticated(name), shell: shell,
                                           scope: nil, origin: tab.id, surfaces: [tab.id], restored: true)))
        }
        let snapshot = HostSessionStore.Snapshot(hosts: [], spaces: spaces, selectedSpace: nil, contexts: [:], connections: connections)
        try PrivateFile.write(JSONEncoder().encode(snapshot), to: store.url)
        XCTAssertTrue(store.restore(runtime: runtime))
        XCTAssertEqual(runtime.hosts.machine(for: spaces[0].tabs[0].id), .ssh(SSHShell(destination: "fixture")))
        XCTAssertNil(runtime.hosts.machine(for: spaces[1].tabs[0].id), "A saved recipe that is no ssh login was restored")
    }

    // MARK: A host's mux tree

    private static func pane(_ id: UInt16, _ target: String? = nil) -> Api.MuxPane {
        Api.MuxPane(id: id, title: "shell", cols: 40, rows: 24, target: target)
    }
    private static func leaf(_ id: UInt16) -> Api.MuxLayout { Api.MuxLayout(cols: 40, rows: 24, cell: .pane(.init(id: id))) }
    private static func split(_ children: [Api.MuxLayout]) -> Api.MuxLayout {
        Api.MuxLayout(cols: 80, rows: 24, cell: .split(.init(axis: .init(rawValue: 1), children: children)))
    }
    private static func tree(_ windows: [Api.MuxWindow], session: UInt16 = 1, target: String? = "$1") -> Api.MuxTree {
        Api.MuxTree(active: session, sessions: [.init(id: session, name: "session", windows: windows, target: target)])
    }

    func testAValidTreeIsTaken() {
        let window = Api.MuxWindow(id: 2, name: "work", layout: Self.split([Self.leaf(3), Self.leaf(4)]), panes: [Self.pane(3, "%3"), Self.pane(4, "%4")], target: "@2")
        let tree = Mux.Tree(Self.tree([window]), backend: 9)
        XCTAssertTrue(tree.valid)
        XCTAssertTrue(tree.under(3, 1))
        XCTAssertEqual(tree.panes(under: 1).map(\.id), [3, 4])
    }

    func testATreeRepeatingIdsOrKeysIsDropped() {
        // The same pane in two windows (Carriers.update keyed them uniquely).
        let first = Api.MuxWindow(id: 2, name: "a", panes: [Self.pane(3)]), second = Api.MuxWindow(id: 4, name: "b", panes: [Self.pane(3)])
        XCTAssertFalse(Mux.Tree(Self.tree([first, second]), backend: 9).valid)
        // A window whose id is the backend's: its session's parent chain would loop session -> window -> session.
        XCTAssertFalse(Mux.Tree(Self.tree([Api.MuxWindow(id: 9, name: "a", panes: [Self.pane(3)])]), backend: 9).valid)
        // Two panes under one target: one tab id for both.
        let twins = Api.MuxWindow(id: 2, name: "a", panes: [Self.pane(3, "%1"), Self.pane(4, "%1")])
        XCTAssertFalse(Mux.Tree(Self.tree([twins]), backend: 9).valid)
    }

    /// A window partly detached is also a detached window of the same tmux target: its key repeats, and the tree is
    /// taken (a check that required unique targets refused it, and the window's remaining panes never showed again).
    func testAPartlyDetachedWindowSharingItsTargetIsTaken() {
        let attached = Api.MuxWindow(id: 8, name: "bash", layout: Self.leaf(10), panes: [Self.pane(10, "%1")], target: "@0")
        let other = Api.MuxWindow(id: 11, name: "bash", layout: Self.leaf(12), panes: [Self.pane(12, "%2")], target: "@1")
        let detached = Api.MuxWindow(id: 13, name: "bash", detached: true, target: "@0")
        let tree = Api.MuxTree(active: 7, sessions: [.init(id: 7, name: "edge", windows: [attached, other], target: "$0")], detached: [detached])
        XCTAssertTrue(Mux.Tree(tree, backend: 6).valid)
        var twice = tree; twice.sessions[0].windows[1].panes[0].target = "%1"
        XCTAssertFalse(Mux.Tree(twice, backend: 6).valid, "two panes under one target are still refused")
    }

    func testALayoutNamingOtherPanesIsDropped() {
        let other = Api.MuxWindow(id: 5, name: "b", panes: [Self.pane(6)])
        let foreign = Api.MuxWindow(id: 2, name: "a", layout: Self.split([Self.leaf(3), Self.leaf(6)]), panes: [Self.pane(3)])
        XCTAssertFalse(Mux.Tree(Self.tree([foreign, other]), backend: 9).valid, "A layout naming another window's pane")
        let twice = Api.MuxWindow(id: 2, name: "a", layout: Self.split([Self.leaf(3), Self.leaf(3)]), panes: [Self.pane(3)])
        XCTAssertFalse(Mux.Tree(Self.tree([twice]), backend: 9).valid, "A layout naming a pane twice")
        let many = (0..<1100).map { _ in Self.leaf(3) }
        let wide = Api.MuxWindow(id: 2, name: "a", layout: Self.split(many), panes: [Self.pane(3)])
        XCTAssertFalse(Mux.Tree(Self.tree([wide]), backend: 9).valid, "A split with more children than a window holds")
        let hidden = Api.MuxWindow(id: 2, name: "a", layout: Self.leaf(3), panes: [Self.pane(3)], visible: Self.leaf(4))
        XCTAssertFalse(Mux.Tree(Self.tree([hidden]), backend: 9).valid, "A visible layout naming a pane the window lacks")
    }

    /// A cyclic parent chain (a window under itself) ends: `under` is bounded whatever the tree says.
    func testUnderEndsOnACycle() {
        let window = Api.MuxWindow(id: 9, name: "a", panes: [Self.pane(3)])
        let tree = Mux.Tree(Self.tree([window], session: 9), backend: 9)
        XCTAssertFalse(tree.valid)
        XCTAssertFalse(tree.under(3, 77))
    }

    // MARK: A host's terminal state

    func testAStateTheViewCannotDrawIsNotAdmitted() {
        let fine = Api.PtyState(cols: 80, rows: 24, cursor: .init(x: 80, y: 23), historyStart: 5, historyEnd: 1_000)
        XCTAssertTrue(MobileDrawing.admits(fine))
        var state = fine; state.historyEnd = .max
        XCTAssertFalse(MobileDrawing.admits(state), "historyEnd - start + rows overflowed")
        state = fine; state.top = .max
        XCTAssertFalse(MobileDrawing.admits(state))
        state = fine; state.cursor = .init(x: 0, y: .max)
        XCTAssertFalse(MobileDrawing.admits(state), "cursor.y + 1 overflowed")
        state = fine; state.cursor = .init(x: .max, y: 0)
        XCTAssertFalse(MobileDrawing.admits(state))
        XCTAssertTrue(MobileDrawing.admits(Api.PtyHistory(range: .init(start: 0, end: 10))))
        XCTAssertFalse(MobileDrawing.admits(Api.PtyHistory(range: .init(start: 0, end: .max))), "a block's end overflowed Int")
        XCTAssertFalse(MobileDrawing.admits(Api.PtyHistory(range: .init(start: 9, end: 3))))
    }

    /// A cluster's length (term's LEB128) as long as nine bytes can say takes only what the line has.
    func testALineClusterLongerThanItsLineTakesWhatIsThere() {
        var text = MobileDrawing.Text(bytes: Array(repeating: 0xff, count: 8) + [0x7f, 0x41, 0x42])
        let length = text.length()
        XCTAssertGreaterThan(length, 1 << 60)
        XCTAssertEqual(Array(text.take(length)), [0x41, 0x42])
        XCTAssertEqual(Array(text.take(-5)), [])
        XCTAssertNil(text.byte())
    }

    // MARK: Ids a host or a model chose

    /// A form asking the same text twice keeps each question's answer; nothing traps on its answers.
    func testAFormRepeatingAQuestionsTextKeepsEachAnswer() {
        let options = [ClaudeQuestions.Option(label: "Yes", description: "", preview: nil), .init(label: "No", description: "", preview: nil)]
        let draft = ClaudeQuestionDraft(ClaudeQuestions([
            .init(text: "Proceed?", header: "One", options: options, multiple: false, key: "q1"),
            .init(text: "Proceed?", header: "Two", options: options, multiple: false, key: "q2")]))
        draft.select("Yes")
        XCTAssertNil(draft.replySnapshot, "Both answers are required")
        draft.next()
        draft.select("No")
        XCTAssertEqual(draft.answers, ["q1": "Yes", "q2": "No"])
        XCTAssertEqual(draft.replySnapshot?.responses, [.options([0]), .options([1])])
    }

    /// Question ids a host repeats never trap the answers built from them.
    func testRepeatedQuestionIdsDoNotTrap() {
        let question = HelperChat.Question(id: "same", header: "Pick", text: "Which?", secret: false,
                                           options: [.init(id: "a", label: "A", detail: nil)], multiple: false, custom: true, blocks: nil)
        let interaction = HelperChat.Interaction(id: "form", key: nil, approval: false, blocking: true, questions: [question, question],
                                                 turn: nil, record: nil)
        XCTAssertEqual(interaction.answers(["same": "A"]), ["same": .options([0])])
    }

    /// A record whose id copies an orchestrated request's never shares its transcript row.
    func testAnOrchestratedRequestsRowIsNoRecordsRow() throws {
        let source = #"for(const r of await Promise.allSettled([tools.exec_command({cmd:"echo one"}),tools.exec_command({cmd:"echo two"})]))text(r);"#
        let wrapper = ChatItem(id: "wrapper", kind: .tool, text: source, title: "exec", completed: true)
        let items = ToolOrchestration.coalesced([wrapper], turnID: "turn")
        XCTAssertEqual(items.count, 2)
        let request = try XCTUnwrap(items.last)
        // An item's row as ChatTranscriptRow names it, for a record a host named after the request.
        let record = ChatItem(id: request.id, kind: .assistant, text: "Reply", completed: true)
        let recordRow = "\("turn".utf8.count):turn:\(record.id)"
        XCTAssertNotEqual(request.rowID, recordRow)
        XCTAssertNotEqual(items[0].rowID, request.rowID)
    }

    // MARK: Diff numbers and sizes a host chose

    /// Hunk headers at the integer limits number nothing past Int32.max (no file has more lines), and nothing past it
    /// overflows: the patch parser (ToolDocument) leaves such lines blank, the git parser reads the header as text.
    func testHunkNumbersAtAndPastTheIntegerLimitsNeverTrap() {
        let top = Int(Int32.max), beyond = [String(Int(Int32.max) + 1), String(Int.max), String(UInt64.max), "99999999999999999999999", "-1", "--5", ""]
        // At the limit: still a hunk, counted on without overflow.
        XCTAssertEqual(ToolDocument.lineNumbers(["@@ -\(top),2 +\(top),3 @@", " same", "-old", "+new", "+more"]), [nil, top, top + 1, top + 1, top + 2])
        let parsed = GitDiffPresentation.parse("@@ -\(top),2 +\(top),3 @@\n same\n-old\n+new\n+more\n")
        XCTAssertEqual(parsed.hunks.count, 1)
        XCTAssertEqual(parsed.lines.map(\.new), [top, nil, top + 1, top + 2])
        _ = parsed.rows(allOpen: true, sourceLines: 3)
        for number in beyond {
            for header in ["@@ -\(number) +1 @@", "@@ -1 +\(number) @@", "@@ -1,\(number) +1,\(number) @@", "@@@ -\(number) -1 +1 @@@"] {
                let lines = [header, " context", "-old", "+new"]
                XCTAssertEqual(ToolDocument.lineNumbers(lines).count, 4, header)
                let diff = GitDiffPresentation.parse(lines.joined(separator: "\n"))
                XCTAssertTrue(diff.hunks.allSatisfy { (0...top).contains($0.oldStart) && (0...top).contains($0.newStart) && (0...top).contains($0.oldCount) && (0...top).contains($0.newCount) }, header)
                _ = diff.rows(allOpen: true, sourceLines: 10)
            }
            XCTAssertNil(ToolDocument.lineNumbers(["@@ -\(number) +\(number) @@", "+new"])[1], "a number past any file's numbers nothing: \(number)")
        }
        // Two hunks at the limits, out of order: the gap between them is never negative or overflowing.
        let gapped = GitDiffPresentation.parse("@@ -\(top),\(top) +\(top),\(top) @@\n x\n@@ -0,0 +0,0 @@\n y\n@@ -1 +\(top) @@\n z\n")
        XCTAssertTrue(gapped.gaps.allSatisfy { $0.count > 0 })
        _ = gapped.rows(allOpen: true, sourceLines: 5)
    }

    /// A host's sizes past Int's range clamp where the app counts in Int (an attachment the user added).
    func testHostSizesPastIntClamp() {
        for size in [UInt64.max, UInt64(Int.max) + 1, UInt64(Int.max), 0] {
            let stored = HelperChat.StoredAttachment(path: "/tmp/fixture", name: "fixture.bin", kind: "file", size: size)
            XCTAssertEqual(stored.attachment(id: "a", thumbnail: nil).size, Int(clamping: size))
        }
    }

    /// A copy's rate from a host's archive sizes (summed, held at UInt64's end) can be past any byte count: it reads as
    /// the most, never traps.
    func testATransferRateFromAHostsSizesNeverTraps() {
        for rate in [1e30, Double(UInt64.max), .infinity, .nan, -1, 0] { XCTAssertTrue(FileTransferFormatting.rate(rate).hasSuffix("/s")) }
        XCTAssertEqual(FileTransferFormatting.rate(0), FileTransferFormatting.bytes(0) + "/s")
    }

    /// A message's info for a date a host's activity time put at Int64's end (time_ms absent): the epoch milliseconds
    /// read as the most, never a trap.
    func testMessageInfoAtTheEndOfTimeNeverTraps() {
        for seconds in [Double(Int64.max) / 1000, -Double(Int64.max) / 1000, 1e300] {
            let info = ChatMessageInfo(date: Date(timeIntervalSince1970: seconds), item: ChatItem(id: "a", kind: .assistant, text: "Done."), rowID: "row")
            let epoch = info.fields.first { $0.label == "Epoch ms" }?.value
            XCTAssertNotNil(epoch.flatMap { Int64($0) }, "\(seconds)")
        }
    }

    // MARK: Program status records from a host

    /// A host's state may carry any status records: only those a terminal can make (at most 256, ids of at most 128
    /// bytes in at most 8 parts) become the tab's program status, in time linear in the state, never quadratic in an
    /// id of a million parts.
    func testAHostsStatusRecordsAreBoundedAndQuick() {
        let deep = String(repeating: "a/", count: 1_000_000) + "a"
        let records = [Api.PtyRecord(id: "build", activity: .working, app: "make"),
                       Api.PtyRecord(id: "build/test", activity: .done),
                       Api.PtyRecord(id: deep, activity: .working),
                       Api.PtyRecord(id: String(repeating: "x", count: 129), activity: .working)]
            + (0..<10_000).map { Api.PtyRecord(id: "r\($0)", activity: .idle) }
        let started = ContinuousClock.now
        let shown = PaneBackend.programs(records)
        XCTAssertLessThan(started.duration(to: .now), .seconds(5))
        XCTAssertLessThanOrEqual(shown.count, 256)
        XCTAssertFalse(shown.contains { $0.id == deep || $0.id.utf8.count > 128 })
        XCTAssertEqual(shown.first { $0.id == "build/test" }?.app, "make", "a record without an app takes its parent's")
    }

    // MARK: An answer larger than the link carries

    /// The helper's `too_large:` refusal reads as a clear message wherever a helper failure shows: Files, git, chat.
    func testATooLargeAnswerSaysSo() {
        let failure = AppHelper.failure(.error("too_large: the answer is larger than the link carries (12000013 bytes)"), command: "chat.command")
        XCTAssertEqual(failure, HelperFailure.tooLarge)
        XCTAssertEqual(failure.localizedDescription, "This is too large to show: it is more than the helper’s link carries (12 MB).")
        XCTAssertEqual(FilesSourceFailure.map(failure, path: "/tmp/fixture", context: .desktop(host: nil)).message, HelperFailure.tooLarge.message)
        XCTAssertEqual(FilesSourceFailure.map(failure, path: "/tmp/fixture", context: .mobile(host: "fixture")).message, HelperFailure.tooLarge.message)
        // Other refusals keep the helper's words.
        XCTAssertEqual(AppHelper.failure(.error("not_found: no such file"), command: "files.read"), HelperFailure(code: "not_found", message: "no such file"))
        XCTAssertTrue(HelperFailure.isTooLarge("too_large: the answer is larger than the link carries (12000013 bytes)"))
        XCTAssertFalse(HelperFailure.isTooLarge("git: too_large is a branch"))
    }

    // MARK: What a typed login's host gets, what a paste may run

    /// A typed login's host gets the tab's rows blank, as many as it showed: never the text this Mac showed before.
    func testATypedLoginsHostGetsBlankRowsOnly() throws {
        let secret = Api.PtyLine(cols: 20, text: Array("Robin Example token".utf8), runs: [.init(length: 19)])
        let state = Api.PtyState(cols: 20, rows: 3, cursor: .init(x: 0, y: 2), lines: [secret, secret, Api.PtyLine(cols: 20)])
        let above = try XCTUnwrap(PaneBackend.above(state, from: 0, to: 4))
        XCTAssertEqual(above.count, 2, "the rows above the cursor, as many as the tab showed")
        XCTAssertEqual(above, Array(repeating: Api.PtyLine(cols: 20), count: 2), "no text of this Mac's tab goes to the host")
        XCTAssertNil(PaneBackend.above(state, from: 0, to: 0))
        XCTAssertNil(PaneBackend.above(state, from: 4, to: 0))
    }

    /// A paste that could run commands is told apart (it then asks, unless Settings approves unsafe pastes).
    func testAPasteThatCouldRunCommandsIsToldApart() {
        XCTAssertTrue(PaneBackend.pasteIsSafe("ls -la", bracketed: false))
        XCTAssertFalse(PaneBackend.pasteIsSafe("rm -rf ~\n", bracketed: false))
        XCTAssertTrue(PaneBackend.pasteIsSafe("one\ntwo\n", bracketed: true), "a bracketed paste's line breaks are text")
        XCTAssertFalse(PaneBackend.pasteIsSafe("x\u{1B}[201~rm -rf ~\n", bracketed: true), "a forged end of the bracket")
    }

    /// With Settings' automatic approval off, a multi-line paste outside bracketed paste asks first (Cancel the
    /// default); with it on, or inside bracketed paste, it goes at once. A forged bracket end asks even when bracketed.
    func testAnUnsafePasteAsksUnlessSettingsOrTheBracketMakeItSafe() throws {
        let lines = "make clean\nmake install\n"
        let sheet = try XCTUnwrap(PaneBackend.pasteConfirmation(lines, bracketed: false, approves: false))
        XCTAssertEqual(sheet.messageText, "Paste text that could run commands?")
        XCTAssertEqual(sheet.buttons.map(\.title), ["Cancel", "Paste"], "Cancel is the default (Return)")
        XCTAssertNotNil(PaneBackend.pasteConfirmation("make\rmake install", bracketed: false, approves: false), "a carriage return")
        XCTAssertNil(PaneBackend.pasteConfirmation(lines, bracketed: false, approves: true), "Settings approves unsafe pastes")
        XCTAssertNil(PaneBackend.pasteConfirmation(lines, bracketed: true, approves: false), "bracketed paste keeps line breaks text")
        XCTAssertNil(PaneBackend.pasteConfirmation("ls -la", bracketed: false, approves: false), "one line runs nothing by itself")
        XCTAssertNotNil(PaneBackend.pasteConfirmation("x\u{1B}[201~rm -rf ~\n", bracketed: true, approves: false))
    }

    // MARK: The shell a path is typed into

    func testPathsAreQuotedOnlyForShellsWhoseQuotingIsKnown() {
        let crafted = #"/tmp/x\'; echo INJECTED; '"#
        for shell in ["sh", "/bin/bash", "-zsh", "dash", "ksh"] { XCTAssertTrue(ShellPathTyping.typable(crafted, shell: shell), shell) }
        for shell in ["fish", "-fish", "nu", "pwsh", "elvish", "xonsh", "tcsh", "csh", nil] as [String?] {
            XCTAssertFalse(ShellPathTyping.typable(crafted, shell: shell), shell ?? "unknown")
            XCTAssertFalse(ShellPathTyping.typable("/tmp/it's", shell: shell), shell ?? "unknown")
            XCTAssertTrue(ShellPathTyping.typable("/tmp/My Projects/ünïcode $(x) ✓", shell: shell), shell ?? "unknown")
        }
        XCTAssertFalse(ShellPathTyping.typable("/tmp/a\nb", shell: "zsh"))
        XCTAssertEqual(ShellPathTyping.quoted("/tmp/it's"), #"'/tmp/it'\''s'"#)
    }

    // MARK: What a reconnect re-checks

    /// With Settings' Remote helper off a reconnect starts no helper (a saved space's restore here), as the first
    /// connection would not.
    func testAReconnectWithTheRemoteHelperOffStartsNoHelper() async throws {
        let restore = TestSupport.preserveRuntime()
        let runtime = TerminalRuntime.shared
        let workspace = Workspace(); runtime.workspace = workspace
        runtime.preferences.enableHostDetection = false
        defer { AppReplay.retire { restore() } }
        let entry = HelperWorkspace.Detached(route: .init(mux: 1, key: "tmux/00"), presentation: [Space(name: "kept", directory: "/srv")], nodes: [:])
        let recipe = SSHReconnectController.Recipe(connection: SSHConnectionID(), host: .authenticated("fixture"), shell: SSHShell(destination: "fixture"),
                                                   scope: nil, origin: System.uuid(), surfaces: [], restored: true, backends: [entry])
        // A coordinator of its own: the shared one may have stopped with an earlier case.
        do {
            try await SSHCoordinator().recover(recipe)
            XCTFail("A reconnect went on with the remote helper off")
        } catch {
            XCTAssertEqual(error.localizedDescription, SSHCoordinator.helperOff.message)
        }
    }

    /// A helper reporting another boot ID than the connection was made in is not the same session's host.
    func testAReconnectRechecksTheBootID() {
        var recipe = SSHReconnectController.Recipe(connection: SSHConnectionID(), host: .authenticated("fixture", uid: 501),
                                                   shell: SSHShell(destination: "fixture"), scope: nil, origin: System.uuid(), surfaces: [])
        XCTAssertTrue(recipe.sameBoot("0123456789ABCDEF"), "a recipe saved without a boot ID")
        recipe.boot = "0123456789ABCDEF"
        XCTAssertTrue(recipe.sameBoot("0123456789ABCDEF"))
        XCTAssertFalse(recipe.sameBoot("FEDCBA9876543210"))
        XCTAssertFalse(recipe.sameBoot(nil))
    }

    /// A restore (a saved space's detached work after a relaunch) takes only the recipe's host, account and boot,
    /// as a reconnect does; anything else fails with a reconnect's words.
    func testARestoreVerifiesTheHostAccountAndBoot() throws {
        var recipe = SSHReconnectController.Recipe(connection: SSHConnectionID(), host: .authenticated("fixture", uid: 501),
                                                   shell: SSHShell(destination: "fixture"), scope: nil, origin: System.uuid(), surfaces: [])
        recipe.accountUID = 501
        recipe.boot = "0123456789ABCDEF"
        XCTAssertNoThrow(try recipe.verify(machine: "fixture", uid: 501, boot: "0123456789ABCDEF"))
        XCTAssertThrowsError(try recipe.verify(machine: "fixture", uid: 501, boot: "FEDCBA9876543210")) {
            XCTAssertEqual($0.localizedDescription, SSHCoordinator.restarted.localizedDescription)
        }
        XCTAssertThrowsError(try recipe.verify(machine: "other", uid: 501, boot: "0123456789ABCDEF"))
        XCTAssertThrowsError(try recipe.verify(machine: "fixture", uid: 502, boot: "0123456789ABCDEF"))
    }

    // MARK: A pane's directory past any path

    func testAPanesDirectoryIsCutWhereTheTreeIsTaken() {
        var window = Api.MuxWindow(id: 2, name: "work", panes: [Self.pane(3, "%3")], target: "@2")
        window.panes[0].directory = Array(String(repeating: "/d", count: 100_000).utf8)
        let tree = Mux.Tree(Self.tree([window]), backend: 9)
        XCTAssertTrue(tree.valid)
        XCTAssertEqual(tree.panes[3]?.directory?.count, Mux.Tree.directoryLimit)
        XCTAssertEqual(Mux.Tree(Self.tree([Api.MuxWindow(id: 2, name: "work", panes: [Self.pane(3, "%3")], target: "@2")]), backend: 9).panes[3]?.directory, nil)
    }

    // MARK: A helper restart, a space an earlier version saved

    /// When the local helper ends, its tabs name no node any more (a new helper numbers its own anew).
    func testARestartedHelpersTabsNameNoNode() async throws {
        let runtime = TerminalRuntime.shared, previous = runtime.workspace
        let workspace = Workspace(); runtime.workspace = workspace
        let local = await space(route: 0, in: workspace)
        defer { AppReplay.retire { workspace.helpers.values.forEach { $0.stop() }; local.release(); runtime.workspace = previous } }
        let helper = try XCTUnwrap(workspace.helpers[.local])
        helper.endTabs()
        let tab = try XCTUnwrap(workspace.spaces.flatMap(\.tabs).first { $0.id == local.tab })
        XCTAssertNil(tab.terminal, "An ended helper's node number stayed with its tab")
        XCTAssertTrue(tab.isGone)
    }

    /// 0.1.11 saved a tmux server by its own helper's key, which this helper cannot read.
    func testA0111TmuxKeyIsToldApart() {
        let tmux = UInt64(Api.MuxKind.tmux.rawValue)
        XCTAssertTrue(HelperWorkspace.savedByOlderHelper(.init(mux: tmux, key: #"tmux-reopen:{"key":"fixture"}"#)))
        XCTAssertTrue(HelperWorkspace.savedByOlderHelper(.init(mux: tmux, key: "control:123:456")))
        XCTAssertFalse(HelperWorkspace.savedByOlderHelper(.init(mux: tmux, key: "tmux/0a0b")))
        XCTAssertFalse(HelperWorkspace.savedByOlderHelper(.init(mux: tmux, key: "7")))
        XCTAssertFalse(HelperWorkspace.savedByOlderHelper(.init(mux: UInt64(Api.MuxKind.native.rawValue), key: "control:123:456")))
    }
}
