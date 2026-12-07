import AppKit
import SwiftUI
import XCTest
@testable import DispatchApp

@MainActor
final class SpaceBranchTests: RecordedCase {
    private func fixture() throws -> URL {
        let root = System.temporary.appendingPathComponent("dispatch-branch-\(System.uuid())")
        try FileManager.default.createDirectory(at: root, withIntermediateDirectories: true)
        addTeardownBlock { try await AppReplay.retire { try? FileManager.default.removeItem(at: root) } }
        return root
    }

    private func write(_ text: String, to file: URL) throws {
        try FileManager.default.createDirectory(at: file.deletingLastPathComponent(), withIntermediateDirectories: true)
        try text.write(to: file, atomically: true, encoding: .utf8)
    }

    private func branch(at directory: URL) async -> String? {
        await SpaceBranchReader().branch(.init(key: .init(directory: directory.path, connection: nil)))
    }

    func testNestedDirectoryAndUnbornBranch() async throws {
        let root = try fixture()
        try write("ref: refs/heads/feature/sidebar\n", to: root.appendingPathComponent(".git/HEAD"))
        let child = root.appendingPathComponent("Sources/Nested")
        try FileManager.default.createDirectory(at: child, withIntermediateDirectories: true)
        let result = await branch(at: child)
        XCTAssertEqual(result, "feature/sidebar")
    }

    func testRelativeWorktreeAndDetachedOrInvalidHeadStayEmpty() async throws {
        let root = try fixture(), checkout = root.appendingPathComponent("checkout")
        try write("ref: refs/heads/parent\n", to: root.appendingPathComponent(".git/HEAD"))
        try write("gitdir: ../metadata/worktrees/topic\n", to: checkout.appendingPathComponent(".git"))
        let head = root.appendingPathComponent("metadata/worktrees/topic/HEAD")
        try write("ref: refs/heads/topic\n", to: head)
        let attached = await branch(at: checkout)
        XCTAssertEqual(attached, "topic")
        try write(String(repeating: "a", count: 40) + "\n", to: head)
        let detached = await branch(at: checkout)
        XCTAssertNil(detached, "A detached nested worktree must not inherit the parent branch")
        try write("gitdir: \n", to: checkout.appendingPathComponent(".git"))
        let malformed = await branch(at: checkout)
        XCTAssertNil(malformed)
    }

    func testMissingOversizedAndNonRegularMetadataStayEmpty() async throws {
        let root = try fixture()
        let missing = await branch(at: root)
        XCTAssertNil(missing)
        try write("ref: refs/heads/" + String(repeating: "x", count: 5000), to: root.appendingPathComponent(".git/HEAD"))
        let oversized = await branch(at: root)
        XCTAssertNil(oversized)
        // An empty branch, a second line and a non-branch ref are not branch names.
        for (index, head) in ["ref: refs/heads/\n", "ref: refs/heads/main\nforged", "ref: refs/tags/release\n"].enumerated() {
            let directory = root.appendingPathComponent("head-\(index)")
            try write(head, to: directory.appendingPathComponent(".git/HEAD"))
            let name = await branch(at: directory)
            XCTAssertNil(name, head)
        }
    }

    func testFirstTabIgnoresSelectionAndFollowsReorderingAndDirectoryChanges() throws {
        var space = Space(name: "Work", directory: "/first")
        let next = TerminalTab(directory: "/second")
        space.panes[0].tabs.append(next)
        space.panes[0].selected = next.id
        let runtime = TerminalRuntime()
        XCTAssertEqual(SpaceBranchSource.firstTab(in: space, runtime: runtime)?.key.directory, "/first")
        space.panes[0].tabs.reverse()
        XCTAssertEqual(SpaceBranchSource.firstTab(in: space, runtime: runtime)?.key.directory, "/second")
        space.panes[0].tabs[0].directory = "/changed"
        XCTAssertEqual(SpaceBranchSource.firstTab(in: space, runtime: runtime)?.key.directory, "/changed")
        space.panes[0].tabs[0].machine = .ssh(SSHShell(destination: "remote"))
        XCTAssertNil(SpaceBranchSource.firstTab(in: space, runtime: runtime), "Remote cwd must never be read on this Mac")
    }

    func testFirstTmuxWindowDoesNotFollowSelectedWindow() async {
        var space = Space(name: "tmux", directory: "/unused")
        space.structure([TerminalTab(directory: "/first"), TerminalTab(directory: "/second")], selected: 1)
        XCTAssertEqual(SpaceBranchSource.firstTab(in: space, runtime: TerminalRuntime())?.key.directory, "/first")
    }

    func testConcurrentSpacesAllReceiveBranches() async throws {
        let root = try fixture(), reader = SpaceBranchReader()
        var sources: [SpaceBranchSource] = []
        for index in 0..<12 {
            let directory = root.appendingPathComponent(String(index))
            try write("ref: refs/heads/topic-\(index)\n", to: directory.appendingPathComponent(".git/HEAD"))
            sources.append(.init(key: .init(directory: directory.path, connection: nil)))
        }
        let results = await withTaskGroup(of: String?.self, returning: [String].self) { group in
            for source in sources { group.addTask { await reader.branch(source) } }
            var values: [String] = []
            for await value in group { if let value { values.append(value) } }
            return values
        }
        XCTAssertEqual(Set(results), Set((0..<12).map { "topic-\($0)" }))
    }

    func testEachReadThatEndsStartsOneWaitingSpace() async throws {
        // 4 reads run at once and 8 spaces wait. Whichever read ends, its slot goes to the next waiting space: exactly one
        // read starts per read that ends, and no slot sits idle while a space waits.
        final class Reads: @unchecked Sendable {
            let lock = NSLock(); var running: [String: CheckedContinuation<String?, Never>] = [:]; var started = 0
        }
        let reads = Reads()
        let reader = SpaceBranchReader(read: { source in
            await withCheckedContinuation { continuation in
                reads.lock.withLock { reads.running[source.key.directory] = continuation; reads.started += 1 }
            }
        })
        let spaces = (0..<12).map { SpaceBranchSource(key: .init(directory: "/space-\($0)", connection: nil)) }
        let results = Task {
            await withTaskGroup(of: String?.self, returning: [String].self) { group in
                for space in spaces { group.addTask { await reader.branch(space) } }
                var values: [String] = []
                for await value in group { if let value { values.append(value) } }
                return values
            }
        }
        func running() -> [String] { reads.lock.withLock { reads.running.keys.sorted() } }
        try await TestSupport.eventually { running().count == 4 }
        var started: [Int] = []
        for ended in 1...12 {
            let last = try XCTUnwrap(running().last)
            reads.lock.withLock { reads.running.removeValue(forKey: last) }?.resume(returning: "topic")
            try await TestSupport.eventually { running().count == min(4, 12 - ended) }
            started.append(reads.lock.withLock { reads.started })
        }
        XCTAssertEqual(started, [5, 6, 7, 8, 9, 10, 11, 12, 12, 12, 12, 12])
        let values = await results.value
        XCTAssertEqual(values, Array(repeating: "topic", count: 12))
    }

    func testSidebarModesRefreshAndClearUnavailableBranches() async throws {
        try DesktopTestSupport.requireUnlocked()
        let root = try fixture(), head = root.appendingPathComponent(".git/HEAD")
        try write("ref: refs/heads/feature/sidebar\n", to: head)
        let controller = AppDelegate(), workspace = controller.workspace
        controller.settings.values = Preferences()
        controller.settings.values.largeSidebarItems = false
        controller.settings.values.showGitBranches = true
        workspace.defaultDirectory = root.path
        workspace.newLocalSpace()
        workspace.renameSpace(workspace.spaces[0].id, to: "nightly")
        workspace.newTab()
        let second = try XCTUnwrap(workspace.activeTab)
        workspace.updateTab(second.id, directory: "/")
        let window = MainWindow(contentRect: NSRect(x: 0, y: 0, width: 300, height: 360),
                                styleMask: [.titled], backing: .buffered, defer: false)
        window.isReleasedWhenClosed = false
        window.contentView = NSHostingView(rootView: SpaceSidebar(workspace: workspace,
            settings: controller.settings, controller: controller))
        window.makeKeyAndOrderFront(nil)
        defer { AppReplay.retire { window.orderOut(nil); window.contentView = nil } }
        func tooltip() -> SpaceHoverDetails? {
            guard let root = window.contentView else { return nil }
            return PresentationTestSupport.views(of: ReorderTrackingView.self, in: root)
                .first { $0.configuration.item == .space(workspace.spaces[0].id) }?.configuration.spaceHover
        }
        func hasBranch(_ name: String) async -> Bool {
            (try? await PresentationTestSupport.capture(window).text().contains(name)) == true
        }
        try await TestSupport.eventually { await hasBranch("feature/sidebar") }
        try await TestSupport.eventually {
            tooltip()?.tabCount == "2 tabs"
        }
        _ = try await PresentationTestSupport.capture(window, named: "space-branch-inline-small")
        try write("ref: refs/heads/switched\n", to: head); TerminalRuntime.shared.files.shellPrompted(second.id) // The branch is read again at a prompt.
        try await TestSupport.eventually {
            guard await hasBranch("switched") else { return false }
            return await !hasBranch("feature/sidebar")
        }
        controller.settings.values.showGitBranches = false
        try await TestSupport.eventually { await !hasBranch("switched") }
        XCTAssertEqual(tooltip()?.summary.contains("switched"), false, "The hover leaves branches to the sidebar")
        _ = try await PresentationTestSupport.capture(window, named: "space-branch-hidden-small")
        controller.settings.values.showGitBranches = true
        try await TestSupport.eventually { await hasBranch("switched") }
        // Large flat tiles: the branch follows the name.
        controller.settings.values.largeSidebarItems = true
        try await TestSupport.eventually { await hasBranch("switched") }
        _ = try await PresentationTestSupport.capture(window, named: "space-tile-large")
        // Large Tree tiles: status, name and branch, with the shortcut on the right.
        controller.settings.values.spaceOrder = .tree
        try await TestSupport.eventually { await hasBranch("switched") }
        _ = try await PresentationTestSupport.capture(window, named: "space-tile-tree-large")
        controller.settings.values.spaceOrder = .flat
        controller.settings.values.largeSidebarItems = false
        try await TestSupport.eventually { await hasBranch("switched") }
        func nameFrame() async throws -> CGRect {
            let labels = try await PresentationTestSupport.capture(window).recognizedText()
            return try XCTUnwrap(labels.first { $0.topCandidates(1).first?.string.contains("nightly") == true }).boundingBox
        }
        var positions: [Bool: CGRect] = [:]
        for large in [false, true] {
            controller.settings.values.largeSidebarItems = large
            try await Task.sleep(for: .milliseconds(100))
            positions[large] = try await nameFrame()
        }
        try write(String(repeating: "a", count: 40), to: head); TerminalRuntime.shared.files.shellPrompted(second.id) // The branch is read again at a prompt.
        try await TestSupport.eventually { await !hasBranch("switched") }
        for large in [false, true] {
            controller.settings.values.largeSidebarItems = large
            try await Task.sleep(for: .milliseconds(100))
            let frame = try await nameFrame()
            XCTAssertEqual(frame.midY, try XCTUnwrap(positions[large]).midY,
                           accuracy: 1.5 / 360, "The first row must stay put when the branch disappears")
            _ = try await PresentationTestSupport.capture(window, named: large ? "space-no-branch-large" : "space-no-branch")
        }
    }

    func testSidebarSizeSetsRowHeightAndPersists() throws {
        XCTAssertTrue(try JSONDecoder().decode(Preferences.self, from: Data("{}".utf8)).largeSidebarItems)
        let file = try fixture().appendingPathComponent("settings.json")
        let store = SettingsStore(file: file)
        for large in [false, true] {
            let data = Data("{\"sidebarStyle\":\"\(large ? "icons" : "compact")\",\"fontSize\":16}".utf8)
            let preferences = try JSONDecoder().decode(Preferences.self, from: data)
            XCTAssertEqual(preferences.fontSize, 16)
            XCTAssertEqual(preferences.sidebarRowHeight, large ? 36 : 24, "Icons and compact have their own row heights")
            try store.save(preferences)
            XCTAssertEqual(SettingsStore(file: file).values.largeSidebarItems, large)
        }
    }
}

// At the end of the file: replays mark test steps by source line, so lines added above a recorded step stall it.
extension SpaceBranchTests {
    func testBranchPollIsOneRuleForLocalAndRemoteSpaces() {
        XCTAssertEqual(SpaceBranchObserver.interval(shown: true), .seconds(10), "active, a window in view")
        XCTAssertEqual(SpaceBranchObserver.interval(shown: false), .seconds(60), "inactive or every window covered")
    }

    func testFinishedCommandEndsOnlyItsRowsWaitAndReadsPastTheCache() async throws {
        let prompts = SpaceBranchPrompts(), mine = System.uuid(), other = System.uuid()
        let elapsed = try await prompts.nap(for: [mine], .milliseconds(10))
        XCTAssertFalse(elapsed, "A wait that runs out was not woken")
        let waiting = Task { try await prompts.nap(for: [mine, System.uuid()], .seconds(3600)) }
        try await TestSupport.pause(for: .milliseconds(50))
        prompts.prompted(other)
        try await TestSupport.pause(for: .milliseconds(100))
        prompts.prompted(mine)
        let woken = try await waiting.value
        XCTAssertTrue(woken)
        // The engine's finished command reaches the shared prompts through the files coordinator.
        let shared = Task { try await SpaceBranchPrompts.shared.nap(for: [mine], .seconds(3600)) }
        try await TestSupport.pause(for: .milliseconds(50))
        TerminalRuntime.shared.files.shellPrompted(mine)
        let sharedWoken = try await shared.value
        XCTAssertTrue(sharedWoken)
        // The read after it asks again even within the 2 s cache; a plain poll keeps using the cache.
        final class Count: @unchecked Sendable { let lock = NSLock(); var reads = 0 }
        let count = Count()
        let reader = SpaceBranchReader(read: { _ in count.lock.withLock { count.reads += 1 }; return "topic" })
        let source = SpaceBranchSource(key: .init(directory: "/prompted-space", connection: nil))
        _ = await reader.branch(source)
        _ = await reader.branch(source)
        XCTAssertEqual(count.lock.withLock { count.reads }, 1)
        _ = await reader.branch(source, fresh: true)
        XCTAssertEqual(count.lock.withLock { count.reads }, 2)
    }

    /// A `git checkout` in a tab shows at its prompt, long before the 10 s poll; without a prompt it waits for the poll.
    func testSidebarBranchFollowsAFinishedCommandBetweenPolls() async throws {
        try DesktopTestSupport.requireUnlocked()
        let root = try fixture(), head = root.appendingPathComponent(".git/HEAD")
        try write("ref: refs/heads/before-checkout\n", to: head)
        let controller = AppDelegate(), workspace = controller.workspace
        controller.settings.values = Preferences()
        controller.settings.values.largeSidebarItems = false
        controller.settings.values.showGitBranches = true
        workspace.defaultDirectory = root.path
        workspace.newLocalSpace()
        workspace.renameSpace(workspace.spaces[0].id, to: "checkout")
        let tab = try XCTUnwrap(workspace.activeTab)
        workspace.newTab()
        workspace.updateTab(try XCTUnwrap(workspace.activeTab).id, directory: "/")
        let window = MainWindow(contentRect: NSRect(x: 0, y: 0, width: 300, height: 360),
                                styleMask: [.titled], backing: .buffered, defer: false)
        window.isReleasedWhenClosed = false
        window.contentView = NSHostingView(rootView: SpaceSidebar(workspace: workspace,
            settings: controller.settings, controller: controller))
        NSApp.activate(ignoringOtherApps: true)
        window.makeKeyAndOrderFront(nil)
        defer { window.orderOut(nil); window.contentView = nil }
        func hasBranch(_ name: String) async -> Bool {
            (try? await PresentationTestSupport.capture(window).text().contains(name)) == true
        }
        try await TestSupport.eventually(timeout: .seconds(15)) { await hasBranch("before-checkout") } // OCR: seconds per read on a loaded VM
        try await TestSupport.pause(for: .seconds(1))
        try write("ref: refs/heads/after-checkout\n", to: head)
        try await TestSupport.pause(for: .seconds(3))
        let polled = await hasBranch("after-checkout")
        XCTAssertFalse(polled, "Branches are read every 10 s, not every 2 s")
        TerminalRuntime.shared.files.shellPrompted(tab.id)
        try await TestSupport.eventually(timeout: .seconds(3)) { await hasBranch("after-checkout") }
    }
}
