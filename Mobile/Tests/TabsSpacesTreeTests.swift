import DispatchWire
import Foundation
import SwiftUI
import XCTest
@testable import DispatchMobile

/// The Spaces tree (P1, W0) and host editing (M1e): host sections in the store's order, spaces in the phone's order
/// within their host, Mail-style unread counts with the folded roll-up, the filter, the OFFLINE group, detached work
/// and its restore, the space screen's reorder, and the injected host actions.
@MainActor
final class TabsSpacesTreeTests: RecordedCase {
    func testQuickMenuEntries() {
        let route: UInt64 = 1
        let herdr = MultiplexerChoice(name: "herdr", backend: 2)
        let tmux = MultiplexerChoice(name: "tmux", backend: 1)
        let mba2 = MobileWorkspace(host: TabsFixtures.host, route: route, activity: TabActivityStore(url: nil))
        mba2.multiplexers = [herdr, tmux]
        mba2.choice = tmux
        let studio = MobileWorkspace(host: ai, route: route, activity: TabActivityStore(url: nil))
        studio.choice = herdr
        let offline = MobileWorkspace(host: TabsHost(id: UUID(), name: "vps", tint: .green), activity: TabActivityStore(url: nil))
        offline.multiplexers = [tmux]
        offline.choice = tmux
        let all = NewSpaceDestination.all([mba2, studio, offline])
        XCTAssertEqual(all.map(\.id), ["\(mba2.id.uuidString):tmux", "\(mba2.id.uuidString):herdr", "\(ai.id.uuidString):herdr"])
        XCTAssertEqual(all.map(\.switches), [false, true, false])
        XCTAssertEqual(all.map { $0.title(host: nil) }, ["mba2", "mba2", "ai"])
        XCTAssertEqual(all.map { $0.subtitle(host: nil) }, ["tmux", "Switches mba2 to herdr", "herdr"])
        XCTAssertEqual(all[1].spoken(host: nil), "New space on mba2, Switches mba2 to herdr")
        let own = NewSpaceDestination.all([mba2, studio, offline], host: mba2.id)
        XCTAssertEqual(own.map { $0.title(host: mba2.id) }, ["New tmux space", "New herdr space"])
        XCTAssertEqual(own.map { $0.subtitle(host: mba2.id) }, [nil, "Switches mba2 to herdr"])
        XCTAssertEqual(NewSpaceDestination.all([offline], host: offline.id), [], "nothing to make a space on offline")
    }

    private let ai = TabsHost(id: UUID(uuidString: "00000000-0000-0000-0000-0000000000C1")!, name: "ai", tint: .purple, order: 0)

    private func model(_ urgency: [String: TabUrgency] = [:], suite: String = #function,
                       deviceState: SpacesDeviceState? = nil) -> MobileTabs {
        let defaults = UserDefaults(suiteName: "tabs-tree-\(suite)")!
        defaults.removePersistentDomain(forName: "tabs-tree-\(suite)")
        let store = TabActivityStore(url: nil)
        let model = MobileTabs(activity: store, defaults: defaults, deviceState: deviceState)
        let mine = TabsFixtures.app()
        let theirs = TopologySketch(backend: 1, first: 700, spaces: [
            .init(key: "herdr:curves", name: "curves", tabs: [
                .init(key: "herdr:curves:1", name: "claude", panes: [.init(key: "p:curves", cwd: "/home/alex", agent: "s9")]),
            ]),
        ])
        var host = TabsFixtures.host
        host.order = 1
        model.sync([TabsHostInput(host: host, topology: mine.topology),
                    TabsHostInput(host: ai, topology: theirs.topology)])
        var keys: [UInt64: String] = [:]
        for (key, id) in mine.ids { keys[id] = key }
        for (key, id) in theirs.ids { keys[id] = key }
        model.urgency = { _, terminal in keys[terminal].flatMap { urgency[$0] } }
        return model
    }

    /// Sections follow the host store's order; within a host, spaces keep server order until the user moves them.
    func testSectionsFollowHostOrderAndSpaceOrder() {
        let model = model()
        XCTAssertEqual(model.sections().map(\.host.name), ["ai", "mba2"])
        XCTAssertEqual(model.sections()[1].spaces.map(\.space.name), ["app", "docs"])
        model.moveSpaces(of: TabsFixtures.host.id, from: [1], to: 0)
        XCTAssertEqual(model.sections()[1].spaces.map(\.space.name), ["docs", "app"])
    }

    /// A space dragged straight from the list and dropped on another takes its place: after it from above, before it
    /// from below, so both ends are reached; another host's space, or itself, moves nothing. The drag's payload names the
    /// space, which a host's header (dragged hosts' UUIDs) cannot read as a host.
    func testASpaceDroppedOnAnotherTakesItsPlace() {
        let defaults = UserDefaults(suiteName: "tabs-tree-\(#function)")!
        defaults.removePersistentDomain(forName: "tabs-tree-\(#function)")
        let model = MobileTabs(activity: TabActivityStore(url: nil), defaults: defaults)
        let sketch = TopologySketch(backend: 1, first: 10, spaces: ["a", "b", "c"].map { name in
            .init(key: "s:\(name)", name: name, tabs: [.init(key: "t:\(name)", name: name, panes: [.init(key: "p:\(name)", cwd: "/")])])
        })
        model.sync([TabsHostInput(host: ai, route: nil, topology: sketch.topology)])
        func names() -> [String] { model.sections()[0].spaces.map(\.space.name) }
        func ref(_ name: String) -> SpaceRef { SpaceRef(host: ai.id, key: "s:\(name)") }
        func visible() -> [String] { model.sections()[0].spaces.map(\.id.key) }
        XCTAssertTrue(model.moveSpace(ref("a"), onto: ref("c"), visible: visible()))
        XCTAssertEqual(names(), ["b", "c", "a"], "From above: after the space it was dropped on")
        XCTAssertTrue(model.moveSpace(ref("a"), onto: ref("b"), visible: visible()))
        XCTAssertEqual(names(), ["a", "b", "c"], "From below: before it")
        XCTAssertFalse(model.moveSpace(ref("a"), onto: ref("a"), visible: visible()))
        XCTAssertFalse(model.moveSpace(SpaceRef(host: UUID(), key: "s:a"), onto: ref("b"), visible: visible()), "Another host's")
        XCTAssertEqual(names(), ["a", "b", "c"])

        let payload = SpaceDrag.payload(SpaceRef(host: ai.id, key: "herdr:w:1"))
        XCTAssertEqual(SpaceDrag.ref(payload), SpaceRef(host: ai.id, key: "herdr:w:1"), "A key with colons survives")
        XCTAssertNil(UUID(uuidString: payload), "Not a host")
        XCTAssertNil(SpaceDrag.ref(ai.id.uuidString), "A dragged host is not a space")
    }

    /// Dragging while a filter hides spaces moves the rows shown: their offsets are not the host's whole list, and the
    /// hidden spaces keep their places.
    func testMovingSpacesUnderAFilterMovesTheRowsShown() {
        let defaults = UserDefaults(suiteName: "tabs-tree-\(#function)")!
        defaults.removePersistentDomain(forName: "tabs-tree-\(#function)")
        let model = MobileTabs(activity: TabActivityStore(url: nil), defaults: defaults)
        let sketch = TopologySketch(backend: 1, first: 10, spaces: ["a", "b", "c"].map { name in
            .init(key: "s:\(name)", name: name, tabs: [.init(key: "t:\(name)", name: name, panes: [.init(key: "p:\(name)", cwd: "/")])])
        })
        model.sync([TabsHostInput(host: ai, topology: sketch.topology)])
        let needsYou = Set(["p:a", "p:c"].compactMap { sketch.ids[$0] })
        model.urgency = { _, terminal in needsYou.contains(terminal) ? .needsYou : nil }
        model.query.filter = .needsYou
        XCTAssertEqual(model.sections()[0].spaces.map(\.space.name), ["a", "c"])
        model.moveSpaces(of: ai.id, visible: model.sections()[0].spaces.map(\.id.key), from: [1], to: 0)
        XCTAssertEqual(model.sections()[0].spaces.map(\.space.name), ["c", "a"], "The dragged row moved")
        model.query.filter = .all
        XCTAssertEqual(model.sections()[0].spaces.map(\.space.name), ["c", "b", "a"], "The hidden space kept its place")
    }

    /// Edit's one list (`SpacesEditRow`): a space's drop within its host moves it there; past its host's last space (the
    /// next host's rows) it lands last, above its first (the host's own header or the host before) first. A host's
    /// header moves the host among the others.
    func testEditListClampsADropToTheSpacesOwnHost() {
        let defaults = UserDefaults(suiteName: "tabs-tree-\(#function)")!
        defaults.removePersistentDomain(forName: "tabs-tree-\(#function)")
        let model = MobileTabs(activity: TabActivityStore(url: nil), defaults: defaults)
        func sketch(_ names: [String], first: UInt64) -> TopologySketch {
            TopologySketch(backend: 1, first: first, spaces: names.map { name in
                .init(key: "s:\(name)", name: name, tabs: [.init(key: "t:\(name)", name: name, panes: [.init(key: "p:\(name)", cwd: "/")])])
            })
        }
        model.sync([TabsHostInput(host: TabsFixtures.host, route: nil, topology: sketch(["a", "b", "c"], first: 10).topology),
                    TabsHostInput(host: ai, route: nil, topology: sketch(["x", "y"], first: 50).topology)])
        func names(_ host: Int) -> [String] { model.sections(filter: .all)[host].spaces.map(\.space.name) }
        func drop(_ from: Int, _ to: Int) {
            let rows = SpacesEditRow.rows(model.sections(filter: .all))
            guard case .spaces(let host, let visible, let from, let to)? = SpacesEditRow.move(rows, from: [from], to: to)
            else { return XCTFail("no move of a space") }
            model.moveSpaces(of: host, visible: visible, from: [from], to: to)
        }
        // Rows: 0 host, 1 a, 2 b, 3 c, 4 host, 5 x, 6 y.
        let rows = SpacesEditRow.rows(model.sections(filter: .all))
        XCTAssertEqual(rows.count, 7)
        XCTAssertNil(SpacesEditRow.move(rows, from: [0], to: 3), "a header among its own spaces: no change")
        XCTAssertEqual(SpacesEditRow.move(rows, from: [0], to: 7), .host(TabsFixtures.host.id, before: nil), "last")
        XCTAssertEqual(SpacesEditRow.move(rows, from: [4], to: 0), .host(ai.id, before: TabsFixtures.host.id), "first")
        drop(1, 3)
        XCTAssertEqual(names(0), ["b", "a", "c"], "within its host")
        drop(2, 6)
        XCTAssertEqual(names(0), ["b", "c", "a"], "past the last space, into the next host: last")
        drop(5, 2)
        XCTAssertEqual(names(1), ["x", "y"], "the second host's first space above its header: first (no move)")
        drop(6, 1)
        XCTAssertEqual(names(1), ["y", "x"], "into the host before: first")
        XCTAssertEqual(names(0), ["b", "c", "a"], "the other host untouched")
    }

    /// Mail's counts: tabs that need you or hold an unseen result; amber when something works; a collapsed section
    /// rolls them up.
    func testUnreadCountsWorkingDotAndRollUp() {
        let model = model(["p:claude": .working, "p:zsh2": .needsYou, "p:dev": .unseen, "p:curves": .unseen])
        let mba2 = model.sections()[1]
        XCTAssertEqual(mba2.spaces[0].unread, 2, "dev unseen and zsh needing you")
        XCTAssertTrue(mba2.spaces[0].working)
        XCTAssertEqual(mba2.spaces[0].workers, 1, "how many work, for the row's count")
        XCTAssertEqual(mba2.spaces[1].unread, 0)
        XCTAssertFalse(mba2.spaces[1].working)
        XCTAssertEqual(mba2.unread, 2)
        XCTAssertFalse(mba2.collapsed)
        model.toggle(ai.id)
        XCTAssertTrue(model.sections()[0].collapsed)
        XCTAssertEqual(model.sections()[0].unread, 1)
        model.toggle(ai.id)
        XCTAssertFalse(model.sections()[0].collapsed)
    }

    /// P1b: a filter keeps the spaces with a matching tab, and the tree only the hosts with one; edit mode's sections
    /// are unfiltered.
    func testFilterKeepsOnlyHostsAndSpacesWithAMatch() {
        let model = model(["p:zsh2": .needsYou])
        model.query.filter = .needsYou
        XCTAssertEqual(model.sections().map { $0.spaces.map(\.space.name) }, [[], ["app"]])
        XCTAssertEqual(model.groups.online.map(\.host.name), ["mba2"], "ai has nothing waiting")
        XCTAssertEqual(model.sections(filter: .all).map { $0.spaces.count }, [1, 2], "edit mode's")
        model.query.filter = .agents
        XCTAssertEqual(model.groups.online.map { $0.spaces.map(\.space.name) }, [["curves"], ["app"]])
        model.query.filter = .all
        XCTAssertEqual(model.groups.online.map(\.host.name), ["ai", "mba2"])
    }

    /// W0: hosts not connected nor on their way go to the OFFLINE group at the end, which a filter and "Show offline
    /// hosts" off leave out; a host on its way stays with the others. A folded host says its spaces and unread.
    func testOfflineHostsGatherAtTheEnd() {
        let model = model(["p:curves": .unseen])
        var offline = ai
        offline.state = .offline
        var connecting = TabsFixtures.host
        connecting.state = .connecting
        connecting.order = 1
        model.sync([TabsHostInput(host: offline, topology: nil), TabsHostInput(host: connecting, topology: nil)])
        XCTAssertEqual(model.groups.online.map(\.host.name), ["mba2"])
        XCTAssertEqual(model.groups.offline.map(\.host.name), ["ai"])
        XCTAssertTrue(model.groups.offline[0].offline)
        model.query.filter = .needsYou
        XCTAssertTrue(model.groups.offline.isEmpty, "not while filtering")
        model.query.filter = .all
        model.showOffline = false
        XCTAssertTrue(model.groups.offline.isEmpty, "Show offline hosts off")
        XCTAssertEqual(model.sections().map(\.host.name), ["ai", "mba2"], "edit mode still lists it")
        model.showOffline = true
        model.toggle(TabsFixtures.host.id)
        XCTAssertEqual(model.groups.online[0].foldedNote, "2 spaces")
        XCTAssertEqual(model.groups.offline[0].foldedNote, "1 space · 1")
        XCTAssertEqual(SpacesOfflineHostRow.note(Date(timeIntervalSince1970: 0), now: Date(timeIntervalSince1970: 7300)), "as of 2h ago")
        XCTAssertEqual(SpacesOfflineHostRow.note(nil, now: Date()), "offline")
    }

    /// Collapsed sections, the space order and the recent space are kept on the device in a private file out of
    /// backups (`spaces.json`); values from removed UserDefaults keys are ignored.
    func testTreeStateIsRememberedInAPrivateFile() throws {
        let folder = FileManager.default.temporaryDirectory.appendingPathComponent("spaces-\(UUID().uuidString)")
        defer { AppReplay.retire { try? FileManager.default.removeItem(at: folder) } }
        let url = folder.appendingPathComponent("spaces.json")
        let suite = "tabs-tree-remembered"
        let first = model(suite: suite, deviceState: SpacesDeviceState(url: url))
        first.toggle(ai.id)
        first.moveSpaces(of: TabsFixtures.host.id, from: [1], to: 0)
        first.visited(SpaceRef(host: TabsFixtures.host.id, key: "herdr:docs"))
        let defaults = UserDefaults(suiteName: "tabs-tree-\(suite)")!
        XCTAssertTrue(SpacesDeviceState.legacyKeys.allSatisfy { defaults.object(forKey: $0) == nil }, "nothing per host in UserDefaults")
        XCTAssertEqual(try url.resourceValues(forKeys: [.isExcludedFromBackupKey]).isExcludedFromBackup, true)
        XCTAssertEqual((try FileManager.default.attributesOfItem(atPath: url.path)[.posixPermissions] as? NSNumber)?.intValue, 0o600)
        let second = MobileTabs(activity: TabActivityStore(url: nil), defaults: defaults, deviceState: SpacesDeviceState(url: url))
        XCTAssertTrue(second.collapsed.contains(ai.id))
        XCTAssertEqual(second.spaceOrder[TabsFixtures.host.id], ["herdr:docs", "herdr:app"])
        XCTAssertEqual(second.recent, SpaceRef(host: TabsFixtures.host.id, key: "herdr:docs"))

        // Removed UserDefaults keys cannot populate a new device-state file.
        let old = UserDefaults(suiteName: "tabs-tree-legacy")!
        old.removePersistentDomain(forName: "tabs-tree-legacy")
        old.set([ai.id.uuidString], forKey: "tabs.collapsed")
        old.set(try JSONEncoder().encode([ai.id: ["tmux:s:2", "tmux:s:1"]]), forKey: "tabs.spaceOrder")
        old.set(try JSONEncoder().encode(SpaceRef(host: ai.id, key: "tmux:s:1")), forKey: "tabs.recent")
        let migratedURL = folder.appendingPathComponent("migrated.json")
        let migrated = MobileTabs(activity: TabActivityStore(url: nil), defaults: old, deviceState: SpacesDeviceState(url: migratedURL))
        XCTAssertTrue(migrated.collapsed.isEmpty)
        XCTAssertNil(migrated.spaceOrder[ai.id])
        XCTAssertNil(migrated.recent)
        migrated.removeDeviceState(); XCTAssertTrue(SpacesDeviceState.legacyKeys.allSatisfy { old.object(forKey: $0) == nil })
        XCTAssertFalse(FileManager.default.fileExists(atPath: migratedURL.path), "no migration writes a file")

        // Remove all data: the file goes; the filter and the OFFLINE group's state stay.
        second.offlineFolded = true
        second.removeDeviceState()
        XCTAssertFalse(FileManager.default.fileExists(atPath: url.path))
        XCTAssertTrue(second.collapsed.isEmpty)
        XCTAssertNil(second.recent)
        XCTAssertTrue(second.offlineFolded)
    }

    /// Dragging hosts reorders the list at once and hands the order to the host store; removing a host (after the
    /// confirmation) drops it with its spaces.
    func testHostActions() {
        let model = model()
        let actions = FakeSpacesHostActions(model: model)
        model.moveHost(TabsFixtures.host.id, before: ai.id, actions: actions)
        XCTAssertEqual(model.sections().map(\.host.name), ["mba2", "ai"])
        XCTAssertEqual(actions.orders, [[TabsFixtures.host.id, ai.id]])
        XCTAssertEqual(model.workspaces.map(\.host.order), [0, 1])
        actions.removeHost(ai.id)
        XCTAssertEqual(actions.removed, [ai.id])
        XCTAssertEqual(model.sections().map(\.host.name), ["mba2"])
        XCTAssertNil(model.workspace(ai.id))
    }

    /// The urgency the rows draw: needs you and unseen are unread (blue), working amber; precedence as PaneUrgency.
    func testUrgencyIsMailUnread() {
        XCTAssertTrue(TabUrgency.needsYou.unread)
        XCTAssertTrue(TabUrgency.unseen.unread)
        XCTAssertFalse(TabUrgency.working.unread)
        XCTAssertEqual([TabUrgency.unseen, .needsYou, .working].max(), .needsYou)
        XCTAssertEqual([TabUrgency.unseen, .working].max(), .working)
    }

    /// The host's connection state and order come with the host list; a sync keeps each host's workspace object.
    func testSyncKeepsWorkspacesAndTakesState() {
        let model = model()
        let workspace = model.workspace(ai.id)
        var offline = ai
        offline.state = .offline
        var host = TabsFixtures.host
        host.order = 1
        model.sync([TabsHostInput(host: offline, topology: nil), TabsHostInput(host: host, topology: nil)])
        XCTAssertTrue(model.workspace(ai.id) === workspace)
        XCTAssertEqual(model.workspace(ai.id)?.host.state, .offline)
        XCTAssertEqual(model.sections()[0].spaces.map(\.space.name), ["curves"], "last-known spaces stay listed")
    }

    /// The host's name toggles: outside edit mode it is one VoiceOver button named after the host, a heading whose
    /// value is its state and the unread it rolls up; activating it toggles. The glyph disc beside it is the stats.
    func testTheWholeHostRowToggles() async throws {
        AccessibilityLabelTests.enableAccessibility()
        XCTAssertEqual(SpacesHostHeader.value(collapsed: false, unread: 3), "Expanded")
        XCTAssertEqual(SpacesHostHeader.value(collapsed: true, unread: 3), "Collapsed, 3 unread")
        XCTAssertEqual(SpacesHostHeader.value(collapsed: true, unread: 0), "Collapsed")
        XCTAssertEqual(SpacesHostHeader.value(collapsed: true, unread: 2, multiplexer: "tmux"), "tmux, Collapsed, 2 unread",
                       "where its spaces come from, when known")
        let found = await TestSupport.windowScene()
        let scene = try XCTUnwrap(found)
        let window = UIWindow(windowScene: scene)
        window.frame = CGRect(x: 0, y: 0, width: 402, height: 200)
        let section = SpacesSection(host: ai, spaces: [], unread: 2, collapsed: true)
        var toggled = 0
        window.rootViewController = UIHostingController(rootView: SpacesHostHeader(section: section, editing: false,
                                                                                   toggle: { toggled += 1 }, remove: {}))
        window.isHidden = false
        defer { AppReplay.retire { window.isHidden = true } }
        var row: NSObject?
        try await TestSupport.eventually {
            row = AccessibilityLabelTests.elements(in: window).first { $0.accessibilityLabel == "ai" }
            return row != nil
        }
        let element = try XCTUnwrap(row)
        XCTAssertEqual(AccessibilityLabelTests.elements(in: window).compactMap(\.accessibilityLabel), ["ai", "ai stats"],
                       "the name and the stats disc, nothing else")
        XCTAssertEqual(element.accessibilityValue, "Collapsed, 2 unread")
        XCTAssertTrue(element.accessibilityTraits.contains(.button))
        XCTAssertTrue(element.accessibilityTraits.contains(.header))
        _ = element.accessibilityActivate()
        try await TestSupport.eventually { toggled == 1 }
    }

    /// A connected host whose spaces are known to be none offers New space below it, unless collapsed, filtered or in
    /// edit mode; not while its spaces are the cache's, or a multiplexer switch is on its way, or it is offline.
    func testZeroSpaceHostsOfferNewSpace() {
        let empty = SpacesSection(host: ai, spaces: [], unread: 0, collapsed: false)
        XCTAssertTrue(empty.offersNewSpace(editing: false, filter: .all))
        XCTAssertFalse(empty.offersNewSpace(editing: true, filter: .all))
        XCTAssertFalse(empty.offersNewSpace(editing: false, filter: .needsYou))
        XCTAssertFalse(SpacesSection(host: ai, spaces: [], unread: 0, collapsed: true).offersNewSpace(editing: false, filter: .all))
        var stale = ai
        stale.live = false
        XCTAssertFalse(SpacesSection(host: stale, spaces: [], unread: 0, collapsed: false).offersNewSpace(editing: false, filter: .all))
        var offline = ai
        offline.state = .offline
        XCTAssertFalse(SpacesSection(host: offline, spaces: [], unread: 0, collapsed: false).offersNewSpace(editing: false, filter: .all))
        let model = model()
        XCTAssertFalse(model.sections()[0].offersNewSpace(editing: false, filter: .all), "a host with spaces")
        model.sync([TabsHostInput(host: ai, topology: TopologySketch(backend: 1, first: 5, spaces: []).topology)])
        XCTAssertTrue(model.sections()[0].offersNewSpace(editing: false, filter: .all), "its last space went")
    }

    /// The Mac's naming rule: a new space is called after its folder's last component ("/" for the root); "~" is the
    /// host's home, and nothing is guessed while the home is unknown.
    func testNewSpacesAreNamedAfterTheirFolder() {
        let host = TabsFixtures.host
        XCTAssertEqual(NewSpaceName.automatic("~", host: host), "alex")
        XCTAssertEqual(NewSpaceName.automatic(nil, host: host), "alex", "no folder: home")
        XCTAssertEqual(NewSpaceName.automatic("~/src/billing", host: host), "billing")
        XCTAssertEqual(NewSpaceName.automatic("/srv/billing/", host: host), "billing")
        XCTAssertEqual(NewSpaceName.automatic("/", host: host), "/")
        var homeless = host
        homeless.home = nil
        XCTAssertNil(NewSpaceName.automatic("~/src", host: homeless))
        XCTAssertEqual(NewSpaceName.automatic("/srv/app", host: homeless), "app")
    }

    /// New space's Multiplexer: the host's installed ones, the shown one picked; another one says Create switches the host.
    func testTheFormsMultiplexerChoice() {
        let herdr = MultiplexerChoice(name: "herdr", backend: 2)
        let tmux = MultiplexerChoice(name: "tmux", backend: 1, version: "3.6a",
                                     warning: MultiplexerChoice.tmuxWarning)
        let options = NewSpaceMultiplexers(choices: [herdr, tmux], shown: tmux)
        XCTAssertEqual(options.chosen(nil), tmux, "the one the host shows")
        XCTAssertEqual(options.chosen("herdr"), herdr)
        XCTAssertEqual(options.chosen("native"), tmux, "never offered, so never picked")
        XCTAssertNil(options.note(for: tmux, host: "mba2"))
        XCTAssertEqual(options.note(for: herdr, host: "mba2"),
                       "mba2 shows one multiplexer’s spaces at a time. Create switches it from tmux to herdr, as Multiplexer in its details does.")
        let workspace = MobileWorkspace(host: ai, activity: TabActivityStore(url: nil))
        workspace.choice = herdr
        XCTAssertEqual(NewSpaceMultiplexers(workspace).choices, [herdr], "detected before the list was kept")
        XCTAssertEqual(NewSpaceMultiplexers(nil).choices, [])
    }
}

/// A plain SSH host in the tree (docs/ios.md): its section holds the Shell space, which counts no unread and shows no
/// working dot (shells have no chat), and no New space line; New space has no destination on it.
extension TabsSpacesTreeTests {
    func testAPlainHostsSectionHoldsItsShellSpace() async throws {
        let shells = try await TestSupport.shell()
        let model = ShellFixtures.model()
        model.shellSessions = { _ in shells }
        let mine = TabsFixtures.app()
        var plain = ShellFixtures.input(shells)
        plain.host.order = 1
        let inputs = { [TabsHostInput(host: TabsFixtures.host, topology: mine.topology), plain] }
        model.sync(inputs())
        _ = try await model.newShell(on: ShellFixtures.host.id)
        _ = try await model.newShell(on: ShellFixtures.host.id)
        plain.shells = shells.tabs
        model.sync(inputs())
        // Every terminal wants the user, as far as Chat is asked: shells are never asked.
        model.urgency = { _, _ in .needsYou }
        XCTAssertEqual(model.sections().map(\.host.name), ["mba2", "pi"])
        let section = model.sections()[1]
        XCTAssertEqual(section.spaces.map(\.space.name), ["Shell"])
        XCTAssertEqual(section.spaces[0].space.tabs.count, 2)
        XCTAssertEqual(section.spaces[0].unread, 0)
        XCTAssertFalse(section.spaces[0].working)
        XCTAssertEqual(section.unread, 0)
        XCTAssertGreaterThan(model.sections()[0].unread, 0, "the helper host's tabs count")
        XCTAssertFalse(section.offersNewSpace(editing: false, filter: .all), "its one space is there")
        XCTAssertTrue(NewSpaceDestination.all(model.workspaces, host: ShellFixtures.host.id).isEmpty, "no New space on it")
        let navigator = SpacesNavigator(model: model)
        XCTAssertFalse(navigator.attentionTabs.contains { ShellSessions.isKey($0.key) })
        XCTAssertEqual(model.entries.filter { $0.host.id == ShellFixtures.host.id }.count, 2, "the Shell space has its shells")
        XCTAssertTrue(model.entries.filter { $0.host.id == ShellFixtures.host.id }.allSatisfy { !$0.host.stale },
                      "a plain connection's tabs are live")
        model.query.filter = .agents
        XCTAssertTrue(model.sections()[1].spaces.isEmpty, "no agents")
        model.query.filter = .all
        XCTAssertEqual(model.sections()[1].spaces.map(\.space.name), ["Shell"])
        XCTAssertEqual(model.recentSpace?.kind, .plainShell, "New tab can open a shell")
    }

    /// P1's Detached row: the topmost detached spaces and tabs of the topology (a detached space's tabs go with it),
    /// counted on the host's section; a tmux retained view (no parent) too.
    func testDetachedWorkIsListedPerHost() throws {
        let sketch = TopologySketch(backend: 3, first: 10, spaces: [
            .init(key: "herdr:app", name: "app", tabs: [
                .init(key: "herdr:app:1", name: "zsh", renamed: true, panes: [.init(key: "p:a1", cwd: "/")]),
                .init(key: "herdr:app:2", name: "2", panes: [.init(key: "p:a2", name: "storybook", cwd: "/")], detached: true),
                .init(key: "tmux:retained:9", name: "logs", renamed: true, panes: [.init(key: "p:r", cwd: "/")], retained: true),
            ]),
            .init(key: "herdr:old", name: "old", tabs: [
                .init(key: "herdr:old:1", name: "zsh", renamed: true, panes: [.init(key: "p:o1", cwd: "/")], detached: true),
            ], detached: true),
        ])
        let defaults = UserDefaults(suiteName: "tabs-tree-\(#function)")!
        defaults.removePersistentDomain(forName: "tabs-tree-\(#function)")
        let model = MobileTabs(activity: TabActivityStore(url: nil), defaults: defaults)
        model.sync([TabsHostInput(host: ai, topology: sketch.topology)])
        let workspace = try XCTUnwrap(model.workspace(ai.id))
        XCTAssertEqual(workspace.spaces.map(\.name), ["app"])
        XCTAssertEqual(workspace.tabs.map(\.ref.key), ["herdr:app:1"])
        // The tree's order: each session's detached work in place, then the windows detached on their own.
        XCTAssertEqual(workspace.detached.map(\.key), ["herdr:app:2", "herdr:old", "tmux:retained:9"], "in server order")
        let byKey = Dictionary(uniqueKeysWithValues: workspace.detached.map { ($0.key, $0) })
        XCTAssertEqual(byKey["herdr:app:2"]?.name, "storybook", "a numbered tab by its pane")
        XCTAssertEqual(byKey["herdr:app:2"]?.space, "app")
        XCTAssertEqual(byKey["herdr:app:2"]?.parent, sketch.ids["herdr:app"])
        XCTAssertEqual(byKey["herdr:old"]?.kind, .space)
        XCTAssertEqual(byKey["herdr:old"]?.parent, 3, "a space goes back under its backend")
        XCTAssertNil(byKey["tmux:retained:9"]?.parent)
        XCTAssertEqual(model.sections()[0].detached, 3)
    }

    /// New tab's agent entries: a second pick while the first agent starts launches nothing; the entries come back
    /// once it started (or failed).
    func testAnAgentStartsOnceAtATime() async throws {
        let model = model()
        let navigator = SpacesNavigator(model: model)
        let space = try XCTUnwrap(model.workspace(TabsFixtures.host.id)?.space("herdr:app"))
        let starts = Counter()
        navigator.agentLauncher = SpacesAgentLauncher(choices: { _ in [] }, start: { _, _ in
            starts.value += 1
            await withCheckedContinuation { starts.waiting = $0 }
        })
        let claude = SpacesAgentChoice(key: "claude", label: "Claude")
        navigator.startAgent(claude, in: space)
        try await TestSupport.eventually { starts.value == 1 }
        XCTAssertEqual(navigator.startingAgents, [space.ref: "Claude"], "its entries wait, New tab names what starts")
        navigator.startAgent(claude, in: space)
        navigator.startAgent(SpacesAgentChoice(key: "codex", label: "Codex"), in: space)
        starts.waiting?.resume()
        try await TestSupport.eventually { navigator.startingAgents.isEmpty }
        XCTAssertEqual(starts.value, 1, "one agent, not three")
        starts.waiting = nil
        navigator.startAgent(claude, in: space)
        try await TestSupport.eventually { starts.value == 2 && starts.waiting != nil }
        starts.waiting?.resume()
        try await TestSupport.eventually { navigator.startingAgents.isEmpty }
    }
}

/// A flag the scripted helper's thread reads and the test sets.
private final class Flag: @unchecked Sendable {
    private let lock = NSLock()
    private var stored = false
    var value: Bool {
        get { lock.withLock { stored } }
        set { lock.withLock { stored = newValue } }
    }
}

/// A count the launcher's closure bumps.
@MainActor private final class Counter {
    var value = 0
    /// The start the test lets finish.
    var waiting: CheckedContinuation<Void, Never>?
}


extension TabsSpacesTreeTests {
    func testQuickSpacesAreMadeWithoutAName() async throws {
        let fixture = try await TabsCreateFallbackTests.realSpaces(in: self)
        let workspace = fixture.workspace
        let home = try await TestSupport.work()
        var host = workspace.host
        host.home = home
        workspace.update(host: host)
        workspace.multiplexers = [fixture.choice]
        let tabs = ShellFixtures.model()
        tabs.insert(workspace)
        let navigator = SpacesNavigator(model: tabs)
        let destination = try XCTUnwrap(NewSpaceDestination.all(tabs.workspaces, host: workspace.id).first)
        let old = Set(workspace.spaces.map(\.ref))
        let start = AppHelper.asked.withLock { $0.count }
        var result: Result<MobileTab, any Error>?
        let made = Task { @MainActor in
            do { result = .success(try await navigator.makeSpace(destination)) }
            catch { result = .failure(error) }
        }
        defer { made.cancel() }
        try await TestSupport.eventually {
            AppHelper.asked.withLock { $0.dropFirst(start).contains {
                guard $0.route == fixture.route, case .mux(.create) = $0.command else { return false }
                return true
            } }
        }
        XCTAssertEqual(navigator.creatingSpace, [workspace.id])
        do {
            _ = try await navigator.makeSpace(destination)
            XCTFail("a second one while the first is being made")
        } catch { XCTAssertNotNil(error as? TabsFailure) }
        try await TestSupport.eventually {
            fixture.apply()
            return result != nil
        }
        let tab = try XCTUnwrap(result).get()
        let space = try XCTUnwrap(workspace.space(of: tab))
        fixture.created.append(try Mux.node(space.node))
        XCTAssertFalse(old.contains(tab.space))
        XCTAssertEqual(tab.space, space.ref)
        XCTAssertEqual(navigator.creatingSpace, [])
        let calls = AppHelper.asked.withLock { $0.dropFirst(start).compactMap { ask -> Api.Command? in
            guard ask.route == fixture.route else { return nil }
            switch ask.command { case .mux(.create), .mux(.rename): return ask.command; default: return nil }
        } }
        XCTAssertEqual(calls, [.mux(.create(.init(parent: fixture.choice.backend, directory: Array(home.utf8))))], "no rename")
    }

    func testReorderingATabMovesItOnTheServer() async throws {
        let fixture = try await TabsCreateFallbackTests.realSpaces(in: self)
        let seed = try await fixture.create(directory: "/usr")
        let workspace = fixture.workspace
        let space = try XCTUnwrap(workspace.space(of: seed))
        for _ in 0..<2 {
            _ = try await AppHelper.call(Api.Commands.MuxCreate.self, .init(parent: try Mux.node(space.node)), route: fixture.route)
        }
        try await TestSupport.eventually {
            fixture.apply()
            return space.tabs.count == 3
        }
        XCTAssertTrue(workspace.canReorder(space))
        let first = try XCTUnwrap(space.tabs.first), third = try XCTUnwrap(space.tabs.last)
        let start = AppHelper.asked.withLock { $0.count }
        try await workspace.move(tab: third, before: first)
        try await workspace.move(tab: first, before: nil)
        let moves = AppHelper.asked.withLock { $0.dropFirst(start).compactMap { ask -> Api.MuxMoveParams? in
            guard ask.route == fixture.route, case .mux(.move(let move)) = ask.command else { return nil }
            return move
        } }
        XCTAssertEqual(moves.map(\.node), try [third.node, first.node].map(Mux.node))
        XCTAssertEqual(moves.map(\.parent), try [space.node, space.node].map(Mux.node))
        XCTAssertEqual(moves.first?.before, try Mux.node(first.node))
        XCTAssertNil(moves.last?.before, "last")
        let offline = MobileWorkspace(host: TabsFixtures.host, activity: TabActivityStore(url: nil))
        offline.apply(Mux.Tree(try XCTUnwrap(fixture.latest.value.withLock { $0 }), backend: fixture.choice.backend))
        XCTAssertFalse(offline.canReorder(try XCTUnwrap(offline.space(space.ref.key))), "not connected")
    }

    /// P2d's drag: the space shows the drag's order at once (a rebuild meanwhile keeps it) until the server answers; then
    /// the server's order, though no new snapshot came yet; a refused move puts the server's order back and the error
    /// reaches the screen (upstream testADragsOrderHoldsOnlyUntilTheServerAnswers on the fixture's real tmux server; its
    /// "snapshot naming the moved tab" half shows the same order either way on a real server, which applies the move).
    func testADragsOrderHoldsOnlyUntilTheServerAnswers() async throws {
        let fixture = try await TabsCreateFallbackTests.realSpaces(in: self)
        let seed = try await fixture.create(directory: "/usr")
        let workspace = fixture.workspace
        let space = try XCTUnwrap(workspace.space(of: seed))
        for _ in 0..<2 {
            _ = try await AppHelper.call(Api.Commands.MuxCreate.self, .init(parent: try Mux.node(space.node)), route: fixture.route)
        }
        try await TestSupport.eventually {
            fixture.apply()
            return space.tabs.count == 3
        }
        let server = space.tabs.map(\.ref.key)
        let order = { workspace.space(space.ref.key)?.tabs.map(\.ref.key) ?? [] }
        let dragged = [server[2], server[0], server[1]]

        let first = Task { try await workspace.reorder(space: space, keys: dragged, moved: server[2]) }
        await Task.yield()
        XCTAssertEqual(order(), dragged, "the drag's order at once")
        let hidden = try XCTUnwrap(workspace.tab(server[1]))
        workspace.hide(hidden.node)
        XCTAssertEqual(order(), [server[2], server[0]], "a rebuild meanwhile keeps it")
        workspace.reveal(hidden.node)
        try await first.value
        XCTAssertEqual(order(), server, "the server's order after its answer, not the drag's")

        // Refused: a tab the server no longer has.
        let gone = try XCTUnwrap(workspace.tab(server[1]))
        _ = try await AppHelper.call(Api.Commands.MuxKill.self, .init(node: try Mux.node(gone.node)), route: fixture.route)
        do {
            try await workspace.reorder(space: space, keys: [server[1], server[0], server[2]], moved: server[1])
            XCTFail("refused")
        } catch {}
        XCTAssertEqual(order(), server)

        // A tab the drag did not know keeps its server place.
        XCTAssertEqual(MobileWorkspace.reordered(["1", "2", "4", "3"], by: ["3", "1", "2"]), ["3", "1", "4", "2"])
        XCTAssertEqual(MobileWorkspace.reordered(["1", "2"], by: ["2", "gone", "1"]), ["2", "1"])
    }
}
