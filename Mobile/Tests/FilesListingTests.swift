import DispatchCore
import DispatchLink
import SwiftUI
import UIKit
import XCTest
@testable import DispatchMobile

/// Files mode's listing (H1, docs/ios.md Files): the tab's folder through the helper's `files.list`, sorting, hidden
/// files, git's letters from `files.git status`, following the tab's folder, the breadcrumb's root, item counts, the
/// name search, and the rows as VoiceOver reads them.
@MainActor
final class FilesListingTests: RecordedCase {
    func testHelperErrorsMap() async throws {
        let at = try await folders()
        let browser = browser(try await source())
        browser.follow(directory: at.root + "/gone", repository: nil, home: at.home)
        await browser.load()
        XCTAssertEqual(browser.current?.error, .notFound(at.root + "/gone"))
        XCTAssertEqual(FilesSourceError(HelperFailure(code: "permission_denied", message: ""), path: "/x", host: "mba2"),
                       .permissionDenied("/x"))
        XCTAssertEqual(FilesSourceError(LinkError.malformed, path: "/x", host: "mba2"), .offline("mba2"))
        XCTAssertEqual(FilesSourceError(HelperFailure(code: "unsupported", message: "No"), path: "/x", host: "mba2"),
                       .unsupported("No"))
    }

    static let ref = TabRef(host: UUID(uuidString: "00000000-0000-0000-0000-00000000F11E")!, key: "herdr:web:1")
    /// The fixture's ages are minutes before this (scripts/files_fixture.py NOW).
    nonisolated static let now = Date(timeIntervalSince1970: 1_800_000_000)

    /// The live fixture's folders (scripts/files_fixture.py): `web` (upstream's tree of the web app, its git status),
    /// `empty`, and `folders` for the bounds. `home` is the login's.
    private struct Folders { let root: String, files: String, home: String }
    private func folders() async throws -> Folders {
        let work = try await TestSupport.work()
        return Folders(root: work + "/files/web", files: work + "/files", home: URL(fileURLWithPath: work).deletingLastPathComponent().path)
    }

    /// The fixture's host through the helper's files part, as the tab reads it.
    private func source() async throws -> HelperMobileFilesSource {
        HelperMobileFilesSource(route: try await TestSupport.open().route, host: "mba2")
    }

    private func browser(_ source: (any MobileFilesSource)?, preferences: FilesPreferences = FilesPreferences(),
                         clock: @escaping @MainActor () -> Date = { FilesListingTests.now }) -> FilesBrowser {
        FilesBrowser(tab: Self.ref, host: "mba2", preferences: preferences, pause: { _ in }, clock: clock) { source }
    }

    // MARK: Listing

    /// The tab's folder lists through `files.list` (hidden names left out), folders first, then by name.











    /// Sort by name, date (newest first) or size (largest first), folders first in each.
    func testSortByNameDateAndSize() {
        func file(_ name: String, _ size: UInt64, _ minutes: Double) -> FileEntry {
            FileEntry(name: name, kind: .file, size: size, modified: Self.now.addingTimeInterval(-minutes * 60), targetKind: nil)
        }
        let folder = FileEntry(name: "zeta", kind: .directory, size: 0, modified: Self.now.addingTimeInterval(-99_999), targetKind: nil)
        let entries = [file("b.ts", 10, 5), file("A.ts", 300, 60), folder, file("c10.ts", 20, 1), file("c9.ts", 20, 2)]
        XCTAssertEqual(FilesBrowser.sorted(entries, by: .name).map(\.name), ["zeta", "A.ts", "b.ts", "c9.ts", "c10.ts"])
        XCTAssertEqual(FilesBrowser.sorted(entries, by: .modified).map(\.name), ["zeta", "c10.ts", "c9.ts", "b.ts", "A.ts"])
        XCTAssertEqual(FilesBrowser.sorted(entries, by: .size).map(\.name), ["zeta", "A.ts", "c9.ts", "c10.ts", "b.ts"],
                       "Equal sizes by name, numbers as numbers")
        // The other way of each, folders still first, ties still by name A to Z.
        XCTAssertEqual(FilesBrowser.sorted(entries, by: .name, ascending: false).map(\.name), ["zeta", "c10.ts", "c9.ts", "b.ts", "A.ts"])
        XCTAssertEqual(FilesBrowser.sorted(entries, by: .modified, ascending: true).map(\.name), ["zeta", "A.ts", "b.ts", "c9.ts", "c10.ts"])
        XCTAssertEqual(FilesBrowser.sorted(entries, by: .size, ascending: true).map(\.name), ["zeta", "b.ts", "c9.ts", "c10.ts", "A.ts"])
    }

    /// Another sort starts at its usual way (names A to Z, newest first, largest first); its way is the user's after.
    @MainActor func testAnotherSortStartsAtItsUsualWay() {
        let preferences = FilesPreferences()
        let browser = FilesBrowser(tab: Self.ref, host: "mba2", preferences: preferences) { nil }
        XCTAssertEqual(browser.sort, .name)
        XCTAssertTrue(browser.ascending, "A to Z")
        browser.ascending = false
        browser.sort = .name
        XCTAssertFalse(browser.ascending, "the same sort keeps its way")
        browser.sort = .modified
        XCTAssertFalse(browser.ascending, "newest first")
        browser.sort = .size
        XCTAssertFalse(browser.ascending, "largest first")
        browser.sort = .name
        XCTAssertTrue(browser.ascending, "A to Z again")
        XCTAssertEqual(FilesSort.modified.ways.descending, "Newest first")
    }

    /// Show hidden files lists again with `hidden`, kept apart from the listing without; the choice is every tab's.
















    // MARK: Git

    /// `files.git status` in the repository's root gives the rows their letters: modified, added, untracked as ?, a
    /// conflict as U; clean and ignored files none.
    func testGitStatusMarksTheRows() async throws {
        let at = try await folders()
        let browser = browser(try await source())
        browser.follow(directory: at.root + "/src", repository: at.root, home: at.home)
        await browser.load()
        try await TestSupport.eventually { browser.marks != nil }
        let marks = Dictionary(uniqueKeysWithValues: browser.rows.map { ($0.name, browser.mark($0) ?? "") })
        XCTAssertEqual(marks, ["main.tsx": "M", "theme.ts": "A", "app.tsx": "U", "components": "?"])
        browser.follow(directory: at.files + "/folders", repository: nil, home: at.home)
        XCTAssertNil(browser.marks, "Outside a repository no letters")
    }

    // MARK: Following the tab

    /// A cd in the tab moves the listing; the user's own navigation stays until the tab's folder changes; the root is the
    /// repository's, else the home folder (`~`), else "/".
    func testTheListingFollowsTheTabsFolder() async throws {
        let (root, home) = ("/Users/sam/src/web", "/Users/sam")
        let browser = browser(nil)
        browser.follow(directory: root, repository: nil, home: home)
        XCTAssertEqual(browser.crumbs.map(\.title), ["~", "src", "web"], "Before the repository is known: from home")
        browser.follow(directory: root, repository: root, home: home)
        XCTAssertEqual(browser.crumbs.map(\.title), ["web"], "The root arrives: the breadcrumb starts at the repository")
        browser.open(root + "/src/components")
        XCTAssertEqual(browser.crumbs.map(\.title), ["web", "src", "components"])
        browser.follow(directory: root, repository: root, home: home)
        XCTAssertEqual(browser.folder, root + "/src/components", "The same folder again: the user's stays")
        browser.open(root + "/src")
        XCTAssertEqual(browser.folder, root + "/src", "A crumb opens its folder")
        browser.follow(directory: root + "/docs", repository: root, home: home)
        XCTAssertEqual(browser.folder, root + "/docs", "A cd moves the listing")
        browser.follow(directory: "/etc/nginx", repository: nil, home: home)
        XCTAssertEqual(browser.crumbs.map(\.title), ["/", "etc", "nginx"])
        XCTAssertEqual(FilesBrowser.crumbs(folder: root + "/src", repository: root, home: home).map(\.path),
                       [root, root + "/src"], "The bar's first frame has the same crumbs")
    }

    // MARK: Counts and search

    /// A folder row's count is its own listing, read when the row shows and kept for when it opens.
    func testFolderCountsListTheFolderOnce() async throws {
        let at = try await folders()
        let browser = browser(try await source())
        browser.follow(directory: at.root + "/src", repository: at.root, home: at.home)
        await browser.load()
        XCTAssertNil(browser.count(at.root + "/src/components"))
        browser.needCount(at.root + "/src/components")
        browser.needCount(at.root + "/src/components")
        XCTAssertEqual(browser.countsPending, 1, "the same folder is read once")
        try await TestSupport.eventually { browser.count(at.root + "/src/components") != nil }
        XCTAssertEqual(browser.count(at.root + "/src/components")?.count, 2)
        browser.open(at.root + "/src/components")
        XCTAssertEqual(browser.rows.map(\.name), ["Sidebar.tsx", "ThemeToggle.tsx"], "Opening shows the counted listing at once")
        XCTAssertEqual(FilesText.items(1), "1 item")
        XCTAssertEqual(FilesText.items(10_000, truncated: true), "10,000+ items")
        XCTAssertEqual(FilesText.footer(3, truncated: false), "3 items")
        XCTAssertEqual(FilesText.footer(100_000, truncated: true), "The first 100,000 items · the folder holds more")
    }

    /// The search filters the folder's rows by name, then walks below it (never into node_modules) for more.




















    // MARK: Failures

    // MARK: Words and view

    func testListingsAreBounded() async throws {
        let at = try await folders()
        let browser = browser(try await source())
        for index in 0..<(FilesBrowser.listingLimit + 12) {
            browser.open(at.files + "/folders/f/\(index)")
            await browser.load()
        }
        XCTAssertLessThanOrEqual(browser.listings.count, FilesBrowser.listingLimit)
        XCTAssertNotNil(browser.current?.listing, "The shown folder's stays")
    }

    func testSearchIsDebouncedAndStopsAfterItsFolders() async throws {
        let at = try await folders(), source = try await source()
        final class Pauses: @unchecked Sendable { var asked: [Duration] = [] }
        let pauses = Pauses()
        let before = AppHelper.asked.withLock { $0.count }
        let browser = FilesBrowser(tab: Self.ref, host: "mba2", pause: { pauses.asked.append($0) }, clock: { Self.now }) { source }
        browser.follow(directory: at.files + "/folders/deep", repository: nil, home: nil)
        browser.searching = true
        browser.query = "nothing-matches"
        try await TestSupport.eventually(timeout: .seconds(20)) { !browser.walking }
        XCTAssertEqual(pauses.asked, [FilesBrowser.debounce])
        XCTAssertEqual(browser.walkBound, .folders(FilesBrowser.walkLimit))
        let listed = AppHelper.asked.withLock { Array($0.dropFirst(before)) }.filter {
            if case .files(.open) = $0.command { return true }
            return false
        }
        XCTAssertLessThanOrEqual(listed.count, FilesBrowser.walkLimit)
        XCTAssertEqual(FilesListingView.bound(.folders(400)), "Stopped after 400 folders.")
    }

    func testSearchStopsAtItsDepthAndTime() async throws {
        let at = try await folders(), source = try await source()
        let deep = browser(source)
        deep.follow(directory: at.files + "/folders/chain", repository: nil, home: nil)
        deep.searching = true
        deep.query = "zzz"
        try await TestSupport.eventually { !deep.walking }
        XCTAssertEqual(deep.walkBound, .folders(FilesBrowser.depthLimit + 1))
        final class Clock { var now = FilesListingTests.now }
        let clock = Clock()
        let slow = browser(source) {
            clock.now = clock.now.addingTimeInterval(1)
            return clock.now
        }
        slow.follow(directory: at.files + "/folders/wide", repository: nil, home: nil)
        slow.searching = true
        slow.query = "zzz"
        try await TestSupport.eventually { !slow.walking }
        guard case .folders(let looked)? = slow.walkBound else { return XCTFail("\(String(describing: slow.walkBound))") }
        XCTAssertLessThan(looked, 12, "About ten seconds of a clock moving a second a look")
    }

    func testReconnectingReadsAListingFirstAskedOffline() async throws {
        let at = try await folders(), source = try await source()
        let before = AppHelper.asked.withLock { $0.count }
        var connected = false
        let browser = FilesBrowser(tab: Self.ref, host: "mba2", pause: { _ in }) { connected ? source : nil }
        browser.follow(directory: at.root + "/src", repository: at.root, home: at.home)
        await browser.load()
        XCTAssertEqual(browser.current?.error, .offline("mba2"))
        connected = true
        await browser.reconnected()
        XCTAssertEqual(browser.rows.count, 4)
        try await TestSupport.eventually {
            AppHelper.asked.withLock { Array($0.dropFirst(before)) }.contains {
                if case .git(.open) = $0.command { return true }
                return false
            }
        }
    }

    func testAFolderDeletedShowsGone() async throws {
        let at = try await folders()
        let root = at.files + "/deleted-" + System.uuid().uuidString
        TestSupport.temporary(root)
        let folder = root + "/w"
        _ = try await AppReplay.call("test.listing.folder", folder) {
            try FileManager.default.createDirectory(atPath: folder, withIntermediateDirectories: true)
            try Data("a".utf8).write(to: URL(fileURLWithPath: folder + "/a"))
            return AppReplay.Nothing()
        }
        let browser = browser(try await source())
        browser.follow(directory: folder, repository: nil, home: nil)
        await browser.load()
        XCTAssertEqual(browser.rows.count, 1)
        _ = try await AppReplay.call("test.listing.remove", folder) {
            try FileManager.default.removeItem(atPath: folder)
            return AppReplay.Nothing()
        }
        await browser.load(force: true)
        XCTAssertNil(browser.current?.listing)
        XCTAssertEqual(browser.current?.error, .notFound(folder))
    }

    func testOfflineKeepsTheLastListing() async throws {
        let at = try await folders(), source = try await source()
        let before = AppHelper.asked.withLock { $0.count }
        var connected = true
        let browser = FilesBrowser(tab: Self.ref, host: "mba2") { connected ? source : nil }
        browser.follow(directory: at.root + "/src", repository: nil, home: at.home)
        await browser.load()
        connected = false
        await browser.load(force: true)
        XCTAssertEqual(browser.rows.count, 4, "The last listing stays")
        browser.open(at.root + "/docs")
        await browser.load()
        XCTAssertEqual(browser.current?.error, .offline("mba2"))
        let listed = AppHelper.asked.withLock { Array($0.dropFirst(before)) }.filter {
            if case .files(.open) = $0.command { return true }
            return false
        }
        XCTAssertEqual(listed.count, 1)
    }

    func testAgesAndDetails() {
        XCTAssertEqual(FilesText.age(Self.now.addingTimeInterval(-30), now: Self.now), "now")
        XCTAssertEqual(FilesText.age(Self.now.addingTimeInterval(-25 * 60), now: Self.now), "25m")
        XCTAssertEqual(FilesText.age(Self.now.addingTimeInterval(-2 * 86_400), now: Self.now), "2d")
        XCTAssertEqual(FilesText.age(Self.now.addingTimeInterval(-21 * 86_400), now: Self.now), "3w")
        XCTAssertEqual(FilesText.age(Self.now.addingTimeInterval(-400 * 86_400), now: Self.now), "1y")
        XCTAssertEqual(FilesText.ago(Self.now.addingTimeInterval(-25 * 60), now: Self.now), "25m ago")
        let file = FileEntry(name: "theme.ts", kind: .file, size: 1_800, modified: Self.now.addingTimeInterval(-25 * 60), targetKind: nil)
        XCTAssertEqual(FilesText.detail(file, count: nil, now: Self.now), "1.8 KB · 25m")
        let folder = FileEntry(name: "hooks", kind: .directory, size: 0, modified: Self.now.addingTimeInterval(-25 * 60), targetKind: nil)
        XCTAssertEqual(FilesText.detail(folder, count: (2, false), now: Self.now), "2 items · 25m")
        XCTAssertEqual(FilesText.detail(folder, count: nil, now: Self.now), "25m", "The age alone until the count is read")
        XCTAssertEqual(FilesText.symbol(file), "doc.text")
        XCTAssertEqual(FilesText.symbol(folder), "folder.fill")
        XCTAssertEqual(FilesText.symbol(name: "README.md"), "doc.richtext")
    }

    /// The rows read as name, kind, detail and git's letter; the footer counts them; a folder's tap opens it in place.
    func testTheListingReadsByRow() async throws {
        AccessibilityLabelTests.enableAccessibility()
        let at = try await folders()
        let browser = browser(try await source())
        browser.follow(directory: at.root + "/src", repository: at.root, home: at.home)
        await browser.load()
        try await TestSupport.eventually { browser.marks != nil }
        var opened: [String] = []
        let (window, host) = try show(FilesListingView(browser: browser, tint: .blue) { path, _ in opened.append(path) })
        defer { window.isHidden = true }
        var labels: [String] = []
        try await TestSupport.eventually {
            labels = accessibilityElements(host.view).compactMap(\.accessibilityLabel)
            return labels.contains { $0.hasPrefix("theme.ts") }
        }
        XCTAssertTrue(labels.contains { $0.hasPrefix("theme.ts, 1.8 KB · ") && $0.hasSuffix(", Added") }, "\(labels)")
        XCTAssertTrue(labels.contains { $0.hasPrefix("components, folder") }, "\(labels)")
        XCTAssertTrue(labels.contains("4 items"), "\(labels)")
        try tap(labels.first { $0.hasPrefix("theme.ts") }!, in: host.view)
        XCTAssertEqual(opened, [at.root + "/src/theme.ts"])
        try tap(labels.first { $0.hasPrefix("components") }!, in: host.view)
        XCTAssertEqual(browser.folder, at.root + "/src/components")
        try await TestSupport.eventually {
            accessibilityElements(host.view).contains { $0.accessibilityLabel?.hasPrefix("Sidebar.tsx") == true }
        }
    }

    /// An empty folder says so and offers the hidden files it may hold.
    func testAnEmptyFolderOffersHiddenFiles() async throws {
        AccessibilityLabelTests.enableAccessibility()
        let at = try await folders()
        let browser = browser(try await source())
        browser.follow(directory: at.files + "/empty", repository: nil, home: at.home)
        await browser.load()
        let (window, host) = try show(FilesListingView(browser: browser, tint: .blue) { _, _ in })
        defer { window.isHidden = true }
        try await TestSupport.eventually { accessibilityElements(host.view).contains { $0.accessibilityLabel == "This folder is empty" } }
        try tap("Show hidden files", in: host.view)
        XCTAssertTrue(browser.showsHidden)
        // The tap starts a listing in the view's task; finish it before restoring the preference and closing its host.
        try await TestSupport.eventually { browser.current?.listing != nil && browser.current?.loading == false }
        browser.showsHidden = false
    }

    // MARK: Helpers

    private func show(_ view: some View, size: CGSize = CGSize(width: 402, height: 700)) throws -> (UIWindow, UIViewController) {
        let scene = try XCTUnwrap(TestSupport.windowScene())
        let window = UIWindow(windowScene: scene)
        window.frame = CGRect(origin: .zero, size: size)
        let host = UIHostingController(rootView: view)
        window.rootViewController = host
        window.isHidden = false
        return (window, host)
    }

    private func accessibilityElements(_ view: UIView) -> [NSObject] {
        var found: [NSObject] = []
        func walk(_ element: NSObject) {
            if element.isAccessibilityElement { found.append(element) }
            for child in (element.accessibilityElements as? [NSObject]) ?? [] { walk(child) }
            if let view = element as? UIView { for sub in view.subviews { walk(sub) } }
        }
        walk(view)
        return found
    }

    private func tap(_ label: String, in view: UIView) throws {
        let element = try XCTUnwrap(accessibilityElements(view).first { $0.accessibilityLabel == label }, "no \(label)")
        XCTAssertTrue(element.accessibilityActivate(), "\(label) did not activate")
    }
}

extension FilesListingTests {
    func testHiddenFilesListAgainForEveryTab() async throws {
        let at = try await folders()
        let preferences = FilesPreferences()
        let source = ListingObserver(try await source())
        let browser = browser(source, preferences: preferences)
        browser.follow(directory: at.root, repository: at.root, home: at.home)
        await browser.load()
        XCTAssertFalse(browser.rows.contains { $0.name == ".env" })
        browser.showsHidden = true
        await browser.load()
        XCTAssertEqual(source.calls.last?.hidden, true)
        XCTAssertTrue(browser.rows.contains { $0.name == ".env" })
        let other = FilesBrowser(tab: TabRef(host: Self.ref.host, key: "herdr:web:2"), host: "mba2", preferences: preferences) { nil }
        XCTAssertTrue(other.showsHidden, "One choice for every tab")
        browser.showsHidden = false
        XCTAssertFalse(browser.rows.contains { $0.name == ".env" }, "The listing without hidden names is kept")
    }
}

extension FilesListingTests {
    func testSearchFiltersThenWalksBelow() async throws {
        let at = try await folders()
        let source = ListingObserver(try await source())
        let browser = browser(source)
        browser.follow(directory: at.root, repository: at.root, home: at.home)
        await browser.load()
        browser.searching = true
        browser.query = "them"
        XCTAssertTrue(browser.rows.isEmpty, "Nothing named so in the root itself")
        try await TestSupport.eventually { !browser.walking }
        // node_modules holds theme-lib: never walked, it is no hit.
        XCTAssertEqual(Set(browser.hits.map(\.path)), [at.root + "/src/theme.ts", at.root + "/src/components/ThemeToggle.tsx",
                                                       at.root + "/docs/theming.md"])
        XCTAssertEqual(browser.hits.first { $0.entry.name == "ThemeToggle.tsx" }?.folder, "src/components")
        XCTAssertFalse(source.calls.contains { $0.path.contains("node_modules") })
        browser.query = "READ"
        XCTAssertEqual(browser.rows.map(\.name), ["README.md"], "Any case")
        browser.endSearch()
        XCTAssertTrue(browser.hits.isEmpty)
        XCTAssertEqual(browser.rows.count, 4)
    }
}

extension FilesListingTests {
    /// A search from the host's root never walks into the pseudo-filesystems and other volumes; showing hidden files
    /// starts it again with them (upstream testSearchSkipsPseudoFilesystemsAndRestartsOnHidden, on the fixture Mac's own
    /// root, the walk ended after its first folders: what is skipped is decided as the root's entries are read).
    func testSearchSkipsPseudoFilesystemsAndRestartsOnHidden() async throws {
        let source = ListingObserver(try await source())
        let browser = browser(source)
        browser.follow(directory: "/", repository: nil, home: nil)
        browser.searching = true
        browser.query = "dispatch-no-such-name"
        try await TestSupport.eventually(timeout: .seconds(10)) { source.calls.filter { $0.path != "/" }.count >= 8 || !browser.walking }
        let listed = Set(source.calls.map(\.path))
        XCTAssertTrue(listed.isDisjoint(with: FilesBrowser.pseudo), "\(listed.sorted())")
        XCTAssertTrue(source.calls.allSatisfy { !$0.hidden })
        browser.showsHidden = true
        try await TestSupport.eventually(timeout: .seconds(10)) { source.calls.contains { $0.hidden } }
        browser.endSearch()
        XCTAssertTrue(Set(source.calls.map(\.path)).isDisjoint(with: FilesBrowser.pseudo))
        browser.showsHidden = false
    }
}

extension FilesListingTests {
    func testTheTabsFolderListsFoldersFirst() async throws {
        let at = try await folders()
        let source = ListingObserver(try await source())
        let browser = browser(source)
        browser.follow(directory: at.root + "/src", repository: at.root, home: at.home)
        await browser.load()
        let list = try XCTUnwrap(source.calls.first)
        XCTAssertEqual(list.path, at.root + "/src")
        XCTAssertEqual(list.hidden, false)
        XCTAssertEqual(browser.rows.map(\.name), ["components", "app.tsx", "main.tsx", "theme.ts"])
        XCTAssertEqual(browser.rows.last?.size, 1_800)
        XCTAssertEqual(browser.crumbs.map(\.title), ["web", "src"], "The repository's root is the first crumb")
    }
}

/// Records source requests and delegates every operation to the actual helper.
import DispatchWire

private final class ListingObserver: MobileFilesSource, @unchecked Sendable {
    struct Call { let path: String; let hidden: Bool }
    private let source: HelperMobileFilesSource
    private let lock = NSLock()
    private var recorded: [Call] = []
    var calls: [Call] { lock.withLock { recorded } }
    var route: UInt64? { source.route }
    var hostLabel: String? { source.hostLabel }
    init(_ source: HelperMobileFilesSource) { self.source = source }
    func list(_ path: String, hidden: Bool) async throws -> FileListing {
        lock.withLock { recorded.append(Call(path: path, hidden: hidden)) }
        return try await source.list(path, hidden: hidden)
    }
    func read(_ path: String, offset: UInt64, length: UInt64?, revision: FileRevision?) async throws -> (data: Data, revision: FileRevision) {
        try await source.read(path, offset: offset, length: length, revision: revision)
    }
}

extension FilesListingTests {
    func testGitIsAskedWhenTheConnectionComesAndSaysWhenCut() async throws {
        addTeardownBlock { try await TestSupport.ask("git-cut", text: "clear") }
        try await TestSupport.ask("git-cut", text: "make")
        let root = try await TestSupport.work() + "/files/truncated-status"
        let route = try await TestSupport.open().route
        let source = HelperMobileFilesSource(route: route, host: "mba2")
        let requests = { AppHelper.asked.withLock { $0.filter { ask in
            if case .git(.open(let request)) = ask.command, case .status = request.key.item {
                return ask.route == route && String(decoding: request.key.root, as: UTF8.self) == root
            }
            return false
        }.count } }
        var connected = false
        let browser = FilesBrowser(tab: Self.ref, host: "mba2", pause: { _ in }) { connected ? source : nil }
        browser.follow(directory: root, repository: root, home: nil)
        XCTAssertEqual(requests(), 0)
        connected = true
        browser.follow(directory: root, repository: root, home: nil)
        try await TestSupport.eventually(timeout: .seconds(30)) { browser.marks != nil }
        XCTAssertEqual(requests(), 1)
        XCTAssertTrue(browser.marksTruncated)
    }
}

extension FilesListingTests {
    func testCountsAreBoundedCancelledAndRememberFailures() async throws {
        let at = try await folders(), source = try await source()
        let before = AppHelper.asked.withLock { $0.count }
        addTeardownBlock { try await TestSupport.ask("fixture-helper", text: "resume") }
        try await TestSupport.ask("fixture-helper", text: "pause")
        let browser = browser(source)
        for index in 0..<40 { browser.needCount(at.files + "/folders/f/\(index)") }
        XCTAssertEqual(browser.countsPending, FilesBrowser.countConcurrency + FilesBrowser.countQueueLimit)
        func listings() -> [(object: UInt32, path: String)] {
            AppHelper.asked.withLock { asks in asks.dropFirst(before).compactMap { ask -> (object: UInt32, path: String)? in
                guard case .files(.open(let params)) = ask.command else { return nil }
                return (params.object, String(decoding: params.path, as: UTF8.self))
            } }
        }
        try await TestSupport.eventually { listings().count == FilesBrowser.countConcurrency }
        let first = try XCTUnwrap(listings().first)
        browser.dropCount(first.path)
        try await TestSupport.eventually {
            AppHelper.asked.withLock { asks in asks.dropFirst(before).contains {
                guard case .files(.close(let params)) = $0.command else { return false }
                return params.object == first.object
            } }
        }
        browser.cancelCounts()
        XCTAssertEqual(browser.countsPending, 0)
        try await TestSupport.ask("fixture-helper", text: "resume")
        let bad = at.files + "/folders/bad/x"
        browser.needCount(bad)
        try await TestSupport.eventually { listings().contains { $0.path == bad } }
        try await TestSupport.eventually { browser.countsPending == 0 }
        browser.needCount(bad)
        XCTAssertEqual(browser.countsPending, 0, "A failed count is remembered")
        XCTAssertEqual(listings().filter { $0.path == bad }.count, 1)
    }
}
