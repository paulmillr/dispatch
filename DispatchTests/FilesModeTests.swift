import DispatchCore
import AppKit
import XCTest
@testable import DispatchApp

/// A tab's mode (terminal, chat, files) as the strip button, the menus and chat's own switches change it.
/// Window-less: coordinators only, no views.
@MainActor
final class FilesModeTests: RecordedCase {
    @MainActor private struct Fixture {
        let chat: ChatCoordinator
        let files: FilesCoordinator
        let id: UUID
        var session: ChatSession { chat.session(for: id) }
    }

    /// A stand-alone chat paired with its own files; `agent` makes chat enterable on the tab.
    private func fixture(agent: Bool) -> Fixture {
        let chat = ChatCoordinator(enabled: true, draftRepository: ChatDraftRepository(store: ChatDraftMemoryStore()), defaults: nil)
        let files = FilesCoordinator { [weak chat] in chat }
        chat.pairedFiles = files
        let id = System.uuid()
        if agent {
            let session = chat.session(for: id)
            session.helper = HelperChat(terminal: 0); session.sessionID = "files-mode"; session.active = true
        }
        addTeardownBlock { @MainActor in try await AppReplay.retire { chat.close(id) } }
        return Fixture(chat: chat, files: files, id: id)
    }

    private func state(_ dialog: String? = nil) -> HelperChat.State {
        .init(busy: false, activity: "idle", model: nil, model_label: nil, effort: nil, usage: nil, goal: nil, draft: nil,
              attention: nil, dialog: dialog, title: nil, compacting: false, service_tier: nil)
    }

    private func assertExclusive(_ fixture: Fixture, file: StaticString = #filePath, line: UInt = #line) {
        XCTAssertFalse(fixture.files.isShowing(fixture.id) && fixture.chat.sessions[fixture.id]?.showChat == true,
                       "Files and chat never show together", file: file, line: line)
    }

    func testClickGoesTerminalChatTerminalOnATabWithAnAgent() {
        let fixture = fixture(agent: true), files = fixture.files, id = fixture.id
        XCTAssertEqual(files.mode(for: id), .terminal)
        XCTAssertEqual(files.nextMode(id), .chat)
        files.cycle(id)
        XCTAssertEqual(files.mode(for: id), .chat)
        XCTAssertTrue(fixture.session.showChat); XCTAssertTrue(fixture.session.manualViewChoice)
        // From chat a click returns to the terminal; files is the menu's, a hold's or ⇧⌘F's step.
        XCTAssertEqual(files.nextMode(id), .terminal)
        files.cycle(id)
        XCTAssertEqual(files.mode(for: id), .terminal)
        XCTAssertFalse(fixture.session.showChat)
        files.switchMode(id, to: .chat)
        files.toggleFiles(id)
        XCTAssertEqual(files.mode(for: id), .files)
        XCTAssertFalse(fixture.session.showChat, "Files hides chat")
        assertExclusive(fixture)
        XCTAssertEqual(files.nextMode(id), .terminal)
        files.cycle(id)
        XCTAssertEqual(files.mode(for: id), .terminal)
        XCTAssertFalse(files.isShowing(id)); XCTAssertFalse(fixture.session.showChat)
    }

    func testCycleTogglesTerminalAndFilesWithoutAnAgent() {
        let fixture = fixture(agent: false), files = fixture.files, id = fixture.id
        XCTAssertFalse(files.chatAvailable(id))
        XCTAssertEqual(files.nextMode(id), .files)
        let request = files.session(for: id).focusRequest
        files.cycle(id)
        XCTAssertEqual(files.mode(for: id), .files)
        XCTAssertNotEqual(files.session(for: id).focusRequest, request, "Entering files asks its view for the keyboard")
        files.cycle(id)
        XCTAssertEqual(files.mode(for: id), .terminal)
        files.cycle(id)
        XCTAssertEqual(files.mode(for: id), .files, "Without an agent the button never stops at chat")
    }

    func testToggleFilesFromEveryMode() {
        let fixture = fixture(agent: true), files = fixture.files, id = fixture.id
        files.toggleFiles(id)
        XCTAssertEqual(files.mode(for: id), .files, "Terminal → files")
        files.toggleFiles(id)
        XCTAssertEqual(files.mode(for: id), .terminal, "Files → terminal")
        files.switchMode(id, to: .chat)
        files.toggleFiles(id)
        XCTAssertEqual(files.mode(for: id), .files, "Chat → files")
        XCTAssertFalse(fixture.session.showChat)
        assertExclusive(fixture)
    }

    func testToggleFilesAlwaysOpensTheFilesTab() {
        let fixture = fixture(agent: true), files = fixture.files, id = fixture.id
        files.session(for: id).git = .loading
        files.showFiles(id, tab: .commits)
        files.toggleFiles(id)
        XCTAssertEqual(files.mode(for: id), .files, "Commits → files")
        XCTAssertEqual(files.session(for: id).tab, .files, "Commits → the Files tab, not the terminal")
        files.showFiles(id, tab: .commits)
        files.switchMode(id, to: .terminal)
        files.toggleFiles(id)
        XCTAssertEqual(files.session(for: id).tab, .files, "Terminal → the Files tab, though the tab last showed Commits")
        files.toggleFiles(id)
        XCTAssertEqual(files.mode(for: id), .terminal, "The Files tab → terminal")
    }

    func testFilesAndCommitsKeysGoBackToChatWhenEnteredFromChat() {
        let fixture = fixture(agent: true), files = fixture.files, id = fixture.id
        files.session(for: id).git = .loading
        files.switchMode(id, to: .chat)
        files.toggleFiles(id)
        XCTAssertEqual(files.mode(for: id), .files, "Chat → files")
        files.toggleFiles(id)
        XCTAssertEqual(files.mode(for: id), .chat, "⇧⌘F goes back to chat, where files was entered from")
        XCTAssertTrue(fixture.session.showChat)
        files.toggleCommits(id)
        XCTAssertEqual(files.session(for: id).tab, .commits, "Chat → Commits")
        files.toggleCommits(id)
        XCTAssertEqual(files.mode(for: id), .chat, "⇧⌘L goes back to chat too")
        files.toggleFiles(id)
        files.toggleCommits(id)
        XCTAssertEqual(files.session(for: id).tab, .commits, "The Files tab → Commits, still in files")
        files.toggleCommits(id)
        XCTAssertEqual(files.mode(for: id), .chat, "Switching tabs inside files keeps where it was entered from")
        files.switchMode(id, to: .terminal)
        files.toggleCommits(id)
        files.toggleCommits(id)
        XCTAssertEqual(files.mode(for: id), .terminal, "Entered from the terminal, back to the terminal")
        assertExclusive(fixture)
    }

    func testToggleChatGoesToChatFromEveryMode() {
        let fixture = fixture(agent: true), files = fixture.files, id = fixture.id
        files.toggleChat(id)
        XCTAssertEqual(files.mode(for: id), .chat, "Terminal → chat")
        files.toggleChat(id)
        XCTAssertEqual(files.mode(for: id), .terminal, "Chat → terminal")
        files.switchMode(id, to: .files)
        files.toggleChat(id)
        XCTAssertEqual(files.mode(for: id), .chat, "Files → chat, not the terminal")
        XCTAssertFalse(files.isShowing(id))
        assertExclusive(fixture)

        let plain = self.fixture(agent: false)
        plain.files.switchMode(plain.id, to: .files)
        plain.files.toggleChat(plain.id)
        XCTAssertEqual(plain.files.mode(for: plain.id), .files, "No agent: ⇧⌘C has no chat to show and leaves files")
    }

    func testEnteringFilesHidesChatAndChatHidesFiles() {
        let fixture = fixture(agent: true), files = fixture.files, id = fixture.id
        files.switchMode(id, to: .chat)
        files.switchMode(id, to: .files)
        XCTAssertTrue(files.isShowing(id)); XCTAssertFalse(fixture.session.showChat)
        XCTAssertEqual(fixture.session.viewTransitions.last?.reason, "files")
        files.switchMode(id, to: .chat)
        XCTAssertFalse(files.isShowing(id)); XCTAssertTrue(fixture.session.showChat)
        files.switchMode(id, to: .terminal)
        XCTAssertEqual(files.mode(for: id), .terminal)
    }

    func testModeForPrefersFilesAndDefaultsToTheTerminal() {
        let fixture = fixture(agent: true), files = fixture.files
        let unknown = System.uuid()
        XCTAssertEqual(files.mode(for: unknown), .terminal)
        XCTAssertNil(files.existing(unknown), "Asking for the mode creates no session")
        fixture.session.showChat = true
        XCTAssertEqual(files.mode(for: fixture.id), .chat)
        // Should showChat ever be set behind a visible files view, files stays in front.
        files.session(for: fixture.id).visible = true
        XCTAssertEqual(files.mode(for: fixture.id), .files)
        files.forget(fixture.id)
        XCTAssertEqual(files.mode(for: fixture.id), .chat)
    }

    func testAutomaticDiscoveryLeavesFilesButAnExplicitChoiceHidesThem() {
        let fixture = fixture(agent: true), files = fixture.files, chat = fixture.chat, id = fixture.id
        let session = fixture.session
        files.switchMode(id, to: .files)
        chat.receiveHelper(.state(state()), session: session)
        XCTAssertTrue(session.active)
        XCTAssertFalse(session.showChat, "Discovery's automatic chat must not cover a visible files view")
        XCTAssertEqual(files.mode(for: id), .files)

        // A notification click (or any explicit choice of chat) goes through files, which hides.
        chat.showChat(session)
        XCTAssertEqual(files.mode(for: id), .chat)
        assertExclusive(fixture)
        // Chat's own "Open in terminal" and permission cards.
        chat.showTerminal(session)
        XCTAssertEqual(files.mode(for: id), .terminal)
        files.switchMode(id, to: .files)
        chat.showTerminal(session)
        XCTAssertEqual(files.mode(for: id), .terminal, "Open in terminal from behind files shows the terminal")
    }

    func testDiscoveryStillOpensChatWhenFilesIsHidden() {
        let fixture = fixture(agent: true), files = fixture.files
        files.switchMode(fixture.id, to: .files)
        files.switchMode(fixture.id, to: .terminal)
        fixture.chat.receiveHelper(.state(state()), session: fixture.session)
        XCTAssertEqual(files.mode(for: fixture.id), .chat, "Files over the terminal was no choice about chat")
    }

    func testChatTheUserLeftForFilesStaysClosedAfterTheTerminal() {
        let fixture = fixture(agent: true), files = fixture.files, chat = fixture.chat, id = fixture.id
        let session = fixture.session
        chat.receiveHelper(.state(state()), session: session)
        XCTAssertEqual(files.mode(for: id), .chat, "Discovery opened chat by itself")
        XCTAssertFalse(session.manualViewChoice)
        var decision: PendingApproval.Decision?
        let approval = PendingApproval(key: "files-mode:Bash", operation: "test operation") { decision = $0.decision }
        session.approvals = [approval]
        session.submissionFailure = "Not sent"

        files.switchMode(id, to: .files)
        XCTAssertTrue(session.manualViewChoice, "Leaving chat for files is the user's choice")
        files.switchMode(id, to: .terminal)
        XCTAssertEqual(decision, .terminal, "Chat's requests give way to the terminal, as chat → terminal does")
        XCTAssertNil(session.submissionFailure)

        chat.receiveHelper(.state(state()), session: session)
        XCTAssertEqual(files.mode(for: id), .terminal, "The agent's next state must not reopen chat over the terminal")
    }

    func testRestoredRemoteChatStaysBehindVisibleFiles() {
        let fixture = fixture(agent: false), files = fixture.files, chat = fixture.chat, id = fixture.id
        func remote(_ session: ChatSession, _ pid: UInt64) {
            session.host = "account@host"; session.sessionID = "conversation"
            session.binding = .init(session: "conversation", transcript: nil, pid: pid, start: [pid, 0], executable: "/bin/codex")
        }
        let old = chat.session(for: System.uuid()); remote(old, 10)
        chat.chooseChat(true, session: old)
        chat.close(old.id)
        let next = chat.session(for: id); remote(next, 30)
        files.switchMode(id, to: .files)
        chat.restoreRemotePresentation(next)
        XCTAssertFalse(next.showChat, "Files stays in front: the restored chat is not shown behind it")
        XCTAssertEqual(files.mode(for: id), .files)
        assertExclusive(fixture)
        files.switchMode(id, to: .chat)
        XCTAssertEqual(files.mode(for: id), .chat, "The restored conversation is one click away")
    }

    func testSwitchingAwayFromFilesNeverMakesAFilesSession() {
        let fixture = fixture(agent: true), files = fixture.files, id = fixture.id
        files.switchMode(id, to: .chat)
        files.switchMode(id, to: .terminal)
        XCTAssertNil(files.existing(id), "A tab that never shows files has no files session (nor its loader)")
    }

    func testAgentExitLeavesFilesShown() {
        let fixture = fixture(agent: true), files = fixture.files, id = fixture.id
        files.switchMode(id, to: .files)
        fixture.session.exitRequested = true
        fixture.chat.helperExited(.local, terminal: 0)
        XCTAssertFalse(fixture.session.active)
        XCTAssertEqual(files.mode(for: id), .files, "An agent exiting behind files leaves them in front")
        XCTAssertFalse(fixture.session.exitRequested)
    }

    func testFilesTabShortcutShowsFiles() {
        let fixture = fixture(agent: true), files = fixture.files, id = fixture.id
        files.switchMode(id, to: .chat)
        files.showFiles(id, tab: .files)
        XCTAssertEqual(files.mode(for: id), .files)
        XCTAssertEqual(files.session(for: id).tab, .files)
        assertExclusive(fixture)
    }

    func testShowFilesOpensEachTabFromEveryMode() {
        let fixture = fixture(agent: true), files = fixture.files, id = fixture.id
        let session = files.session(for: id)
        session.git = .repository(GitRepository(root: "/Users/ivan/src/api"))
        for mode in [TabMode.terminal, .chat, .files] {
            for tab in FilesTab.allCases {
                files.switchMode(id, to: mode)
                XCTAssertEqual(files.mode(for: id), mode)
                // From the files view's other tab, so every case changes the tab.
                if mode == .files { session.select(tab == .files ? .commits : .files) }
                let request = session.focusRequest
                files.showFiles(id, tab: tab)
                XCTAssertEqual(files.mode(for: id), .files, "\(tab) from \(mode)")
                XCTAssertEqual(session.tab, tab, "\(tab) from \(mode)")
                XCTAssertNotEqual(session.focusRequest, request, "the new tab's view takes the keyboard")
                assertExclusive(fixture)
            }
        }
        // Showing the tab already shown leaves the focus where it is.
        let request = session.focusRequest
        files.showFiles(id, tab: .commits)
        XCTAssertEqual(session.focusRequest, request)
    }

    func testGitTabsFallBackToFilesWhenTheRepositoryGoesAway() {
        let fixture = fixture(agent: false), files = fixture.files, id = fixture.id
        let session = files.session(for: id)
        // A tab that never showed files has not resolved its repository: ⇧⌘L goes ahead and waits for the answer.
        XCTAssertEqual(session.git, .loading)
        XCTAssertTrue(files.canShowFiles(id, tab: .commits))
        files.showFiles(id, tab: .commits)
        XCTAssertEqual(session.tab, .commits)
        XCTAssertTrue(session.showsGitTabs, "the segments show while the tab waits")
        session.git = .repository(GitRepository(root: "/Users/ivan/src/api"))
        XCTAssertEqual(session.tab, .commits)
        // A root moving inside the repository resolves again: the tab keeps its intent meanwhile.
        session.git = .loading
        XCTAssertEqual(session.tab, .commits)
        session.git = .none
        XCTAssertEqual(session.tab, .files, "outside a repository the tab falls back to Files")
        XCTAssertFalse(session.showsGitTabs)
        XCTAssertEqual(files.mode(for: id), .files, "files stays shown")

        // Outside one the git tabs refuse, from files and from the terminal alike.
        files.showFiles(id, tab: .commits)
        XCTAssertEqual(session.tab, .files)
        session.select(.commits)
        XCTAssertEqual(session.tab, .files)
        files.switchMode(id, to: .terminal)
        files.showFiles(id, tab: .commits)
        XCTAssertEqual(files.mode(for: id), .terminal, "nothing changes outside a repository")
        XCTAssertFalse(files.canShowFiles(id, tab: .commits))
        XCTAssertTrue(files.canShowFiles(id, tab: .files))

        // git missing on the host (or refusing the folder): the git tabs stay, to say why.
        session.git = .repository(GitRepository(root: "/srv"))
        files.showFiles(id, tab: .commits)
        session.git = .unavailable("git is not installed on homelab")
        XCTAssertEqual(session.tab, .commits)
        XCTAssertEqual(session.gitUnavailable, "git is not installed on homelab")
        XCTAssertTrue(files.canShowFiles(id, tab: .commits))
        XCTAssertNil(session.changedCount)
    }

    func testGitTabMenusNeedARepository() throws {
        let runtime = TerminalRuntime.shared, previous = runtime.workspace
        defer { AppReplay.retire { runtime.workspace = previous } }
        let workspace = Workspace()
        var plain = TerminalTab(directory: "/tmp"); plain.machine = .ssh(SSHShell(destination: "nightly"))
        let local = TerminalTab(directory: "/tmp")
        workspace.spaces = [Space(name: "nightly", tab: plain), Space(name: "local", tab: local)]
        runtime.workspace = workspace
        let files = runtime.files
        defer { AppReplay.retire { files.forget(plain.id); files.forget(local.id); runtime.chat.close(plain.id); runtime.chat.close(local.id) } }
        let controller = AppDelegate()

        // ⇧⌘L (and ⌃⌘4) from the terminal: a tab never shown in files has not been resolved, so they may go.
        XCTAssertNil(files.existing(local.id))
        XCTAssertTrue(controller.filesTabMenuEnabled(local, .commits))
        XCTAssertTrue(controller.filesTabMenuEnabled(local, .commits))
        XCTAssertFalse(controller.filesTabMenuEnabled(plain, .commits), "no files on a plain SSH login")
        XCTAssertFalse(controller.filesTabMenuEnabled(nil, .commits))

        let session = files.session(for: local.id)
        session.git = .none
        XCTAssertFalse(controller.filesTabMenuEnabled(local, .commits), "outside a repository")
        XCTAssertFalse(controller.filesTabMenuEnabled(local, .commits))
        XCTAssertTrue(controller.filesMenuEnabled(local), "⇧⌘F and ⌃⌘3 do not need one")
        files.switchMode(local.id, to: .files)
        XCTAssertFalse(controller.filesTabMenuEnabled(local, .commits))
        session.git = .repository(GitRepository(root: "/tmp"))
        XCTAssertTrue(controller.filesTabMenuEnabled(local, .commits))
        XCTAssertTrue(controller.filesTabMenuEnabled(local, .commits))
        files.switchMode(local.id, to: .terminal)
        XCTAssertTrue(controller.filesTabMenuEnabled(local, .commits), "from any mode")
    }

    func testModeMenuEnablesTheGitTabsOnlyInsideARepository() {
        let fixture = fixture(agent: true), files = fixture.files, id = fixture.id
        var chosen: [ModeSwitchMenuItem.Target] = []
        func items() -> [ModeSwitchMenuItem] {
            ModeSwitchMenuItem.items(files.switchState(id), files: files, id: id) { chosen.append($0) }
        }
        func checked() -> [String] { items().filter(\.checked).map(\.title) }
        func enabled() -> [String] { items().filter(\.enabled).map(\.title) }
        let all = ["Terminal", "Chat", "Files", "Commits"]
        // F1a: the menu always lists the modes and the two files tabs; Commits is enabled as the View menu's ⇧⌘L is.
        XCTAssertEqual(items().map(\.title), all)
        XCTAssertEqual(enabled(), all, "no files session yet: nothing resolved, so the git tabs may open")
        XCTAssertEqual(checked(), ["Terminal"])
        let session = files.session(for: id)
        session.git = .none
        XCTAssertEqual(items().map(\.title), all)
        XCTAssertEqual(enabled(), ["Terminal", "Chat", "Files"], "outside a repository")
        for tab in [FilesTab.commits] {
            XCTAssertEqual(items().first { $0.target == .files(tab) }?.enabled, files.canShowFiles(id, tab: tab),
                           "the View menu's rule")
        }
        session.git = .unavailable("git is not installed on homelab")
        XCTAssertEqual(enabled(), all, "where git cannot run the git tabs open to say why")
        session.git = .repository(GitRepository(root: "/Users/ivan/src/api"))
        XCTAssertEqual(enabled(), all)
        XCTAssertEqual(checked(), ["Terminal"], "the git tabs are checked only while files shows them")
        files.showFiles(id, tab: .commits)
        XCTAssertEqual(checked(), ["Commits"])
        files.showFiles(id, tab: .files)
        XCTAssertEqual(checked(), ["Files"])
        files.switchMode(id, to: .chat)
        XCTAssertEqual(checked(), ["Chat"])
        items().first { $0.title == "Commits" }?.choose()
        XCTAssertEqual(chosen, [.files(.commits)])

        // A stand-alone chat has no files: its menu is chat's two modes.
        XCTAssertEqual(ModeSwitchMenuItem.items(files.switchState(id), files: nil, id: id) { _ in }.map(\.title),
                       ["Terminal", "Chat"])
    }

    func testFilesOffOffersNoFilesAndLeavesTheTabsShowingThem() {
        let fixture = fixture(agent: true), files = fixture.files, id = fixture.id, runtime = TerminalRuntime.shared
        let preferences = runtime.preferences
        defer { AppReplay.retire { runtime.preferences = preferences } }
        files.switchMode(id, to: .files)
        XCTAssertTrue(files.isShowing(id))

        runtime.preferences.filesEnabled = false
        files.leaveFiles()
        XCTAssertFalse(files.isShowing(id), "a tab showing files goes back to its terminal")
        XCTAssertEqual(files.mode(for: id), .terminal)
        XCTAssertFalse(files.canShowFiles(id))
        XCTAssertFalse(files.switchState(id).files)
        XCTAssertNil(files.switchState(id).host, "no host is blamed for files that are off")
        XCTAssertEqual(ModeSwitchMenuItem.items(files.switchState(id), files: files, id: id) { _ in }.map(\.title),
                       ["Terminal", "Chat"])
        files.toggleFiles(id)
        files.showFiles(id, tab: .commits)
        XCTAssertFalse(files.isShowing(id), "⇧⌘F and the files tabs' keys do nothing")
        XCTAssertEqual(files.nextMode(id), .chat, "the strip button goes to chat alone")

        runtime.preferences.filesEnabled = true
        files.toggleFiles(id)
        XCTAssertTrue(files.isShowing(id))
    }

    func testGitTabKeysAreBoundAndYieldToAKeysGroup() throws {
        let controller = AppDelegate(), old = (NSApp.mainMenu, NSApp.windowsMenu, NSApp.helpMenu)
        defer { AppReplay.retire { NSApp.mainMenu = old.0; NSApp.windowsMenu = old.1; NSApp.helpMenu = old.2 } }
        controller.buildMenus()
        let items = NSApp.mainMenu?.items.compactMap(\.submenu).flatMap(\.items) ?? []
        func item(_ action: Selector, tag: Int) throws -> NSMenuItem {
            try XCTUnwrap(items.first { $0.action == action && $0.tag == tag })
        }
        let commits = try item(#selector(AppDelegate.openFilesTab(_:)), tag: 1)
        XCTAssertEqual([commits.title, commits.keyEquivalent], ["Commits", "L"])
        XCTAssertEqual(commits.keyEquivalentModifierMask, [.command, .shift])
        XCTAssertFalse(commits.isHidden)
        XCTAssertNil(items.first { $0.action == #selector(AppDelegate.openFilesTab(_:)) && $0.tag == 2 }, "no Review Changes")
        // No other item takes ⇧⌘L, and nothing takes ⇧⌘U.
        XCTAssertEqual(items.filter { $0.keyEquivalent.lowercased() == "l"
            && $0.keyEquivalentModifierMask.intersection(KeyGroups.modifierMask) == [.command, .shift] }, [commits])
        XCTAssertTrue(items.filter { $0.keyEquivalent.lowercased() == "u"
            && $0.keyEquivalentModifierMask.intersection(KeyGroups.modifierMask) == [.command, .shift] }.isEmpty)
        // ⌃⌘1…4: Terminal, Chat, Files, Commits.
        let digits = try (0..<4).map { try item(#selector(AppDelegate.showMode(_:)), tag: $0) }
        XCTAssertNil(items.first { $0.action == #selector(AppDelegate.showMode(_:)) && $0.tag == 4 })
        XCTAssertEqual(digits.map(\.keyEquivalent), ["1", "2", "3", "4"])
        XCTAssertEqual(digits.map(\.title), ["Terminal", "Chat", "Files", "Commits"])
        XCTAssertTrue(digits.allSatisfy { $0.keyEquivalentModifierMask == [.control, .command] })
        XCTAssertEqual(digits.map(\.isHidden), [false, false, false, true], "⌃⌘4 reaches what Commits names")
        XCTAssertTrue(digits[3].allowsKeyEquivalentWhenHidden)
        XCTAssertEqual((2..<4).map { AppDelegate.modeTab($0) }, [.files, .commits])
        XCTAssertNil(AppDelegate.modeTab(4))
        XCTAssertNil(AppDelegate.modeTab(1))
        var keys = KeyGroups()
        keys.tabs = [.control, .command]
        controller.applyKeyGroups(keys)
        XCTAssertEqual(digits.map(\.keyEquivalent), ["", "", "", ""], "a Keys group on ⌃⌘ digits takes all four")
        XCTAssertEqual(commits.keyEquivalent, "L", "⇧⌘L is not a digit")
    }

    func testPlainSSHTabCannotShowFilesAndDisablesTheMenu() throws {
        let runtime = TerminalRuntime.shared, previous = runtime.workspace
        defer { AppReplay.retire { runtime.workspace = previous } }
        let workspace = Workspace()
        var plain = TerminalTab(directory: "/tmp"); plain.machine = .ssh(SSHShell(destination: "nightly"))
        let local = TerminalTab(directory: "/tmp")
        workspace.spaces = [Space(name: "nightly", tab: plain), Space(name: "local", tab: local)]
        runtime.workspace = workspace
        let files = runtime.files
        defer { AppReplay.retire { files.forget(plain.id); files.forget(local.id); runtime.chat.close(plain.id); runtime.chat.close(local.id) } }

        XCTAssertFalse(files.canShowFiles(plain.id))
        XCTAssertEqual(files.plainSSHHost(plain.id), "nightly")
        XCTAssertTrue(files.canShowFiles(local.id))
        XCTAssertNil(files.plainSSHHost(local.id))

        XCTAssertNil(files.nextMode(plain.id), "No helper and no agent: the button has nowhere to go")
        files.cycle(plain.id); files.toggleFiles(plain.id); files.showFiles(plain.id, tab: .files)
        XCTAssertEqual(files.mode(for: plain.id), .terminal)
        let state = files.switchState(plain.id)
        XCTAssertTrue(state.dimmed); XCTAssertEqual(state.glyph, "folder")
        XCTAssertEqual(state.help(chatHint: "unused"), "Files need dispatch-helper on nightly")

        // ⇧⌘F and ⌃⌘3 are validated like ⇧⌘C.
        let controller = AppDelegate()
        XCTAssertFalse(controller.filesMenuEnabled(plain))
        XCTAssertTrue(controller.filesMenuEnabled(local))
        XCTAssertFalse(controller.filesMenuEnabled(nil))
    }

    func testFocusActiveGivesFilesTheKeyboardWhileItShows() {
        let runtime = TerminalRuntime.shared, previous = runtime.workspace
        defer { AppReplay.retire { runtime.workspace = previous } }
        let workspace = Workspace()
        let tab = TerminalTab(directory: "/tmp")
        workspace.spaces = [Space(name: "files", tab: tab)]
        workspace.selectedSpace = workspace.spaces.first?.id
        runtime.workspace = workspace
        let id = tab.id
        defer { AppReplay.retire { runtime.files.forget(id); runtime.chat.close(id) } }
        XCTAssertEqual(workspace.activeTab?.id, id)
        XCTAssertTrue(runtime.terminalTakesKeyboard(id))
        runtime.files.switchMode(id, to: .files)
        XCTAssertFalse(runtime.terminalTakesKeyboard(id), "Files keeps the keyboard; focusActive must not hand it to the terminal")
        // Re-selecting the tab, a window becoming key, a closed sheet: files' list takes the keyboard again.
        let request = runtime.files.session(for: id).focusRequest
        runtime.focusActive()
        XCTAssertNotEqual(runtime.files.session(for: id).focusRequest, request)
        runtime.files.switchMode(id, to: .terminal)
        XCTAssertTrue(runtime.terminalTakesKeyboard(id))
        let after = runtime.files.session(for: id).focusRequest
        runtime.focusActive()
        XCTAssertEqual(runtime.files.session(for: id).focusRequest, after, "The terminal's turn: files asks for nothing")
    }

    func testPresentedFollowsEveryViewOfTheTab() {
        let session = FilesSession(id: System.uuid())
        let old = System.uuid(), new = System.uuid()
        session.setPresented(true, by: old)
        XCTAssertTrue(session.presented)
        // A moved tab: its new view appears before the old one disappears.
        session.setPresented(true, by: new)
        session.setPresented(false, by: old)
        XCTAssertTrue(session.presented)
        session.setPresented(false, by: new)
        XCTAssertFalse(session.presented)
    }

    func testButtonStatesNameTheNextStep() {
        typealias State = ModeSwitchState
        let terminalChat = State(mode: .terminal, chat: true, files: true, host: nil)
        XCTAssertEqual(terminalChat.glyph, "text.bubble"); XCTAssertFalse(terminalChat.lit)
        XCTAssertEqual(terminalChat.label, "Show Chat"); XCTAssertEqual(terminalChat.value, "Terminal selected")
        // A click opens the modes menu in every state: the hover text says what it offers and the keys that switch at once.
        XCTAssertEqual(terminalChat.help(chatHint: "Show agent chat"), "Terminal, Chat or Files · ⇧⌘C ⇧⌘F")

        let terminalFiles = State(mode: .terminal, chat: false, files: true, host: nil)
        XCTAssertEqual(terminalFiles.glyph, "folder"); XCTAssertFalse(terminalFiles.lit)
        XCTAssertEqual(terminalFiles.label, "Show Files")
        XCTAssertEqual(terminalFiles.help(chatHint: ""), "Terminal or Files · ⇧⌘F")
        let shellFiles = State(mode: .files, chat: false, files: true, host: nil, tab: .commits)
        XCTAssertEqual(shellFiles.help(chatHint: ""), "Terminal or Files · ⇧⌘F")
        let nowhere = State(mode: .terminal, chat: false, files: false, host: "box")
        XCTAssertEqual(nowhere.help(chatHint: ""), "Files need dispatch-helper on box", "with nowhere to go, why")

        // Chat: VoiceOver's press steps back to the terminal; a click opens the menu.
        let chat = State(mode: .chat, chat: true, files: true, host: nil)
        XCTAssertEqual(chat.glyph, "text.bubble"); XCTAssertTrue(chat.lit)
        XCTAssertEqual(chat.next, .terminal); XCTAssertEqual(chat.label, "Show Terminal"); XCTAssertEqual(chat.value, "Chat selected")
        XCTAssertEqual(chat.help(chatHint: ""), "Terminal, Chat or Files · ⇧⌘C ⇧⌘F")
        XCTAssertTrue(chat.reaches(.files))

        let files = State(mode: .files, chat: true, files: true, host: nil)
        XCTAssertEqual(files.glyph, "folder"); XCTAssertTrue(files.lit)
        XCTAssertEqual(files.label, "Show Terminal"); XCTAssertEqual(files.value, "Files selected")
        XCTAssertEqual(files.help(chatHint: ""), "Terminal, Chat or Files · ⇧⌘C ⇧⌘F")
        // In files mode the button names the files tab shown (the header no longer does); in the terminal, where a
        // click goes.
        let commits = State(mode: .files, chat: false, files: true, host: nil, tab: .commits)
        XCTAssertEqual(commits.glyph, "scroll"); XCTAssertEqual(commits.value, "Commits selected")
        XCTAssertEqual(State(mode: .terminal, chat: false, files: true, host: nil, tab: .commits).glyph, "folder")
        // The button lays out every glyph it can show (one width, a cross-fade): each state's is among them.
        for mode in [TabMode.terminal, .chat, .files] {
            for tab in [FilesTab.files, .commits] {
                for chat in [false, true] {
                    let glyph = State(mode: mode, chat: chat, files: true, host: nil, tab: tab).glyph
                    XCTAssertTrue(State.glyphs.contains(glyph), "\(glyph) is not laid out")
                }
            }
        }

        // A plain SSH login with an agent: chat, then back to the terminal.
        let plainChat = State(mode: .chat, chat: true, files: false, host: "nightly")
        XCTAssertEqual(plainChat.next, .terminal); XCTAssertEqual(plainChat.label, "Show Terminal")
        XCTAssertEqual(plainChat.help(chatHint: ""), "Terminal or Chat · ⇧⌘C")
        XCTAssertFalse(plainChat.reaches(.files))

        let plain = State(mode: .terminal, chat: false, files: false, host: "nightly")
        XCTAssertTrue(plain.dimmed); XCTAssertEqual(plain.glyph, "folder"); XCTAssertEqual(plain.label, "Show Files")
        XCTAssertEqual(plain.help(chatHint: ""), "Files need dispatch-helper on nightly")

        // A stand-alone chat (no files): chat's own two-way switch, dimmed until an agent runs.
        let bare = State(mode: .terminal, chat: false, files: false, host: nil)
        XCTAssertTrue(bare.dimmed); XCTAssertEqual(bare.glyph, "text.bubble")
        XCTAssertEqual(bare.help(chatHint: "Start an agent"), "Start an agent")
    }

    func testModeKeysYieldToAKeysGroupUsingControlCommand() {
        var keys = KeyGroups()
        XCTAssertEqual(AppDelegate.modeModifiers(keys), [.control, .command])
        XCTAssertTrue(ShortcutRow.windowRows(keys).contains { $0.key == "⌃⌘1…4" })
        XCTAssertTrue(ShortcutRow.windowRows(keys).contains { $0.key == "⇧⌘L" })
        keys.splits = [.control, .command]
        XCTAssertNil(AppDelegate.modeModifiers(keys))
        XCTAssertFalse(ShortcutRow.windowRows(keys).contains { $0.key == "⌃⌘1…4" })
        XCTAssertTrue(ShortcutRow.windowRows(keys).contains { $0.key == "⇧⌘L" }, "Commits' letter is not a digit")
        XCTAssertTrue(ShortcutRow.windowRows(keys).contains { $0.key == "⌥⌘P" }, "the preview's chord is not a digit")
        keys.splits = .control; keys.messages = [.control, .command]
        XCTAssertNil(AppDelegate.modeModifiers(keys))
    }

    func testAChosenPreviewWidthCarriesToNewTabs() {
        let fixture = fixture(agent: false), files = fixture.files
        // Sessions exist before their tab ever shows files: one made before the choice follows it too.
        let earlier = files.session(for: System.uuid())
        let first = files.session(for: fixture.id)
        XCTAssertNil(files.previewPreference(for: first), "the default until a width is chosen")
        files.choosePreviewWidth(420, for: first)
        XCTAssertEqual(first.previewWidth, 420)
        XCTAssertEqual(files.lastPreviewWidth, 420)
        XCTAssertNil(earlier.previewWidth, "a tab's own width stays unset")
        XCTAssertEqual(files.previewPreference(for: earlier), 420, "a tab made before the choice lays out at it")
        XCTAssertEqual(files.previewPreference(for: files.session(for: System.uuid())), 420, "and one made after")

        // A tab's own width wins over the last one chosen elsewhere.
        let second = files.session(for: System.uuid())
        second.oneView = true
        files.choosePreviewWidth(300, for: second)
        XCTAssertEqual(files.previewPreference(for: first), 420, "other tabs keep theirs")
        XCTAssertEqual(files.previewPreference(for: earlier), 300)
        XCTAssertEqual(second.oneView, true, "choosing a width does not leave one view")

        // A double-click on the divider: the default again, for that tab and the tabs without a width.
        files.choosePreviewWidth(nil, for: second)
        XCTAssertNil(files.previewPreference(for: second))
        XCTAssertNil(files.previewPreference(for: earlier))
        XCTAssertEqual(files.previewPreference(for: first), 420)
        XCTAssertNil(files.session(for: System.uuid()).oneView, "the views choice is per tab")
    }

    /// The Commits filter: another branch (only with the branch scope), the tagged commits, and back; each choice starts
    /// the log from one page, and its name says what shows.
    func testTheCommitsFilterChoosesABranchAndTheTaggedCommits() throws {
        let session = FilesSession(id: System.uuid())
        session.tab = .commits
        session.gitRefs = [
            GitRefRecord(refname: "refs/heads/main", hash: String(repeating: "a", count: 40), head: true,
                         ref: GitRef(name: "main", kind: .branch, current: true)),
            GitRefRecord(refname: "refs/heads/feat/webhook", hash: String(repeating: "b", count: 40), head: false,
                         ref: GitRef(name: "feat/webhook", kind: .branch, current: false)),
            GitRefRecord(refname: "refs/remotes/origin/HEAD", hash: String(repeating: "a", count: 40), head: false),
            GitRefRecord(refname: "refs/remotes/origin/main", hash: String(repeating: "a", count: 40), head: false,
                         ref: GitRef(name: "origin/main", kind: .remote, current: false)),
            GitRefRecord(refname: "refs/tags/v1", hash: String(repeating: "a", count: 40), head: false,
                         ref: GitRef(name: "v1", kind: .tag, current: false)),
        ]
        let branches = GitLogFilterText.branches(session.gitRefs)
        XCTAssertEqual(branches.local.map(\.refname), ["refs/heads/feat/webhook"], "not the checked-out one")
        XCTAssertEqual(branches.remote.map(\.refname), ["refs/remotes/origin/main"], "not a remote's HEAD")
        XCTAssertEqual(GitLogFilterText.current(session.gitRefs), "main")
        XCTAssertFalse(session.logFiltered)
        XCTAssertEqual(GitLogFilterText.title(session, short: false), "This branch")

        session.logWanted = 600
        session.showLog(scope: .branch, ref: "refs/heads/feat/webhook")
        XCTAssertEqual(session.logRef, "refs/heads/feat/webhook")
        XCTAssertEqual(session.logWanted, GitLink.page)
        XCTAssertTrue(session.logFiltered)
        XCTAssertEqual(GitLogFilterText.title(session, short: false), "feat/webhook")
        session.showLog(scope: session.logScope, ref: session.logRef, tagged: true)
        XCTAssertEqual(GitLogFilterText.title(session, short: false), "Tags · feat/webhook")
        XCTAssertEqual(GitLogFilterText.title(session, short: true), "Tags")
        session.status = GitStatus(branch: "main", head: "aaaaaaa", changes: [
            GitChange(path: "notes.md", kind: .untracked, area: .untracked, additions: 2, deletions: 0)], loadedAt: System.date())
        XCTAssertEqual(session.logUncommitted, 0, "HEAD's changes are not over another branch")

        // Every branch has no branch of its own; the tagged choice stays.
        session.showLog(scope: .all, ref: "refs/heads/feat/webhook")
        XCTAssertNil(session.logRef)
        XCTAssertTrue(session.logTagged)
        XCTAssertEqual(GitLogFilterText.title(session, short: false), "Tags · All branches")
        XCTAssertEqual(GitLogFilterText.empty(search: "", tagged: true), "No tagged commits")
        XCTAssertEqual(GitLogFilterText.empty(search: "sam", tagged: true), "No tagged commits match “sam”")
        XCTAssertEqual(GitLogFilterText.empty(search: "", tagged: false), "No commits yet")

        session.showLog(scope: .branch, ref: nil, tagged: false)
        XCTAssertFalse(session.logFiltered)
        XCTAssertEqual(session.logUncommitted, 1)
    }

    /// A tab's Commits filter comes back with it; a save from before the filter restores the whole branch.
    func testARestoredTabKeepsItsCommitsFilter() throws {
        let fixture = fixture(agent: false), files = fixture.files, id = fixture.id
        let shown = files.session(for: id)
        shown.tab = .commits
        shown.showLog(scope: .branch, ref: "refs/remotes/origin/main", tagged: true)
        files.retainView(id)
        files.forget(id)
        files.restoreViews(present: [id])
        let restored = try XCTUnwrap(files.existing(id))
        XCTAssertEqual(restored.logRef, "refs/remotes/origin/main")
        XCTAssertTrue(restored.logTagged)

        var view = RetainedTabView.Files(shown)
        let encoded = try JSONEncoder().encode(view)
        var object = try XCTUnwrap(JSONSerialization.jsonObject(with: encoded) as? [String: Any])
        object["logRef"] = nil; object["logTagged"] = nil
        view = try JSONDecoder().decode(RetainedTabView.Files.self, from: JSONSerialization.data(withJSONObject: object))
        let older = FilesSession(id: System.uuid())
        view.apply(to: older)
        XCTAssertNil(older.logRef)
        XCTAssertFalse(older.logTagged)

        // A tab saved on the removed Review tab comes back on Commits.
        object["tab"] = "changes"
        view = try JSONDecoder().decode(RetainedTabView.Files.self, from: JSONSerialization.data(withJSONObject: object))
        XCTAssertEqual(view.tab, .commits)
    }

    /// Restore of a detached tab brings back what it showed: Files on Commits with its commit and pinned folder, and the
    /// user's choice to leave chat. The sessions are gone in between, as detach closes them.
    func testARestoredTabShowsWhatItShowedWhenDetached() throws {
        let fixture = fixture(agent: true), files = fixture.files, id = fixture.id
        let shown = files.session(for: id)
        files.switchMode(id, to: .files)
        shown.tab = .commits; shown.selectedCommit = "4f2a9c1"; shown.commitFile = "README.md"; shown.fileOpened = true; shown.pinnedRoot = "/work/app"
        shown.selection = ["/work/app/README.md"]; shown.logScope = .all; shown.previewRendered = false
        files.retainView(id)
        files.forget(id); fixture.chat.close(id)
        XCTAssertNil(files.existing(id))

        files.restoreViews(present: [System.uuid()])
        XCTAssertNil(files.existing(id), "Only a tab that is back gets its view")
        files.restoreViews(present: [id])
        let restored = try XCTUnwrap(files.existing(id))
        XCTAssertFalse(restored === shown)
        XCTAssertEqual(files.mode(for: id), .files)
        XCTAssertEqual(restored.tab, .commits); XCTAssertEqual(restored.selectedCommit, "4f2a9c1")
        XCTAssertTrue(restored.fileOpened); XCTAssertEqual(restored.commitFile, "README.md"); XCTAssertEqual(restored.pinnedRoot, "/work/app")
        XCTAssertEqual(restored.selection, ["/work/app/README.md"]); XCTAssertEqual(restored.logScope, .all)
        XCTAssertEqual(restored.previewRendered, false, "The source button's choice for Markdown comes back with the tab")
        XCTAssertTrue(fixture.chat.session(for: id).manualViewChoice, "Discovery must not cover the restored files with chat")
        files.restoreViews(present: [id])
        XCTAssertTrue(files.existing(id) === restored, "A view is given back once")
    }

    /// Only leaving chat for the terminal keeps discovery from bringing chat back after Restore; a tab the user put in
    /// chat comes back to chat once its agent is found.
    func testARestoredTabKeepsOnlyTheChoiceToLeaveChat() {
        let fixture = fixture(agent: true), files = fixture.files, id = fixture.id
        fixture.chat.chooseChat(true, session: fixture.session)
        XCTAssertTrue(fixture.session.manualViewChoice)
        files.retainView(id); files.forget(id); fixture.chat.close(id)
        files.restoreViews(present: [id])
        XCTAssertFalse(fixture.chat.session(for: id).manualViewChoice, "Chat chosen by hand comes back with discovery")

        let left = fixture.chat.session(for: id)
        fixture.chat.chooseChat(false, session: left)
        files.retainView(id); files.forget(id); fixture.chat.close(id)
        files.restoreViews(present: [id])
        XCTAssertTrue(fixture.chat.session(for: id).manualViewChoice, "Leaving chat for the terminal is kept")
    }

    /// A restored view that no longer opens (files unavailable there, the folder or the commit gone, no repository for
    /// a git tab) leaves the tab on its plain terminal.
    func testARestoredViewThatNoLongerOpensFallsBackToTheTerminal() async throws {
        let fixture = fixture(agent: false), files = fixture.files, id = fixture.id
        let shown = files.session(for: id)
        files.switchMode(id, to: .files)
        shown.tab = .commits; shown.selectedCommit = "4f2a9c1"
        files.retainView(id); files.forget(id)
        files.restoreViews(present: [id])
        let restored = try XCTUnwrap(files.existing(id))
        XCTAssertTrue(restored.visible)
        restored.availability = .unavailable(message: "The host is gone.")
        try await TestSupport.eventually { !restored.visible }
        XCTAssertEqual(files.mode(for: id), .terminal)
        XCTAssertNil(restored.selectedCommit); XCTAssertEqual(restored.tab, .files)
    }

    func testRestoredViewsWaitForEachPartToLoad() {
        let session = FilesSession(id: System.uuid())
        var state = RetainedTabView.Files(session)
        state.tab = .commits; state.selectedCommit = "4f2a9c1"; state.pinnedRoot = "/work/app"
        func outcome() -> FilesCoordinator.RestoreOutcome { FilesCoordinator.restoreOutcome(session, state: state) }
        XCTAssertEqual(outcome(), .loading)
        session.availability = .available(FakeFilesSource.mockupAPI())
        XCTAssertEqual(outcome(), .loading, "the pinned folder's listing")
        session.listings["/work/app"] = FileListingState(listing: FileListing(path: "/work/app", entries: [], truncated: false))
        XCTAssertEqual(outcome(), .loading, "the repository")
        session.git = .repository(GitRepository(root: "/work/app"))
        XCTAssertEqual(outcome(), .loading, "the commit")
        session.commitDetail = GitCommitDetail(commit: GitCommit(hash: "4f2a9c1", parents: [], subject: "Fix", body: "",
                                                                 author: "Sam Example", email: "sam@example.com", date: Date(), refs: []),
                                               files: [])
        XCTAssertEqual(outcome(), .shown)
        session.commitDetail = nil; session.commitDetailError = "unknown revision"
        XCTAssertEqual(outcome(), .failed, "the commit is gone")
        session.commitDetailError = nil
        session.listings["/work/app"] = FileListingState(error: .notFound("/work/app"))
        XCTAssertEqual(outcome(), .failed, "the pinned folder is gone")
        session.listings["/work/app"] = FileListingState(listing: FileListing(path: "/work/app", entries: [], truncated: false))
        session.git = .none
        XCTAssertEqual(outcome(), .failed, "no repository for Commits")
        session.availability = .offline(host: "build", since: nil)
        XCTAssertEqual(outcome(), .failed)
    }

    /// A tab showing files is named by what it shows (the phone uses the same rule): Files the open file with its
    /// folder, else the folder; Commits the open commit's subject, else the branch.
    func testFilesNamesTheTabByWhatItShows() {
        let home = "/home/dev"
        func files(_ file: String?, _ folder: String?) -> String? {
            FilesTab.files.tabName(file: file, folder: folder, home: home, branch: "main", commit: nil)
        }
        XCTAssertEqual(files("/work/api/src/auth/token.ts", "/work/api"), "auth/token.ts")
        XCTAssertEqual(files("/work/api/README.md", "/work/api"), "api/README.md", "never a bare name")
        XCTAssertEqual(files("/home/dev/notes.md", home), "~/notes.md")
        XCTAssertEqual(files("/hosts", "/"), "/hosts")
        XCTAssertEqual(files(nil, "/work/api"), "api")
        XCTAssertEqual(files(nil, home), "~")
        XCTAssertEqual(files(nil, "/"), "/")
        XCTAssertNil(files(nil, nil), "nothing known: the tab keeps its usual name")
        XCTAssertEqual(FilesTab(saved: "changes"), .commits, "a saved Review tab comes back as Commits")
        XCTAssertEqual(FilesTab.commits.tabName(file: nil, folder: nil, home: home, branch: "main", commit: "Fix token refresh\n"),
                       "Fix token refresh")
        XCTAssertEqual(FilesTab.commits.tabName(file: nil, folder: nil, home: home, branch: "main", commit: nil), "Commits main")
        let long = String(repeating: "word ", count: 20)
        XCTAssertEqual(FilesTab.commits.tabName(file: nil, folder: nil, home: home, branch: nil, commit: long)?.count, 48,
                       "47 characters of the subject and an ellipsis")
    }

    /// The name shows while files shows, where a conversation title would; without automatic names, or with a name
    /// the user gave, the tab keeps its own.
    func testATabShowingFilesTakesItsName() {
        let runtime = TerminalRuntime.shared
        let id = System.uuid()
        var tab = TerminalTab(id: id, directory: "/work/api")
        tab.title = "zsh"
        let session = runtime.files.session(for: id)
        defer { session.visible = false }
        XCTAssertEqual(runtime.label(for: tab, automatic: true), "zsh")
        session.visible = true
        XCTAssertEqual(runtime.label(for: tab, automatic: true), "api")
        XCTAssertEqual(runtime.label(for: tab, automatic: false), "zsh")
        session.git = .loading
        session.tab = .commits
        XCTAssertEqual(runtime.label(for: tab, automatic: true), "Commits")
        tab.customTitle = "mine"
        XCTAssertEqual(runtime.label(for: tab, automatic: true), "mine")
    }
}

extension FilesModeTests {
    /// Selecting a file only previews it: the tab stays named by its folder. The file names the tab while it is open in
    /// the list's place, and no more once back at the list or beside it.
    func testOnlyAFileOpenedAloneNamesTheTab() {
        let runtime = TerminalRuntime.shared, id = System.uuid()
        let tab = TerminalTab(id: id, directory: "/work/api")
        let session = runtime.files.session(for: id)
        defer { session.visible = false }
        session.visible = true
        func name() -> String { runtime.label(for: tab, automatic: true) }
        session.preview = FilePreviewState(path: "/work/api/src/auth/token.ts", entry: nil)
        XCTAssertEqual(name(), "api", "selected, its preview beside the list")
        session.splitNarrow = true
        XCTAssertEqual(name(), "api", "selected on one view: the list shows")
        session.narrowDetail = true
        XCTAssertEqual(name(), "auth/token.ts", "open in the list's place")
        session.narrowDetail = false
        XCTAssertEqual(name(), "api")
        session.narrowDetail = true
        session.splitNarrow = false
        XCTAssertEqual(name(), "api", "room for both: the list shows beside it again")
    }

    func testAnExitedAgentLeavesTheClickToTheTerminal() {
        let fixture = fixture(agent: true), files = fixture.files, id = fixture.id, chat = fixture.chat
        files.switchMode(id, to: .chat)
        fixture.session.exitRequested = true
        chat.helperExited(.local, terminal: 0)
        XCTAssertEqual(files.mode(for: id), .terminal)
        // The tab is a terminal again: the click goes to files, chat's transcript stays in the menu and ⇧⌘C.
        XCTAssertTrue(chat.canEnterChat(fixture.session), "the transcript stays readable")
        let shown = files.switchState(id)
        XCTAssertFalse(shown.chat); XCTAssertTrue(shown.retained)
        XCTAssertEqual(shown.next, .files); XCTAssertEqual(shown.glyph, "folder")
        XCTAssertTrue(shown.reaches(.chat))
        XCTAssertTrue(ModeSwitchMenuItem.items(shown, files: files, id: id) { _ in }.first { $0.target == .mode(.chat) }?.enabled == true)
        files.switchMode(id, to: .chat)
        XCTAssertEqual(files.mode(for: id), .chat, "the menu still opens it")
        files.switchMode(id, to: .terminal)

        // Without files the switch dims, and its menu still opens the transcript.
        let bare = ModeSwitchState(mode: .terminal, chat: false, files: false, host: nil, retained: true)
        XCTAssertTrue(bare.dimmed); XCTAssertTrue(bare.reaches(.chat))

        // A lost connection names its cause and keeps chat as the click.
        let other = self.fixture(agent: true)
        other.chat.helperExited(.local, terminal: 0, status: "SSH disconnected. Reconnect from the terminal to continue.")
        XCTAssertEqual(other.files.nextMode(other.id), .chat)

        // An agent started again in the tab brings chat back to the click.
        chat.receiveHelper(.state(state()), session: fixture.session)
        XCTAssertFalse(fixture.session.agentExited)
        XCTAssertEqual(files.nextMode(id), .chat)
    }
}
