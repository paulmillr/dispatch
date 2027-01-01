import DispatchCore
import DispatchWire
import AppKit
import SwiftUI
import Vision
import XCTest
@testable import DispatchApp

private struct ResizingStatsPopoverFixture: View {
    let stats: HostStats
    @State private var presented = false

    var body: some View {
        Button("host") { presented = true }
            .frame(width: 140, height: 32)
            .popover(isPresented: $presented, arrowEdge: .bottom) {
                LocalHostStatsPopover(stats: stats, samplesAutomatically: false)
            }
    }
}

private struct ResizingHostInformationPopoverFixture: View {
    let host: HostRecord
    let preferred: SSHConnectionID
    @State private var presented = false

    var body: some View {
        Button("host") { presented = true }
            .frame(width: 140, height: 32)
            .popover(isPresented: $presented, arrowEdge: .bottom) {
                HostInformationView(host: host, state: .connected, preferred: preferred)
                    .fittedPopoverPresentation()
            }
    }
}

@MainActor
final class SettingsStatsPresentationTests: RecordedCase {
    func testMonospacedFontDiscoveryPreservesAvailableFamilies() throws {
        AppFont.register()
        let expected = NSFontManager.shared.availableFontFamilies.filter { family in
            guard !SettingsView.hiddenFontFamilies.contains(family), !SettingsView.moreBundledFontFamilies.contains(family) else { return false }
            guard let font = NSFontManager.shared.font(withFamily: family, traits: [], weight: 5, size: 13) else { return false }
            return font.isFixedPitch || font.fontDescriptor.symbolicTraits.contains(.monoSpace)
        }.sorted { $0.localizedStandardCompare($1) == .orderedAscending }
        XCTAssertFalse(expected.isEmpty)
        // The default font leads the menu, then this Mac's fonts; Dispatch's own follow below a separator.
        XCTAssertEqual(SettingsView.monospacedFontFamilies, ["Source Code Pro"] + expected.filter { $0 != "Source Code Pro" })
        try assertFontMenuOrder()
    }

    func testStatsPopoverKeepsTheRightInformationVisible() async throws {
        try DesktopTestSupport.requireUnlocked()
        AppFont.register()
        let stats = HostStats()
        var sample = HostSample()
        sample.cpu = 34; sample.load = [2.71, 1.98, 1.42]
        sample.memoryTotal = 32 * 1_073_741_824; sample.memoryUsed = 11 * 1_073_741_824
        sample.diskTotal = 460 * 1_073_741_824; sample.diskFree = 48 * 1_073_741_824
        sample.cores = [41, 72, 18, 55, 88, 29, 34, 12, 63, 47, 21, 9, 35, 67, 14, 57, 86, 22, 41, 9, 56, 46, 28, 11]
        let processNames = ["node", "cargo", "rust-analyzer", "postgres", "fixture-helper"]
        for (index, name) in processNames.enumerated() {
            sample.processes.append(HostProcess(id: 48211 + index, name: name, cpu: Double(50 - index * 9), memory: UInt64(index + 1) * 500_000_000))
        }
        stats.latest = sample; stats.state = .ready; stats.disksStale = false
        stats.history = (0..<61).map { minute in
            let date = sample.date.addingTimeInterval(Double(minute - 60) * 60)
            var point = HostStatisticsSnapshot.Point(date: date)
            point.cpu = Double(20 + minute % 35)
            return point
        }
        let window = NSWindow(contentRect: NSRect(x: 0, y: 0, width: 356, height: 420), styleMask: [.titled], backing: .buffered, defer: false)
        window.isReleasedWhenClosed = false
        defer { AppReplay.retire { window.close(); window.contentView = nil } }
        window.contentView = NSHostingView(rootView: HostStatsView(stats: stats, samplesAutomatically: false).preferredColorScheme(.dark))
        NSApp.activate(ignoringOtherApps: true)
        window.makeKeyAndOrderFront(nil)
        let initial = try await capture(window, "stats-popover-unselected").text()
        XCTAssertFalse(initial.contains("TOP PROCESSES"), initial)
        XCTAssertFalse(initial.contains("rust-analyzer"), initial)
        XCTAssertTrue(initial.contains("15-MIN HISTORY"), initial)
        try await selectCPU(in: window)
        let compact = try await capture(window, "stats-popover").text()
        XCTAssertTrue(compact.contains("rust-analyzer"), compact)
        XCTAssertFalse(compact.contains("postgres"), "The popover shows only the top three processes: \(compact)")
        XCTAssertFalse(compact.contains("fixture-helper"), compact)
        XCTAssertTrue(compact.contains("15-MIN HISTORY"), compact)
        XCTAssertFalse(compact.contains("peak"), compact)
        XCTAssertFalse(compact.contains("48211"), "The compact process table omits PIDs: \(compact)")
        XCTAssertFalse(compact.contains("Terminal view"), compact)
        let root = try XCTUnwrap(window.contentView)
        let memoryRows = try await PresentationTestSupport.capture(window).recognizedText()
        let memoryLabel = try XCTUnwrap(memoryRows
            .first { $0.topCandidates(1).first?.string == "MEMORY" })
        let box = memoryLabel.boundingBox
        let point = root.convert(NSPoint(x: box.midX * root.bounds.width,
            y: (root.isFlipped ? 1 - box.midY : box.midY) * root.bounds.height), to: nil)
        try PresentationTestSupport.click(window, at: point)
        let memory = try await capture(window, "stats-popover-memory").text()
        XCTAssertTrue(memory.contains("fixture-helper"), memory)
        XCTAssertTrue(memory.contains("postgres"), memory)
        XCTAssertFalse(memory.contains("node"), memory)
        XCTAssertFalse(memory.contains("cargo"), memory)
        XCTAssertFalse(memory.contains("peak"), memory)
        try PresentationTestSupport.click(window, at: point)
        let deselected = try await capture(window, "stats-popover-deselected").text()
        XCTAssertFalse(deselected.contains("TOP PROCESSES"), deselected)
        XCTAssertFalse(deselected.contains("fixture-helper"), deselected)
        let large = AppTypography(contentSize: 22)
        window.setContentSize(NSSize(width: large.expanded(356), height: large.popoverHeight(420)))
        window.contentView = NSHostingView(rootView: HostStatsView(stats: stats, samplesAutomatically: false)
            .environment(\.appTypography, large).preferredColorScheme(.dark))
        let enlarged = try await capture(window, "stats-popover-large-font").text()
        // Vision sometimes recognizes the short CPU label as Cyrillic; the
        // load detail verifies that column remains visible at larger sizes.
        for label in ["2.71 load", "MEMORY", "DISK"] {
            XCTAssertTrue(enlarged.contains(label), "Missing \(label) with larger text: \(enlarged)")
        }
    }

    func testStatsPopoverGrowsOnCPUSelectionAndStaysOnScreenAtEverySidebarHeight() async throws {
        try DesktopTestSupport.requireUnlocked()
        AppFont.register()
        let screen = try XCTUnwrap(NSScreen.main)
        let visible = screen.visibleFrame
        let stats = HostStats()
        var sample = HostSample()
        sample.cpu = 34; sample.load = [2.71, 1.98, 1.42]
        sample.memoryTotal = 32 * 1_073_741_824; sample.memoryUsed = 11 * 1_073_741_824
        sample.diskTotal = 460 * 1_073_741_824; sample.diskFree = 48 * 1_073_741_824
        sample.processes = (1...3).map {
            HostProcess(id: $0, name: "worker-\($0)", cpu: Double(4 - $0), memory: UInt64($0) * 1_073_741_824)
        }
        stats.latest = sample; stats.state = .ready; stats.disksStale = false

        for anchorY in [visible.maxY - 70, visible.midY - 25, visible.minY + 20] {
            let existing = Set(NSApp.windows.filter(\.isVisible).map(\.windowNumber))
            let window = NSWindow(contentRect: NSRect(x: visible.minX + 20, y: anchorY, width: 160, height: 50),
                                  styleMask: [.borderless], backing: .buffered, defer: false)
            window.isReleasedWhenClosed = false
            window.contentView = NSHostingView(rootView: ResizingStatsPopoverFixture(stats: stats))
            NSApp.activate(ignoringOtherApps: true)
            window.makeKeyAndOrderFront(nil)
            defer { window.orderOut(nil); window.contentView = nil }
            try await Task.sleep(for: .milliseconds(200))
            try PresentationTestSupport.click(window, at: NSPoint(x: 80, y: 25))
            var popover: NSWindow?
            try await TestSupport.eventually {
                popover = nil
                for candidate in NSApp.windows {
                    guard !existing.contains(candidate.windowNumber), candidate !== window, candidate.isVisible else { continue }
                    if try await PresentationTestSupport.capture(candidate).text().contains("15-MIN HISTORY") { popover = candidate; break }
                }
                return popover != nil
            }
            let popup = try XCTUnwrap(popover)
            try await Task.sleep(for: .milliseconds(350))
            let collapsedFrame = popup.frame
            let collapsedHeight = collapsedFrame.height
            try await selectCPU(in: popup, waitForExpansion: false)
            var expansionFrames: [NSRect] = []
            for _ in 0..<20 {
                try await Task.sleep(for: .milliseconds(20))
                expansionFrames.append(popup.frame)
            }
            try await TestSupport.eventually(diagnostic: "Popover did not resize from \(collapsedHeight): \(popup.frame)") {
                guard popup.frame.height > collapsedHeight + 20 else { return false }
                return try await PresentationTestSupport.capture(popup).text().contains("TOP PROCESSES")
            }
            try await Task.sleep(for: .milliseconds(350))
            if anchorY > visible.midY - 30 {
                // Whether the expanded popover fits below its top depends on the
                // screen height (1920×1080 or 1280×832 test desktops), not the anchor.
                if collapsedFrame.maxY - popup.frame.height >= visible.minY {
                    XCTAssertEqual(popup.frame.maxY, collapsedFrame.maxY, accuracy: 1,
                                   "The popover should grow downward without moving its top when there is room")
                }
                if !NSWorkspace.shared.accessibilityDisplayShouldReduceMotion {
                    XCTAssertTrue(expansionFrames.contains {
                        $0.height > collapsedHeight + 1 && $0.height < popup.frame.height - 1
                    }, "Process expansion should include intermediate window sizes: \(expansionFrames)")
                }
            }
            XCTAssertTrue(visible.insetBy(dx: -2, dy: -2).contains(popup.frame),
                          "Expanded popover escaped the visible screen for anchor y=\(anchorY): \(popup.frame), screen: \(visible)")
            window.orderOut(nil)
            try await TestSupport.eventually { !popup.isVisible }
            window.contentView = nil
        }
    }

    func testRemoteHostPopoverGrowsWithProcessesNearBottomOfScreen() async throws {
        try DesktopTestSupport.requireUnlocked()
        AppFont.register()
        let provider = RemoteProcessProvider(), store = SSHStatisticsStore.shared
        let host = HostRecord(id: .authenticated(provider.host), name: "Remote height fixture",
                              hostname: provider.host, destinations: ["fixture@" + provider.host], order: 0)
        let key = try XCTUnwrap(store.register(provider, grant: .init(profile: .statistics), hostID: host.id))
        defer { AppReplay.retire { store.remove(provider.id) } }
        let entry = try XCTUnwrap(store.series[key])
        entry.state = .ready
        entry.processes = (1...3).map {
            HostProcess(id: $0, name: "remote-worker-\($0)", cpu: Double(4 - $0), memory: UInt64($0) * 1_073_741_824)
        }

        let screen = try XCTUnwrap(NSScreen.main), visible = screen.visibleFrame
        let existing = Set(NSApp.windows.filter(\.isVisible).map(\.windowNumber))
        let window = NSWindow(contentRect: NSRect(x: visible.minX + 20, y: visible.minY + 20, width: 160, height: 50),
                              styleMask: [.borderless], backing: .buffered, defer: false)
        window.isReleasedWhenClosed = false
        window.contentView = NSHostingView(rootView: ResizingHostInformationPopoverFixture(host: host, preferred: provider.id))
        NSApp.activate(ignoringOtherApps: true)
        window.makeKeyAndOrderFront(nil)
        defer { AppReplay.retire { window.orderOut(nil); window.contentView = nil } }
        try await Task.sleep(for: .milliseconds(200))
        try PresentationTestSupport.click(window, at: NSPoint(x: 80, y: 25))
        var popover: NSWindow?
        try await TestSupport.eventually {
            popover = nil
            for candidate in NSApp.windows {
                guard !existing.contains(candidate.windowNumber), candidate !== window, candidate.isVisible else { continue }
                if try await PresentationTestSupport.capture(candidate).text().contains("15-MIN HISTORY") { popover = candidate; break }
            }
            return popover != nil
        }
        let popup = try XCTUnwrap(popover), collapsedHeight = popup.frame.height
        try await selectCPU(in: popup)
        try await TestSupport.eventually(diagnostic: "Remote popover did not resize from \(collapsedHeight): \(popup.frame)") {
            guard popup.frame.height > collapsedHeight + 20 else { return false }
            return try await PresentationTestSupport.capture(popup).text().contains("TOP PROCESSES")
        }
        XCTAssertTrue(visible.insetBy(dx: -2, dy: -2).contains(popup.frame),
                      "Expanded remote popover escaped the visible screen: \(popup.frame), screen: \(visible)")
    }

    func testRemoteHostCardShowsConnectionWithoutLocalMetrics() async throws {
        try DesktopTestSupport.requireUnlocked()
        AppFont.register()
        let host = HostRecord(id: .authenticated("fixture"), name: "homelab",
                              hostname: "homelab", system: HostSystem(os: "Linux", distribution: "ubuntu", name: "Ubuntu 26.04"),
                              destinations: ["ssh://ops@homelab.test"], order: 0)
        let window = NSWindow(contentRect: NSRect(x: 0, y: 0, width: 356, height: 220),
                              styleMask: [.titled], backing: .buffered, defer: false)
        window.isReleasedWhenClosed = false
        window.contentView = NSHostingView(rootView: HostInformationView(host: host, state: .connected, disconnect: {}))
        NSApp.activate(ignoringOtherApps: true)
        window.makeKeyAndOrderFront(nil)
        defer { AppReplay.retire { window.close(); window.contentView = nil } }
        let card = try await capture(window, "host-information")
        let text = try card.text()
        for label in ["homelab", "Ubuntu", "connected", "SSH", "ops@homelab.test", "BACKENDS", "HELPER", "unavailable", "COLOR", "Disconnect"] {
            XCTAssertTrue(text.replacingOccurrences(of: " ", with: "").contains(label.replacingOccurrences(of: " ", with: "")),
                          "Missing \(label): \(text)")
        }
        XCTAssertFalse(text.contains("CPU"), text)
        XCTAssertFalse(text.contains("Reconnect"), text)
        // The color label closes the label column, under helper, with every swatch on its own row.
        func label(_ title: String) throws -> CGRect {
            try XCTUnwrap(card.recognizedText().compactMap { observation -> CGRect? in
                guard let recognized = observation.topCandidates(1).first,
                      let range = recognized.string.range(of: title, options: .caseInsensitive) else { return nil }
                return try? recognized.boundingBox(for: range)?.boundingBox
            }.min { $0.minX < $1.minX }, "No \(title): \(text)")
        }
        let helper = try label("helper"), color = try label("color")
        XCTAssertLessThan(color.midY, helper.minY, "color follows helper")
        let row = Int((1 - color.midY) * CGFloat(card.bitmap.pixelsHigh))
        var swatches = 0, inSwatch = false
        for x in Int(color.maxX * CGFloat(card.bitmap.pixelsWide))..<card.bitmap.pixelsWide {
            let pixel = try XCTUnwrap(card.bitmap.colorAt(x: x, y: row)?.usingColorSpace(.sRGB))
            // The softest of the colors is near 0.3; the ring, the card and No color are gray.
            let saturated = pixel.saturationComponent > 0.2 && pixel.brightnessComponent > 0.3
            if saturated, !inSwatch { swatches += 1 }
            inSwatch = saturated
        }
        // No color's gray is not saturated.
        XCTAssertEqual(swatches, HostColor.allCases.count, "Swatches beside the color label")

        var reconnects = 0, forgotten = 0
        window.contentView = NSHostingView(rootView: HostInformationView(host: host, state: .disconnected,
            reconnect: { reconnects += 1 }, forget: { forgotten += 1 }))
        let disconnected = try await capture(window, "host-information-disconnected")
        let disconnectedText = try disconnected.text()
        XCTAssertTrue(disconnectedText.contains("Reconnect"), disconnectedText)
        XCTAssertFalse(disconnectedText.contains("Disconnect"), disconnectedText)
        let root = try XCTUnwrap(window.contentView)
        let label = try XCTUnwrap(try disconnected.recognizedText()
            .first { $0.topCandidates(1).first?.string == "Reconnect" })
        let box = label.boundingBox
        try PresentationTestSupport.click(window, at: root.convert(NSPoint(x: box.midX * root.bounds.width,
            y: (root.isFlipped ? 1 - box.midY : box.midY) * root.bounds.height), to: nil))
        try await Task.sleep(for: .milliseconds(100))
        XCTAssertEqual(reconnects, 1)
        XCTAssertTrue(disconnectedText.contains("Forget host"), disconnectedText)
        let forgetLabel = try XCTUnwrap(try disconnected.recognizedText()
            .first { $0.topCandidates(1).first?.string == "Forget host" })
        let forgetBox = forgetLabel.boundingBox
        try PresentationTestSupport.click(window, at: root.convert(NSPoint(x: forgetBox.midX * root.bounds.width,
            y: (root.isFlipped ? 1 - forgetBox.midY : forgetBox.midY) * root.bounds.height), to: nil))
        try await TestSupport.eventually { forgotten == 1 }

        // An offline host without a reconnect recipe still has one removal action.
        window.contentView = NSHostingView(rootView: HostInformationView(host: host, state: .disconnected,
            forget: { forgotten += 1 }))
        let forgetOnly = try await capture(window, "host-information-forget-only").text()
        XCTAssertTrue(forgetOnly.contains("Forget host"), forgetOnly)
        XCTAssertFalse(forgetOnly.contains("Reconnect"), forgetOnly)

        let workspace = Workspace()
        workspace.hosts.restore([host])
        window.setContentSize(NSSize(width: 500, height: 320))
        // Settings gives the card its width; unconstrained, wrapped details size the window.
        window.contentView = NSHostingView(rootView: SSHHostsSettings(workspace: workspace, permissions: SSHIntegrationPermissions(defaults: nil)).frame(width: 500))
        let troubleshooting = try await capture(window, "settings-offline-host-troubleshooting").text()
        for label in ["Hosts", "homelab", "Reset all"] {
            XCTAssertTrue(troubleshooting.contains(label), troubleshooting)
        }
        XCTAssertFalse(troubleshooting.contains("Forget host…"), "Host actions stay in the collapsed editor")

        // Logins nest under the machine they reached; unmatched ones stay listed.
        let permissions = SSHIntegrationPermissions(defaults: nil)
        let reached = try XCTUnwrap(HostIntegrationScope(executable: "/usr/bin/ssh", destination: "homelab.test", configuration: "user ops\n"))
        let unmatched = try XCTUnwrap(HostIntegrationScope(executable: "/usr/bin/ssh", destination: "archive.test", configuration: "user carol\n"))
        permissions.save(.init(profile: .statistics), for: reached)
        permissions.save(.init(profile: .full, hooks: true), for: unmatched)
        window.setContentSize(NSSize(width: 500, height: 360))
        let settings = NSHostingView(rootView: SSHHostsSettings(workspace: workspace, permissions: permissions,
            logins: { $0 == host.id ? [reached.key] : [] }).frame(width: 500))
        window.contentView = settings
        let groupedSnapshot = try await capture(window, "settings-ssh-hosts-grouped")
        let grouped = try groupedSnapshot.text()
        // OCR can read the small "ops@homelab.test" without its dot: compare without spaces and dots.
        let compact = { (text: String) in text.filter { $0 != " " && $0 != "." } }
        for label in ["homelab", "ops@homelab.test", "Stats", "Other logins", "archive.test"] {
            XCTAssertTrue(compact(grouped).contains(compact(label)), grouped)
        }
        XCTAssertTrue(grouped.contains("UDP transport"), "The chips wrap inside the card: \(grouped)")
        let homelab = try XCTUnwrap(grouped.range(of: "homelab")), carol = try XCTUnwrap(grouped.range(of: "archive.test"))
        XCTAssertTrue(homelab.lowerBound < carol.lowerBound, "Unmatched logins follow the hosts: \(grouped)")

        // Clicking a host edits its login in place, and each change is saved at once.
        func click(_ title: String, in snapshot: PresentationTestSupport.Snapshot) throws {
            let observation = try XCTUnwrap(snapshot.recognizedText().filter { $0.topCandidates(1).first?.string.contains(title) == true }
                .max { $0.boundingBox.midX < $1.boundingBox.midX })
            let recognized = try XCTUnwrap(observation.topCandidates(1).first)
            let box = try XCTUnwrap(recognized.boundingBox(for: XCTUnwrap(recognized.string.range(of: title)))).boundingBox
            try PresentationTestSupport.click(window, at: settings.convert(NSPoint(x: box.midX * settings.bounds.width,
                y: (settings.isFlipped ? 1 - box.midY : box.midY) * settings.bounds.height), to: nil))
        }
        window.setContentSize(NSSize(width: 500, height: 640))
        try click("homelab", in: await capture(window, "settings-ssh-hosts-collapsed"))
        let editor = try await capture(window, "settings-ssh-hosts-editor")
        let editorText = try editor.text()
        for label in ["Dispatch helper", "Stats", "Files", "Agent hooks", "Codex", "Forget host"] {
            XCTAssertTrue(editorText.contains(label), editorText)
        }
        XCTAssertNil(permissions.agentHooks(reached)[.codex])
        // The editor's switch: the row's chip above it says Codex too, and only shows.
        let codex = try XCTUnwrap(PresentationTestSupport.accessibilityFrames(matching: { $0.hasPrefix("settings-feature-codex-") }, in: window).first)
        try PresentationTestSupport.click(window, at: NSPoint(x: codex.midX, y: codex.midY))
        try await TestSupport.eventually { permissions.agentHooks(reached)[.codex] == true }
        let saved = try XCTUnwrap(permissions.remembered(reached))
        // UDP stays off until the user turns it on for this host.
        XCTAssertEqual(saved.selectedFeatures, [.statistics, .chat, .tmux, .hooks])
        XCTAssertEqual(permissions.agentHooks(reached)[.claude], false)
    }

    func testCompactConnectionRowsKeepBackendBadgesAndHelperActionsVisible() async throws {
        try DesktopTestSupport.requireUnlocked()
        AppFont.register()
        let host = HostRecord(id: .authenticated("compact-connection"), name: "homelab", destinations: ["ops@homelab.test"], order: 0)
        let scope = HostIntegrationScope(executable: "/usr/bin/ssh", destination: "homelab.test", configuration: "hostname homelab.test\nuser ops\n")!
        var changes = 0, resets = 0
        let window = NSWindow(contentRect: NSRect(x: 0, y: 0, width: 356, height: 100), styleMask: [.titled], backing: .buffered, defer: false)
        window.isReleasedWhenClosed = false
        NSApp.activate(ignoringOtherApps: true)
        defer { AppReplay.retire { window.close(); window.contentView = nil } }
        for (profile, title, size, width) in [
            (HostIntegrationProfile.ordinary, "no helper", 12.5, 356.0),
            (.statistics, "stats only", 12.5, 356.0),
            // A full grant without hooks or UDP (UDP is opt-in per host).
            (.full, "6 features", 12.5, 280.0),
            (.full, "6 features", 22.0, 626.0)
        ] {
            let typography = AppTypography(contentSize: size)
            let entry = SSHIntegrationPermissions.Entry(scope: scope, grant: .init(profile: profile))
            func content(_ backends: Set<SpaceBackend>?) -> some View {
                HostConnectionDetails(host: host, backends: backends, checkingBackends: true, integrations: [entry],
                    changeIntegration: { selected in XCTAssertEqual(selected.id, entry.id); changes += 1 },
                    resetIntegration: { selected in XCTAssertEqual(selected.id, entry.id); resets += 1 })
                    .padding(18).background(StatsStyle.popover).environment(\.appTypography, typography).preferredColorScheme(.dark)
            }
            let root = NSHostingView(rootView: content(nil))
            window.setContentSize(NSSize(width: width, height: typography.expanded(100)))
            window.contentView = root
            window.makeKeyAndOrderFront(nil)
            _ = try await capture(window, "host-details-loading")
            let loadingHeight = root.fittingSize.height
            root.rootView = content([.native, .tmux])
            let snapshot = try await capture(window, "host-details-\(profile.rawValue)-\(Int(width))")
            let text = try snapshot.text()
            // Vision can interleave right-aligned words with badges above and
            // misclassify the case of individual lowercase glyphs.
            for label in ["ssh", "backends", "tmux", "helper"] {
                XCTAssertTrue(text.lowercased().contains(label), text)
            }
            // The helper label leads its row (the value can say "no helper" too). Read the value from that row
            // alone, retaining the exact count assertion against the actual rendered pixels.
            let helper = try XCTUnwrap(snapshot.recognizedText().compactMap { observation -> CGRect? in
                guard let recognized = observation.topCandidates(1).first,
                      let range = recognized.string.range(of: "helper", options: .caseInsensitive) else { return nil }
                return try? recognized.boundingBox(for: range)?.boundingBox
            }.min { $0.minX < $1.minX }, text)
            let statusText = try snapshot.text(in: CGRect(x: helper.maxX, y: helper.minY - helper.height / 2,
                                                          width: 1 - helper.maxX, height: helper.height * 2), corrected: false)
            XCTAssertTrue(statusText.lowercased().contains(title), statusText)
            XCTAssertFalse(text.lowercased().contains("reset"), text)
            XCTAssertFalse(text.contains("Available backends"), text)
            XCTAssertFalse(text.contains(".dispatch"), text)
            XCTAssertEqual(root.fittingSize.height, loadingHeight, accuracy: 0.5)
            // The whole row is the button, its label included.
            let point = NSPoint(x: helper.midX * root.bounds.width, y: (root.isFlipped ? 1 - helper.midY : helper.midY) * root.bounds.height)
            try PresentationTestSupport.click(window, at: root.convert(point, to: nil))
            // SwiftUI handles the posted mouse-up on the next event turn.
            try await Task.sleep(for: .milliseconds(50))
            if width == 280 {
                for (backends, expected, absent) in [
                    (Set<SpaceBackend>([.native]), "no tmux", ""),
                    ([.native, .tmux], "tmux", "no tmux")
                ] {
                    root.rootView = content(backends)
                    let snapshot = try await capture(window, "host-backends-\(expected.replacingOccurrences(of: " ", with: "-"))")
                    let text = try snapshot.text()
                    try PresentationTestSupport.assertText(expected, in: snapshot, rendered: window.contentView)
                    if !absent.isEmpty { XCTAssertFalse(text.contains(absent), text) }
                    XCTAssertEqual(root.fittingSize.height, loadingHeight, accuracy: 0.5)
                }
            }
        }
        XCTAssertEqual(changes, 4)
        XCTAssertEqual(resets, 0, "Changing the profile must not reset integration permissions")
    }

    func testRemoteHostLatencyKeepsPopupSizeWhileLoadingReadyAndStale() async throws {
        try DesktopTestSupport.requireUnlocked()
        AppFont.register()
        final class Provider: SSHStatisticsSampling {
            let id = SSHConnectionID()
            let scope = HostIntegrationScope(executable: "/usr/bin/ssh", destination: "homelab", configuration: "hostname homelab\nuser ops\n")!
            let host = "latency-presentation"
            let uid: UInt32 = 1000
            let supportsStatistics = true
            var continuation: AsyncStream<UInt32?>.Continuation?
            func trips() -> AsyncStream<UInt32?>? {
                AsyncStream(bufferingPolicy: .bufferingNewest(1)) { continuation = $0 }
            }
            func measuredSample() async throws -> SSHStatisticsSample? {
                SSHStatisticsSample(date: System.date(), counters: .init(memoryTotal: 8_589_934_592, memoryUsed: 4_294_967_296, load: [1.25]))
            }
            func disks() async throws -> [SSHStatisticsDisk] { [] }
        }
        let provider = Provider(), store = SSHStatisticsStore.shared
        let host = HostRecord(id: .authenticated(System.uuid().uuidString), name: "homelab", hostname: "homelab",
                              system: .init(os: "Linux", distribution: "ubuntu", name: "Ubuntu 26.04"),
                              destinations: ["ops@homelab.test"], order: 0)
        let key = try XCTUnwrap(store.register(provider, grant: .init(profile: .statistics), hostID: host.id))
        let latency = try XCTUnwrap(store.series[key]?.latency)
        try await TestSupport.eventually { provider.continuation != nil }
        let window = NSWindow(contentRect: NSRect(x: 0, y: 0, width: 356, height: 600), styleMask: [.titled], backing: .buffered, defer: false)
        window.isReleasedWhenClosed = false
        let root = NSHostingView(rootView: HostInformationView(host: host, state: .connected, disconnect: {}, preferred: provider.id))
        window.contentView = root
        window.makeKeyAndOrderFront(nil)
        defer { AppReplay.retire {
            window.close(); window.contentView = nil
            store.remove(provider.id)
            provider.continuation?.finish(); provider.continuation = nil
        } }
        _ = try await capture(window, "host-latency-loading")
        let loadingSize = root.fittingSize
        provider.continuation?.yield(18)
        try await TestSupport.eventually { latency.state == .ready }
        let ready = try await capture(window, "host-latency-ready").text()
        XCTAssertTrue(ready.contains("ms"), ready)
        XCTAssertTrue(ready.contains("HELPER") && ready.contains("unavailable"), ready)
        XCTAssertFalse(ready.contains("Available backends"), ready)
        XCTAssertEqual(root.fittingSize, loadingSize)
        XCTAssertTrue(latency.help.contains("Last measured"))
        provider.continuation?.finish(); provider.continuation = nil
        try await TestSupport.eventually { latency.state == .stale }
        let stale = try await capture(window, "host-latency-stale").text()
        XCTAssertTrue(stale.contains("stale"), stale)
        XCTAssertEqual(root.fittingSize, loadingSize)
        let large = AppTypography(contentSize: 22)
        window.setContentSize(NSSize(width: large.expanded(356), height: large.popoverHeight(700)))
        window.contentView = NSHostingView(rootView: HostInformationView(host: host, state: .connected, preferred: provider.id)
            .environment(\.appTypography, large))
        let enlarged = try await capture(window, "host-latency-large-font").text()
        XCTAssertTrue(enlarged.contains("ms"), enlarged)
        XCTAssertTrue(enlarged.contains("stale"), enlarged)
        window.contentView = NSHostingView(rootView: HostInformationView(host: host, state: .disconnected, preferred: provider.id)
            .environment(\.appTypography, large))
        let disconnected = try await capture(window, "host-latency-disconnected").text()
        XCTAssertTrue(disconnected.contains("disconnected"), disconnected)
        XCTAssertFalse(disconnected.contains("ms"), disconnected)
        XCTAssertFalse(disconnected.contains("stale"), disconnected)
    }

    func testRemoteStatsPreferCurrentAccountShowUnknownRatesAndStayStaleAfterDisconnect() async throws {
        try DesktopTestSupport.requireUnlocked()
        AppFont.register()
        final class Provider: SSHStatisticsSampling {
            let id = SSHConnectionID()
            let scope: HostIntegrationScope
            let host = "remote-stats-fixture"
            let hostname: String? = "remote-orion"
            let uid: UInt32 = 1000
            let supportsStatistics = true
            var samples = 0
            init(_ account: String) {
                scope = HostIntegrationScope(executable: "/usr/bin/ssh", destination: "orion", configuration: "hostname orion\nuser \(account)\n")!
            }
            func measuredSample() async throws -> SSHStatisticsSample? {
                samples += 1
                return SSHStatisticsSample(date: System.date(), counters: .init(memoryTotal: 8 * 1_073_741_824,
                                           memoryUsed: 4 * 1_073_741_824, swapUsed: 0, load: [1.25, 1, 1], uptime: 345))
            }
            func disks() async throws -> [SSHStatisticsDisk] {
                [.init(paths: ["/", "/home/bob"], identity: "disk", total: 100 * 1_073_741_824, free: 80 * 1_073_741_824)]
            }
        }
        let host = HostRecord(id: .authenticated("stats-presentation-" + System.uuid().uuidString), name: "Orion",
                              hostname: "remote-orion", system: .init(os: "Linux"), destinations: ["alice@orion", "bob@orion"], order: 0)
        let alice = Provider("alice"), bob = Provider("bob"), store = SSHStatisticsStore.shared
        let aliceKey = try XCTUnwrap(store.register(alice, grant: .init(profile: .statistics), hostID: host.id))
        let bobKey = try XCTUnwrap(store.register(bob, grant: .init(profile: .statistics), hostID: host.id))
        let window = NSWindow(contentRect: NSRect(x: 0, y: 0, width: 356, height: 420), styleMask: [.titled], backing: .buffered, defer: false)
        window.isReleasedWhenClosed = false
        defer { AppReplay.retire {
            window.close(); window.contentView = nil
            store.remove(alice.id); store.remove(bob.id)
        } }
        window.contentView = NSHostingView(rootView: HostStatsView(host: host, preferred: bob.id).preferredColorScheme(.dark))
        window.makeKeyAndOrderFront(nil)
        let text = try await capture(window, "stats-remote-account").text()
        XCTAssertTrue(text.contains("remote-orion"), text)
        XCTAssertTrue(text.contains("bob"), text)
        XCTAssertTrue(text.contains("50"), text)
        XCTAssertGreaterThan(alice.samples, 0)
        XCTAssertGreaterThan(bob.samples, 0)
        XCTAssertNil(store.series[bobKey]?.latest?.cpu)
        XCTAssertNotNil(store.series[aliceKey]?.latest)
        store.remove(bob.id)
        let stale = try await capture(window, "stats-remote-stale").text()
        XCTAssertTrue(stale.contains("Disconnected or paused"), stale)
        XCTAssertTrue(stale.contains("50"), stale)
        XCTAssertNotNil(store.series[aliceKey]?.latest, "Background sampling must not replace the explicitly selected account")
    }

    func testDiagnosticsCheckboxShowsCopyableFullPathOnlyWhenEnabled() async throws {
        let app = try await TmuxWalkthrough(); defer { await AppReplay.retire { await app.close() } }
        let directory = System.temporary.appendingPathComponent(System.uuid().uuidString)
        defer { AppReplay.retire { try? FileManager.default.removeItem(at: directory) } }
        let store = SettingsStore(file: directory.appendingPathComponent("settings.json"))
        let diagnostics = ChatViewportTrace(writer: ChatViewportTraceWriter(directory: directory.appendingPathComponent("Diagnostics")))
        defer { AppReplay.retire { diagnostics.setEnabled(false) } }
        let window = NSWindow(contentRect: NSRect(x: 0, y: 0, width: 560, height: 550), styleMask: [.titled], backing: .buffered, defer: false)
        window.isReleasedWhenClosed = false
        let root = NSHostingView(rootView: SettingsView(store: store, workspace: app.workspace, diagnostics: diagnostics))
        window.contentView = root
        window.makeKeyAndOrderFront(nil)
        defer { AppReplay.retire { window.close(); window.contentView = nil } }
        let pasteboard = NSPasteboard.general
        let originalClipboard = (pasteboard.pasteboardItems ?? []).map { item in
            let copy = NSPasteboardItem()
            for type in item.types { if let data = item.data(forType: type) { copy.setData(data, forType: type) } }
            return copy
        }
        defer { AppReplay.retire { pasteboard.clearContents(); pasteboard.writeObjects(originalClipboard) } }
        func bottom() async throws {
            try await Task.sleep(for: .milliseconds(300))
            let scroll = try XCTUnwrap(PresentationTestSupport.views(of: NSScrollView.self, in: root).first { !$0.isHiddenOrHasHiddenAncestor })
            let document = try XCTUnwrap(scroll.documentView)
            scroll.contentView.scroll(to: NSPoint(x: 0, y: max(0, document.bounds.height - scroll.contentView.bounds.height)))
            scroll.reflectScrolledClipView(scroll.contentView)
        }
        func click(_ label: String) async throws {
            let snapshot = try await capture(window, "settings-diagnostics-control")
            let text = try XCTUnwrap(try snapshot.recognizedText().compactMap { $0.topCandidates(1).first }
                .first { $0.string.contains(label) })
            let range = try XCTUnwrap(text.string.range(of: label))
            let box = try XCTUnwrap(text.boundingBox(for: range)).boundingBox
            try PresentationTestSupport.click(window, at: root.convert(NSPoint(x: box.midX * root.bounds.width,
                y: (root.isFlipped ? 1 - box.midY : box.midY) * root.bounds.height), to: nil))
        }
        // Diagnostics is a switch folded under General's Troubleshooting, at the page's end.
        try await bottom()
        try await click("Troubleshooting")
        try await TestSupport.eventually {
            !PresentationTestSupport.accessibilityFrames("enable-diagnostics", in: window).isEmpty
        }
        func toggleDiagnostics() async throws {
            try await bottom()
            let snapshot = try await capture(window, "settings-diagnostics-control")
            // The title may read with its privacy hand after it.
            let row = try XCTUnwrap(try snapshot.recognizedText().first { $0.topCandidates(1).first?.string.hasPrefix("Diagnostics") == true })
            try PresentationTestSupport.click(window, at: root.convert(NSPoint(x: root.bounds.width - 60,
                y: (root.isFlipped ? 1 - row.boundingBox.midY : row.boundingBox.midY) * root.bounds.height), to: nil))
        }
        try await bottom()
        let disabled = try await capture(window, "settings-diagnostics-disabled").text()
        XCTAssertTrue(disabled.contains("Diagnostics"), disabled)
        XCTAssertTrue(disabled.contains("Reset Dispatch"), "Troubleshooting offers Reset: \(disabled)")
        XCTAssertFalse(disabled.contains("Copy path"), disabled)
        XCTAssertFalse(store.values.enableDiagnostics)
        XCTAssertFalse(FileManager.default.fileExists(atPath: diagnostics.directory.path))
        try await toggleDiagnostics()
        try await TestSupport.eventually { store.values.enableDiagnostics && diagnostics.isEnabled }
        XCTAssertTrue(SettingsStore(file: directory.appendingPathComponent("settings.json")).values.enableDiagnostics)
        try await bottom()
        let enabled = try await capture(window, "settings-diagnostics-enabled").text()
        XCTAssertTrue(enabled.contains("Copy path"), enabled)
        try await click("Copy path")
        try await TestSupport.eventually { pasteboard.string(forType: .string) == diagnostics.directory.path }
        try await TestSupport.eventually { FileManager.default.fileExists(atPath: diagnostics.directory.appendingPathComponent("diagnostics.json").path) }
        try await toggleDiagnostics()
        try await TestSupport.eventually { !store.values.enableDiagnostics && !diagnostics.isEnabled }
        try await bottom()
        let stopped = try await capture(window, "settings-diagnostics-stopped").text()
        XCTAssertFalse(stopped.contains("Copy path"), stopped)
    }

    /// Theme › Appearance has no Space size (the sidebar has one style): opened, its first slider is the terminal's
    /// opacity. General's font size slider keeps its half-point steps.
    func testAppearanceHasNoSpaceSizeAndFontSizeStepsByHalfPoints() async throws {
        try DesktopTestSupport.requireUnlocked()
        AppFont.register()
        // Settings applies each saved change app-wide; put the app's preferences, and the stores applying them sets,
        // back afterwards.
        let applied = TerminalRuntime.shared.preferences
        let glass = LiquidGlassStore.shared.enabled, chatTheme = ChatThemeStore.shared.current
        defer { AppReplay.retire {
            try? TerminalRuntime.shared.apply(applied)
            LiquidGlassStore.shared.enabled = glass
            ChatThemeStore.shared.current = chatTheme
        } }
        let directory = System.temporary.appendingPathComponent(System.uuid().uuidString)
        defer { AppReplay.retire { try? FileManager.default.removeItem(at: directory) } }
        let store = SettingsStore(file: directory.appendingPathComponent("settings.json"))
        let window = NSWindow(contentRect: NSRect(x: 0, y: 0, width: 560, height: 550), styleMask: [.titled], backing: .buffered, defer: false)
        window.isReleasedWhenClosed = false
        window.contentView = NSHostingView(rootView: SettingsView(store: store, workspace: Workspace(),
            sshPermissions: SSHIntegrationPermissions(defaults: nil)))
        NSApp.activate(ignoringOtherApps: true)
        window.makeKeyAndOrderFront(nil)
        defer { AppReplay.retire { window.close(); window.contentView = nil } }
        let root = try XCTUnwrap(window.contentView)
        func find(_ identifier: String) -> NSSlider? {
            PresentationTestSupport.views(of: NSSlider.self, in: root).first { $0.accessibilityIdentifier() == identifier }
        }
        func slider(_ identifier: String) throws -> NSSlider {
            try XCTUnwrap(find(identifier), "\(identifier) among \(PresentationTestSupport.views(of: NSSlider.self, in: root).map { $0.accessibilityIdentifier() })")
        }
        // Appearance starts folded under Theme, near the page's top: its button opens it, Terminal opacity first.
        try await PresentationTestSupport.selectSettingsTab("Theme", in: window)
        try await TestSupport.eventually { !PresentationTestSupport.accessibilityFrames("settings-options-Appearance", in: window).isEmpty }
        let fold = try XCTUnwrap(PresentationTestSupport.accessibilityFrames("settings-options-Appearance", in: window).first)
        try PresentationTestSupport.click(window, at: NSPoint(x: fold.midX, y: fold.midY))
        try await TestSupport.eventually { root.layoutSubtreeIfNeeded(); return find("settings-terminal-opacity") != nil }
        XCTAssertNil(find("space-list-style"), "No Space size slider")
        _ = try await PresentationTestSupport.capture(window, named: "settings-appearance", in: "settings-validation")

        // Back on General, Text's size slider.
        try await PresentationTestSupport.selectSettingsTab("General", in: window)
        try await TestSupport.eventually { root.layoutSubtreeIfNeeded(); return find("settings-font-size") != nil }
        let font = try slider("settings-font-size")
        font.doubleValue = 13.3
        font.sendAction(font.action, to: font.target)
        try await TestSupport.eventually { store.values.fontSize == 13.5 }
    }

    /// Line spacing, folded under Text's Size, steps through three stops; the Cursor menu lists the shapes, then
    /// Blinking as a checked switch that leaves the shape selected.
    func testLineSpacingAndBlinkingCursorSaveFromText() async throws {
        try DesktopTestSupport.requireUnlocked()
        AppFont.register()
        let applied = TerminalRuntime.shared.preferences
        let glass = LiquidGlassStore.shared.enabled, chatTheme = ChatThemeStore.shared.current
        defer { AppReplay.retire {
            try? TerminalRuntime.shared.apply(applied)
            LiquidGlassStore.shared.enabled = glass
            ChatThemeStore.shared.current = chatTheme
        } }
        let directory = System.temporary.appendingPathComponent(System.uuid().uuidString)
        defer { AppReplay.retire { try? FileManager.default.removeItem(at: directory) } }
        let store = SettingsStore(file: directory.appendingPathComponent("settings.json"))
        let window = NSWindow(contentRect: NSRect(x: 0, y: 0, width: 560, height: 550), styleMask: [.titled], backing: .buffered, defer: false)
        window.isReleasedWhenClosed = false
        window.contentView = NSHostingView(rootView: SettingsView(store: store, workspace: Workspace(),
            sshPermissions: SSHIntegrationPermissions(defaults: nil)))
        NSApp.activate(ignoringOtherApps: true)
        window.makeKeyAndOrderFront(nil)
        defer { AppReplay.retire { window.close(); window.contentView = nil } }
        let root = try XCTUnwrap(window.contentView)
        // Line spacing is folded under Size's options button.
        try await TestSupport.eventually { !PresentationTestSupport.accessibilityFrames("settings-options-Size", in: window).isEmpty }
        let fold = try XCTUnwrap(PresentationTestSupport.accessibilityFrames("settings-options-Size", in: window).first)
        try PresentationTestSupport.click(window, at: NSPoint(x: fold.midX, y: fold.midY))
        var spacing: NSSlider?, cursor: NSPopUpButton?
        try await TestSupport.eventually {
            root.layoutSubtreeIfNeeded()
            spacing = PresentationTestSupport.views(of: NSSlider.self, in: root).first { $0.accessibilityIdentifier() == "settings-line-spacing" }
            cursor = PresentationTestSupport.views(of: NSPopUpButton.self, in: root).first { $0.accessibilityIdentifier() == "settings-dropdown-Cursor" }
            return spacing != nil && cursor != nil
        }
        let slider = try XCTUnwrap(spacing), menu = try XCTUnwrap(cursor)
        XCTAssertEqual(slider.doubleValue, 1, "Starts on Normal")
        XCTAssertEqual(slider.accessibilityValueDescription(), "Normal")
        slider.doubleValue = 1.8
        slider.sendAction(slider.action, to: slider.target)
        try await TestSupport.eventually { store.values.lineSpacing == .relaxed }
        XCTAssertEqual(slider.doubleValue, 2, "a drag lands on the nearest stop")
        slider.doubleValue = 0
        slider.sendAction(slider.action, to: slider.target)
        try await TestSupport.eventually { store.values.lineSpacing == .tight }

        XCTAssertEqual(menu.itemTitles, ["Block", "Bar", "Underline", "", "Blinking"])
        XCTAssertEqual(menu.titleOfSelectedItem, "Block")
        XCTAssertEqual(menu.item(withTitle: "Blinking")?.state, .on)
        func choose(_ title: String) {
            menu.selectItem(withTitle: title)
            menu.sendAction(menu.action, to: menu.target)
        }
        choose("Blinking")
        try await TestSupport.eventually { !store.values.cursorBlink }
        try await TestSupport.eventually { menu.titleOfSelectedItem == "Block" && menu.item(withTitle: "Blinking")?.state == .off }
        choose("Bar")
        try await TestSupport.eventually { store.values.cursor == .bar }
        XCTAssertFalse(store.values.cursorBlink, "choosing a shape keeps the blinking choice")
        XCTAssertEqual(menu.item(withTitle: "Blinking")?.state, .off)
        choose("Blinking")
        try await TestSupport.eventually { store.values.cursorBlink && menu.titleOfSelectedItem == "Bar" }
        XCTAssertEqual(menu.item(withTitle: "Blinking")?.state, .on)
        _ = try await PresentationTestSupport.capture(window, named: "settings-text-line-spacing", in: "settings-validation")
    }

    /// Features › Chat mode lists its agents as chips, on or off, and says only what is left to do on this Mac: nothing
    /// for one that is ready, off in Chat, declined here, or not installed.
    func testChatModesAgentsAreChipsAndSayOnlyWhatIsLeftToDo() async throws {
        let restore = TestSupport.preserveRuntime()
        defer { AppReplay.retire { restore() } }
        let chat = ChatCoordinator(enabled: true, draftRepository: ChatDraftRepository(store: ChatDraftMemoryStore()))
        TerminalRuntime.shared.chat = chat
        func install(_ status: String) -> HelperChat.Installation {
            .init(edits: [], restart: status == "restart", installed: true, optional: nil, reload: nil, trust: nil, status: status)
        }
        let agents = [("codex", "Codex"), ("claude", "Claude Code"), ("pi", "Pi"), ("agy", "Antigravity")].map { Api.ChatLaunch(key: $0.0, label: $0.1) }
        chat.helperLaunches = agents
        chat.localHooks = ["codex": true, "claude": true, "pi": true]
        for key in ["codex", "claude", "pi"] { chat.helperInstalls[key] = install("ready") }
        XCTAssertEqual(SettingsView.agentTasks(agents, chat: chat), ["Antigravity isn’t set up on this Mac."])
        chat.localCLIs = ["codex", "claude", "pi"]
        XCTAssertEqual(SettingsView.agentTasks(agents, chat: chat), [], "not installed here: nothing to set up")
        chat.localCLIs = nil; chat.localHooks["agy"] = false
        XCTAssertEqual(SettingsView.agentTasks(agents, chat: chat), [], "declined here")
        chat.localHooks["agy"] = nil; chat.localHooks["pi"] = nil
        chat.helperInstalls["codex"] = install("restart")
        XCTAssertEqual(SettingsView.agentTasks(agents, chat: chat), ["Pi and Antigravity aren’t set up on this Mac.", "Restart Codex to finish."])
        chat.localHooks["pi"] = true; chat.helperInstalls["codex"] = install("ready"); chat.disabledIntegrations = ["pi"]

        try DesktopTestSupport.requireUnlocked()
        let directory = System.temporary.appendingPathComponent(System.uuid().uuidString)
        defer { AppReplay.retire { try? FileManager.default.removeItem(at: directory) } }
        let window = NSWindow(contentRect: NSRect(x: 0, y: 0, width: 560, height: 620), styleMask: [.titled], backing: .buffered, defer: false)
        window.isReleasedWhenClosed = false
        window.contentView = NSHostingView(rootView: SettingsView(store: SettingsStore(file: directory.appendingPathComponent("settings.json")),
            workspace: Workspace(), sshPermissions: SSHIntegrationPermissions(defaults: nil)))
        NSApp.activate(ignoringOtherApps: true)
        window.makeKeyAndOrderFront(nil)
        defer { AppReplay.retire { window.close(); window.contentView = nil } }
        try await PresentationTestSupport.selectSettingsTab("Features", in: window)
        var options: CGRect?
        try await TestSupport.eventually {
            options = PresentationTestSupport.accessibilityFrames("settings-options-Chat mode", in: window).first
            return options != nil
        }
        let button = try XCTUnwrap(options)
        try PresentationTestSupport.click(window, at: NSPoint(x: button.midX, y: button.midY))
        try await TestSupport.eventually { !PresentationTestSupport.accessibilityFrames("settings-agent-toggle-agy", in: window).isEmpty }
        try await Task.sleep(for: .milliseconds(400))
        let chips = try agents.map { try XCTUnwrap(PresentationTestSupport.accessibilityFrames("settings-agent-toggle-\($0.key)", in: window).first) }
        XCTAssertEqual(Set(chips.map { $0.midY.rounded() }).count, 1, "one line: \(chips)")
        let text = try await capture(window, "settings-chat-mode-agents").text()
        for words in ["Agents", "Codex", "Claude Code", "Antigravity", "set up on this Mac", "Set Up"] { XCTAssertTrue(text.contains(words), "\(words) in: \(text)") }
        XCTAssertFalse(text.contains("ready"), text)
        for words in ["Quick messages", "Add Message"] { XCTAssertTrue(text.contains(words), "\(words) in: \(text)") }
        XCTAssertEqual(PresentationTestSupport.accessibilityFrames("settings-quick-message", in: window).count, 3, "a field per message")
        // Each option's detail stays on one line beside its control: a wrapped one reads as two.
        for detail in ["does the other", "a click sends one", "what a tab shows when an agent starts", "when a turn's steps are listed"] {
            XCTAssertTrue(text.contains(detail), "\(detail) on one line in: \(text)")
        }
    }

    /// ⌘] and ⌘[ step through Settings' pages, around at the ends, as ⌘1 to ⌘5 choose one.
    func testBracketKeysStepThroughTheSettingsPages() async throws {
        typealias Page = SettingsView.SettingsTab
        XCTAssertEqual(Page.allCases.map { $0.stepped(1) }, [.theme, .features, .keyboard, .hosts, .general])
        XCTAssertEqual(Page.allCases.map { $0.stepped(-1) }, [.hosts, .general, .theme, .features, .keyboard])
        try DesktopTestSupport.requireUnlocked()
        let directory = System.temporary.appendingPathComponent(System.uuid().uuidString)
        defer { AppReplay.retire { try? FileManager.default.removeItem(at: directory) } }
        let window = NSWindow(contentRect: NSRect(x: 0, y: 0, width: 560, height: 550), styleMask: [.titled], backing: .buffered, defer: false)
        window.isReleasedWhenClosed = false
        window.contentView = NSHostingView(rootView: SettingsView(store: SettingsStore(file: directory.appendingPathComponent("settings.json")),
            workspace: Workspace(), sshPermissions: SSHIntegrationPermissions(defaults: nil)))
        NSApp.activate(ignoringOtherApps: true)
        window.makeKeyAndOrderFront(nil)
        defer { AppReplay.retire { window.close(); window.contentView = nil } }
        func shows(_ label: String) -> Bool { !PresentationTestSupport.accessibilityFrames(label: label, in: window).isEmpty }
        func press(_ next: Bool) { NSApp.sendEvent(TerminalTestSupport.keyEvent(next ? 30 : 33, next ? "]" : "[", in: window, modifiers: .command)) }
        // The window takes the keys only once it is key, which can trail its first drawing.
        try await TestSupport.eventually { shows("Tabs & spaces") && NSApp.isActive && window.isKeyWindow }
        press(true)
        try await TestSupport.eventually(diagnostic: "active \(NSApp.isActive), key \(window.isKeyWindow)") { shows("Follow system") && !shows("Tabs & spaces") }
        press(false)
        try await TestSupport.eventually { shows("Tabs & spaces") }
        press(false)
        try await TestSupport.eventually { shows("This Mac") && !shows("Tabs & spaces") }
        press(true)
        try await TestSupport.eventually { shows("Tabs & spaces") }
    }

    func testSettingsNativeControlsRemainVisibleWithImplementedOptions() async throws {
        try DesktopTestSupport.requireUnlocked()
        AppFont.register()
        let directory = System.temporary.appendingPathComponent(System.uuid().uuidString)
        defer { AppReplay.retire { try? FileManager.default.removeItem(at: directory) } }
        let store = SettingsStore(file: directory.appendingPathComponent("settings.json"))
        let window = NSWindow(contentRect: NSRect(x: 0, y: 0, width: 560, height: 550), styleMask: [.titled], backing: .buffered, defer: false)
        window.isReleasedWhenClosed = false
        window.contentView = NSHostingView(rootView: SettingsView(store: store, workspace: Workspace(),
            sshPermissions: SSHIntegrationPermissions(defaults: nil)))
        NSApp.activate(ignoringOtherApps: true)
        window.makeKeyAndOrderFront(nil)
        defer { AppReplay.retire { window.close(); window.contentView = nil } }
        let root = try XCTUnwrap(window.contentView)
        for (tab, labels) in [
            ("General", ["Text", "Font", "Size", "line spacing", "Cursor", "Terminal",
                         "On launch", "Reopen spaces", "Scrollback", "Tabs & spaces", "login shell", "Startup command",
                         "Vertical tabs", "Show sidebar with one space", "Automatic tab names",
                         "Security", "no clipboard writes", "Dispatch", "Import & export", "Troubleshooting"]),
            ("Theme", ["Colors", "Follow system", "light or dark, as macOS is", "Appearance", "opacity, contrast, animations and glass",
                       "Color scheme", "Dark", "Light", "Dispatch", "Fun", "Your color schemes"]),
            ("Keyboard", ["Number keys", "Spaces", "Tabs", "Splits", "Key bindings", "Prefix keys", "Dictate", "Option as Alt"]),
            ("Features", ["Chat mode", "coding agent CLIs as chat", "Tmux", "open sessions as native spaces", "Files", "git commits", "Remote helper", "uploads to ~/.dispatch", "Dictation", "always local & on-device", "Notifications"]),
            ("Hosts", ["Hosts", "This Mac"])
        ] {
            if tab != "General" { try await PresentationTestSupport.selectSettingsTab(tab, in: window) }
            else {
                try await TestSupport.eventually {
                    !PresentationTestSupport.accessibilityFrames(label: "Tabs & spaces", in: window).isEmpty
                }
                let options = try XCTUnwrap(PresentationTestSupport.accessibilityFrames(label: "Tabs & spaces", in: window).first)
                try PresentationTestSupport.click(window, at: NSPoint(x: options.midX, y: options.midY))
                try await TestSupport.eventually {
                    PresentationTestSupport.views(of: NSPopUpButton.self, in: root)
                        .contains { $0.accessibilityIdentifier() == "settings-dropdown-Scrollback" }
                }
            }
            var snapshots = [try await capture(window, "settings-\(tab)")]
            var text = try snapshots[0].text()
            let scroll = try XCTUnwrap(PresentationTestSupport.views(of: NSScrollView.self, in: root).first { !$0.isHiddenOrHasHiddenAncestor })
            let document = try XCTUnwrap(scroll.documentView)
            let bottom = max(0, document.bounds.height - scroll.contentView.bounds.height)
            var offset: CGFloat = 0
            while offset < bottom {
                offset = min(bottom, offset + max(1, scroll.contentView.bounds.height * 0.75))
                scroll.contentView.scroll(to: NSPoint(x: 0, y: offset))
                scroll.reflectScrolledClipView(scroll.contentView)
                snapshots.append(try await capture(window, "settings-\(tab)-scroll"))
                text += "\n" + (try snapshots.last!.text())
            }
            // Check the already-recognized pass-1 text across all scroll pages before triggering variant retries.
            for label in labels {
                XCTAssertTrue(try text.contains(label) || snapshots.contains { try $0.reads([label]) }, "Missing \(label) in \(tab):\n\(text)")
            }
            if tab == "General" {
                XCTAssertFalse(text.contains("Option as Alt"), "Keyboard behaviour lives under Keyboard")
                XCTAssertFalse(text.contains("Remote hosts"), "Hosts have their own page")
                XCTAssertFalse(text.contains("Colorblind-friendly"), "Colors live under Theme")
                XCTAssertFalse(text.contains("Improve text contrast"), "Text contrast lives under Theme › Appearance")
                XCTAssertFalse(text.contains("Liquid Glass"), "Liquid Glass lives under Theme › Appearance")
                XCTAssertFalse(text.contains("Same as code follows"), "Chat font starts folded under Font")
                XCTAssertFalse(text.contains("terminal rows and chat lines"), "Line spacing starts folded under Size")
                XCTAssertFalse(text.contains("Space size"), "There is no Space size")
                XCTAssertFalse(text.contains("Open tmux sessions"), "Whole features live under Features")
                XCTAssertFalse(text.contains("Drag and drop"), "Files settings live under Features")
                XCTAssertFalse(text.contains("dock badge and banner"), "Notifications live under Features")
                XCTAssertFalse(text.contains("via OSC 52"), "Security starts collapsed")
                XCTAssertFalse(text.contains("Kitty graphics"), "Security starts collapsed")
            }
            if tab == "Theme" {
                XCTAssertFalse(text.contains("Terminal opacity"), "Appearance starts collapsed")
                XCTAssertFalse(text.contains("Improve text contrast"), "Appearance starts collapsed")
                XCTAssertFalse(text.contains("Colorblind-friendly"), "Appearance starts collapsed")
            }
            if tab == "Features" {
                XCTAssertFalse(text.contains("Auto-confirm"), "Card options start folded")
                XCTAssertFalse(text.contains("Wake words"), "Card options start folded")
            }
            if tab == "Hosts" {
                XCTAssertFalse(text.contains("coding agent CLIs as chat"), "Chat mode lives under Features")
                XCTAssertFalse(text.contains("Auto-confirm"), "The remote helper lives under Features")
            }
            if tab == "Keyboard" {
                // OCR misreads ⌃ and ⌘; the recorders report their shortcuts to accessibility.
                let recorders = PresentationTestSupport.views(of: KeyGroupRecorder.RecorderView.self, in: root)
                XCTAssertEqual(recorders.map { $0.accessibilityValue() as? String }, ["⇧⌘1…9", "⌘1…9", "⌃1…4, 6, 8"])
            }
        }
        XCTAssertFalse(FileManager.default.fileExists(atPath: directory.appendingPathComponent("settings.json").path), "Opening Settings must not save or change preferences")
    }

    func testSettingsListsDisconnectedHostIntegrationsAndResetsAll() async throws {
        try DesktopTestSupport.requireUnlocked()
        AppFont.register()
        let directory = System.temporary.appendingPathComponent(System.uuid().uuidString)
        defer { AppReplay.retire { try? FileManager.default.removeItem(at: directory) } }
        let store = SettingsStore(file: directory.appendingPathComponent("settings.json"))
        let permissions = SSHIntegrationPermissions(defaults: nil)
        let scopes = [
            HostIntegrationScope(executable: "/usr/bin/ssh", destination: "build.example", configuration: "hostname build.example\nuser alice\n")!,
            HostIntegrationScope(executable: "/usr/bin/ssh", destination: "build.example", configuration: "hostname build.example\nuser bob\n")!,
            HostIntegrationScope(executable: "/usr/bin/ssh", destination: "archive.example", configuration: "hostname archive.example\nuser carol\n")!
        ]
        for (scope, profile) in zip(scopes, [HostIntegrationProfile.full, .statistics, .ordinary]) {
            permissions.save(.init(profile: profile), for: scope)
        }
        var revoked: Set<String> = []
        permissions.onChange = { scope, grant in
            XCTAssertEqual(grant.profile, .ordinary)
            revoked.insert(scope.key)
        }
        // Fits a 1280×832 desktop, so clicks land on screen; the page scrolls.
        let window = NSWindow(contentRect: NSRect(x: 0, y: 0, width: 560, height: 700), styleMask: [.titled], backing: .buffered, defer: false)
        window.isReleasedWhenClosed = false
        var resets = 0
        var connected = true
        let root = NSHostingView(rootView: SettingsView(store: store, workspace: Workspace(), sshPermissions: permissions,
            hasActiveSSHConnections: { connected }, resetSSHState: { resets += 1 }))
        window.contentView = root
        NSApp.activate(ignoringOtherApps: true)
        window.makeKeyAndOrderFront(nil)
        defer { AppReplay.retire { window.close(); window.contentView = nil } }
        func click(_ title: String, in snapshot: PresentationTestSupport.Snapshot) throws {
            // 40a2a2d variant-aware reading: same retries and tiles as Snapshot.reads.
            let box = try XCTUnwrap(snapshot.box(of: title), title)
            let point = NSPoint(x: box.midX * root.bounds.width, y: (root.isFlipped ? 1 - box.midY : box.midY) * root.bounds.height)
            try PresentationTestSupport.click(window, at: root.convert(point, to: nil))
        }
        try click("Hosts", in: await capture(window, "settings-host-list-tabs"))
        // The hosts list ends the page.
        @MainActor func scrollToBottom() throws {
            let scroll = try XCTUnwrap(PresentationTestSupport.views(of: NSScrollView.self, in: root).first { !$0.isHiddenOrHasHiddenAncestor })
            let document = try XCTUnwrap(scroll.documentView)
            scroll.contentView.scroll(to: NSPoint(x: 0, y: max(0, document.bounds.height - scroll.contentView.bounds.height)))
            scroll.reflectScrolledClipView(scroll.contentView)
        }
        // SwiftUI can reset the scroll position during layout; retry until the
        // last listed login is on screen (logins sort by host, then account: bob@build.example).
        try await TestSupport.eventually {
            try scrollToBottom()
            return try await PresentationTestSupport.capture(window).text().lowercased().contains("bob")
        }
        let snapshot = try await capture(window, "settings-host-integrations")
        // Vision may insert a space after punctuation in monospaced hostnames.
        let text = try snapshot.text().lowercased().replacingOccurrences(of: ". ", with: ".")
        for label in ["this mac", "reset all", "other logins", "plain ssh", "stats", "files", "alice", "bob", "carol", "build.example", "archive.example"] {
            XCTAssertTrue(text.contains(label), text)
        }
        // All entries remain listed even though this workspace has no remote hosts.
        XCTAssertEqual(permissions.entries.count, 3)
        try click("Reset all", in: snapshot)
        try await TestSupport.eventually { window.attachedSheet != nil }
        let sheet = try XCTUnwrap(window.attachedSheet)
        let cancel = try XCTUnwrap(PresentationTestSupport.views(of: NSButton.self, in: XCTUnwrap(sheet.contentView)).first { $0.title == "Cancel" })
        cancel.performClick(nil)
        try await TestSupport.eventually { window.attachedSheet == nil }
        XCTAssertEqual(resets, 0)
        XCTAssertEqual(permissions.entries.count, 3)
        try click("Reset all", in: await capture(window, "settings-host-reset-cancelled"))
        try await TestSupport.eventually { window.attachedSheet != nil }
        let confirm = try XCTUnwrap(PresentationTestSupport.views(of: NSButton.self, in: XCTUnwrap(window.attachedSheet?.contentView)).first { $0.title == "Forget All" })
        confirm.performClick(nil)
        try await TestSupport.eventually { permissions.entries.isEmpty }
        XCTAssertEqual(resets, 1)
        XCTAssertEqual(revoked, Set(scopes.map(\.key)))
        connected = false
        try scrollToBottom()
        let emptySnapshot = try await capture(window, "settings-host-integrations-empty")
        let empty = try emptySnapshot.text()
        XCTAssertFalse(empty.lowercased().contains("carol"), empty)
        // With nothing listed or connected, Reset all still asks: offline hosts' spaces would go too.
        try click("Reset all", in: emptySnapshot)
        try await TestSupport.eventually { window.attachedSheet != nil }
        let again = try XCTUnwrap(PresentationTestSupport.views(of: NSButton.self, in: XCTUnwrap(window.attachedSheet?.contentView)).first { $0.title == "Forget All" })
        again.performClick(nil)
        try await TestSupport.eventually { resets == 2 }
        try await TestSupport.eventually { window.attachedSheet == nil }
        XCTAssertFalse(FileManager.default.fileExists(atPath: directory.appendingPathComponent("settings.json").path))
    }

    func testSettingsFitsGeneralPageAndPreservesVerticalResizing() async throws {
        try DesktopTestSupport.requireUnlocked()
        let directory = System.temporary.appendingPathComponent(System.uuid().uuidString)
        defer { AppReplay.retire { try? FileManager.default.removeItem(at: directory) } }
        let controller = AppDelegate(settings: SettingsStore(file: directory.appendingPathComponent("settings.json")))
        let existing = Set(NSApp.windows.map(\.windowNumber))
        controller.showSettings()
        let window = try XCTUnwrap(NSApp.windows.first { !existing.contains($0.windowNumber) && $0.title == "Settings" })
        defer { AppReplay.retire { window.close(); window.contentView = nil } }
        XCTAssertTrue(window.styleMask.contains(.resizable))
        XCTAssertEqual(window.minSize.width, 560)
        XCTAssertEqual(window.maxSize.width, 560)
        XCTAssertGreaterThan(window.maxSize.height, window.minSize.height)
        try await TestSupport.eventually {
            guard let root = window.contentView,
                  let scroll = PresentationTestSupport.views(of: NSScrollView.self, in: root).first,
                  let document = scroll.documentView, let screen = window.screen else { return false }
            let text = try await PresentationTestSupport.capture(window, named: "settings-default-height").text()
            let fitsPage = document.bounds.height <= scroll.contentView.bounds.height + 1
            let fillsScreen = window.frame.height >= screen.visibleFrame.height - 2
            return (fitsPage || fillsScreen)
                // Settings opens on General.
                && text.contains("Font") && text.contains("Tabs & spaces")
                // The last row (the Dispatch card's Troubleshooting) is below the fold only when a
                // short screen caps the window.
                && (!fitsPage || text.contains("Troubleshooting"))
                && !text.contains("Improve text contrast")
                && window.frame.height <= screen.visibleFrame.height + 2
        }
        _ = try await capture(window, "settings-default-height")
        let initial = window.frame
        var resized = initial
        // The fitted window may already fill the screen, so the manual resize shrinks it.
        resized.size.height = max(window.minSize.height, initial.height - 120)
        resized.origin.y -= resized.height - initial.height
        window.setFrame(resized, display: true)
        _ = try await capture(window, "settings-resized-height")
        XCTAssertLessThan(window.frame.height, initial.height)
        XCTAssertEqual(window.frame.height, resized.height, accuracy: 1, "Initial fitting must not undo a manual resize")
        XCTAssertEqual(window.frame.width, initial.width)
        window.close()
        controller.showSettings()
        _ = try await capture(window, "settings-reopened-height")
        XCTAssertEqual(window.frame.height, resized.height, accuracy: 1, "Reopening must preserve the user's height")
    }

    func testTypingNauticalCodeInSettingsUnlocksAndAppliesNautical() async throws {
        // Unlocking applies Nautical through Settings, which reaches the shared runtime and theme stores.
        let restoreRuntime = TestSupport.preserveRuntime()
        defer { AppReplay.retire { restoreRuntime() } }
        try DesktopTestSupport.requireUnlocked()
        let directory = System.temporary.appendingPathComponent(System.uuid().uuidString)
        defer { AppReplay.retire { try? FileManager.default.removeItem(at: directory) } }
        let originalUnlock = SidebarThemeStore.shared.nauticalUnlocked
        defer { AppReplay.retire { SidebarThemeStore.shared.nauticalUnlocked = originalUnlock } }
        SidebarThemeStore.shared.nauticalUnlocked = false
        let settings = SettingsStore(file: directory.appendingPathComponent("settings.json"))
        let controller = AppDelegate(settings: settings)
        let existing = Set(NSApp.windows.map(\.windowNumber))
        controller.showSettings()
        let window = try XCTUnwrap(NSApp.windows.first { !existing.contains($0.windowNumber) && $0.title == "Settings" })
        defer { AppReplay.retire { window.close(); window.contentView = nil } }
        // Follow system is on Theme's page; Nautical's switch shows only once unlocked.
        try await PresentationTestSupport.selectSettingsTab("Theme", in: window)
        func shows(_ identifier: String) -> Bool { !PresentationTestSupport.accessibilityFrames(identifier, in: window).isEmpty }
        try await TestSupport.eventually { shows("settings-follow-system") }
        XCTAssertFalse(shows("settings-nautical"))
        func type(_ text: String, in target: NSWindow) {
            for character in text {
                NSApp.postEvent(TerminalTestSupport.keyEvent(0, String(character), in: target), atStart: false)
            }
        }
        // Another window's keystrokes and a near miss leave it hidden.
        let other = NSWindow(contentRect: NSRect(x: 0, y: 0, width: 200, height: 100), styleMask: [.titled], backing: .buffered, defer: false)
        other.isReleasedWhenClosed = false
        defer { AppReplay.retire { other.close() } }
        type(AppTheme.nauticalCode, in: other)
        window.makeKeyAndOrderFront(nil)
        type("dispatch.yacht", in: window)
        try await Task.sleep(for: .milliseconds(300))
        XCTAssertFalse(SidebarThemeStore.shared.nauticalUnlocked)
        XCTAssertEqual(settings.values.appTheme, .automatic)
        XCTAssertFalse(shows("settings-nautical"))
        type("x" + AppTheme.nauticalCode.uppercased(), in: window)
        try await TestSupport.eventually {
            SidebarThemeStore.shared.nauticalUnlocked && settings.values.appTheme == .nautical
                && shows("settings-nautical") && SidebarThemeStore.shared.current == .nautical
        }
        XCTAssertEqual(window.appearance?.name, .darkAqua)
        _ = try await capture(window, "settings-nautical")
    }

    private func selectCPU(in window: NSWindow, waitForExpansion: Bool = true) async throws {
        try await Task.sleep(for: .milliseconds(300))
        let root = try XCTUnwrap(window.contentView)
        // The load detail avoids OCR ambiguity between Latin and Cyrillic CPU labels.
        let snapshot = try await PresentationTestSupport.capture(window, named: "before-select-cpu", in: "stats-validation")
        let observed = try snapshot.text()
        let label = try XCTUnwrap(try snapshot.recognizedText()
            .first { $0.topCandidates(1).first?.string.contains("load") == true }, observed)
        let box = label.boundingBox
        try PresentationTestSupport.click(window, at: root.convert(NSPoint(x: box.midX * root.bounds.width,
            y: (root.isFlipped ? 1 - box.midY : box.midY) * root.bounds.height), to: nil))
        if waitForExpansion { try await Task.sleep(for: .milliseconds(350)) }
    }

    private func capture(_ window: NSWindow, _ name: String) async throws -> PresentationTestSupport.Snapshot {
        try await Task.sleep(for: .milliseconds(300))
        return try await PresentationTestSupport.capture(window, named: name)
    }
}

extension SettingsStatsPresentationTests {
    func testStatisticsPopoverDoesNotEnlargeItsHostingWindow() async throws {
        try DesktopTestSupport.requireUnlocked()
        let provider = RemoteProcessProvider(), store = SSHStatisticsStore.shared
        let record = HostRecord(id: .authenticated(provider.host), name: "Statistics test", destinations: [], order: 0)
        let key = try XCTUnwrap(store.register(provider, grant: .init(profile: .statistics), hostID: record.id))
        defer { AppReplay.retire { store.remove(provider.id) } }
        let entry = try XCTUnwrap(store.series[key])
        entry.state = .ready
        entry.processes = [.init(id: 1, name: "yes", cpu: 99.9, memory: 1024)]
        for size: CGFloat in [12.5, 22] {
            let typography = AppTypography(contentSize: size)
            let window = NSWindow(contentRect: NSRect(x: 0, y: 0, width: 480, height: 450),
                                  styleMask: [.titled], backing: .buffered, defer: false)
            window.isReleasedWhenClosed = false
            defer { window.orderOut(nil); window.contentView = nil }
            window.contentView = NSHostingView(rootView: HostStatsView(host: record, preferred: provider.id, samplesAutomatically: false)
                .environment(\.appTypography, typography))
            window.orderFront(nil)
            try await selectCPU(in: window)
            let root = try XCTUnwrap(window.contentView)
            root.layoutSubtreeIfNeeded()
            XCTAssertLessThanOrEqual(root.bounds.height, ceil(typography.popoverHeight(620)),
                                     "The hosting window retained a compressed-width minimum: \(window.contentMinSize)")
        }
    }

    private final class RemoteProcessProvider: SSHStatisticsSampling {
        let id = SSHConnectionID()
        let scope = HostIntegrationScope(executable: "/usr/bin/ssh", destination: System.uuid().uuidString, configuration: "user fixture")!
        let host = System.uuid().uuidString
        let uid: UInt32 = 1000
        let supportsStatistics = true
        func measuredSample() async throws -> SSHStatisticsSample? {
            SSHStatisticsSample(date: System.date(), counters: .init(memoryTotal: 8_589_934_592, memoryUsed: 4_294_967_296, load: [0.5, 0.5, 0.5]))
        }
        func disks() async throws -> [SSHStatisticsDisk] { [] }
    }
    func testProcessSamplingDoesNotChangePopupContentHeight() async throws {
        let provider = RemoteProcessProvider(), store = SSHStatisticsStore.shared
        let record = HostRecord(id: .authenticated(provider.host), name: "Height fixture", destinations: [], order: 0)
        let key = try XCTUnwrap(store.register(provider, grant: .init(profile: .statistics), hostID: record.id))
        defer { AppReplay.retire { store.remove(provider.id) } }
        let entry = try XCTUnwrap(store.series[key]); entry.state = .ready
        let window = NSWindow(contentRect: NSRect(x: 0, y: 0, width: 356, height: 500), styleMask: [.titled], backing: .buffered, defer: false)
        window.isReleasedWhenClosed = false
        defer { AppReplay.retire { window.orderOut(nil); window.contentView = nil } }
        window.orderFront(nil)
        let rows: [HostProcess] = (1...3).map { .init(id: $0, name: "worker-\($0)", cpu: Double($0), memory: 1024) }
        let unknown: [HostProcess] = rows.map { .init(id: $0.id, name: $0.name, cpu: nil, memory: $0.memory) }
        for size: CGFloat in [12.5, 22] {
            entry.processes = nil
            let host = NSHostingView(rootView: HostStatsView(host: record, preferred: provider.id, samplesAutomatically: false, showsIdentity: false)
                .environment(\.appTypography, AppTypography(contentSize: size)))
            window.contentView = host
            try await Task.sleep(for: .milliseconds(100))
            let collapsedHeight = host.fittingSize.height
            window.setContentSize(NSSize(width: 356, height: collapsedHeight))
            host.layoutSubtreeIfNeeded()
            // This embedded view starts with the CPU metric in its top-left corner.
            try PresentationTestSupport.click(window, at: host.convert(NSPoint(x: 30,
                y: host.isFlipped ? 20 : host.bounds.height - 20), to: nil))
            try await Task.sleep(for: .milliseconds(100))
            let initialHeight = host.fittingSize.height
            XCTAssertGreaterThan(initialHeight, collapsedHeight)
            window.setContentSize(NSSize(width: 356, height: initialHeight))
            for processes: [HostProcess]? in [[], unknown, Array(rows.prefix(1)), Array(rows.prefix(2)), rows, nil] {
                entry.processes = processes
                try await Task.sleep(for: .milliseconds(75))
                host.layoutSubtreeIfNeeded()
                XCTAssertEqual(host.fittingSize.height, initialHeight, accuracy: 0.5,
                    "Process availability/count must not resize the popup at font size \(size)")
            }
        }
    }

    func testRemotePartialProcessesShowMemoryBeforeCPUAndRetainStaleRows() async throws {
        try DesktopTestSupport.requireUnlocked()
        let provider = RemoteProcessProvider(), store = SSHStatisticsStore.shared
        let record = HostRecord(id: .authenticated(provider.host), name: "Remote fixture", destinations: [], order: 0)
        let key = try XCTUnwrap(store.register(provider, grant: .init(profile: .statistics), hostID: record.id))
        defer { AppReplay.retire { store.remove(provider.id) } }
        let entry = try XCTUnwrap(store.series[key])
        entry.state = .ready; entry.processesPartial = true
        entry.processes = (1...4).map { .init(id: $0, name: "memory-worker-\($0)", cpu: nil, memory: UInt64($0) * 1_073_741_824) }
        let window = NSWindow(contentRect: NSRect(x: 0, y: 0, width: 460, height: 440), styleMask: [.titled], backing: .buffered, defer: false)
        window.isReleasedWhenClosed = false
        defer { AppReplay.retire { window.orderOut(nil); window.contentView = nil } }
        window.contentView = NSHostingView(rootView: HostStatsView(host: record, preferred: provider.id, samplesAutomatically: false))
        window.makeKeyAndOrderFront(nil)
        try await Task.sleep(for: .milliseconds(150))
        try await selectCPU(in: window)
        try await Task.sleep(for: .milliseconds(150))
        let first = try await PresentationTestSupport.capture(window, named: "remote-partial-unknown-cpu", in: "stats-validation")
        XCTAssertTrue(try first.text().contains("partial")); XCTAssertTrue(try first.text().contains("Measuring process CPU"))
        let root = try XCTUnwrap(window.contentView)
        let label = try XCTUnwrap(try first.recognizedText().first { $0.topCandidates(1).first?.string == "MEMORY" })
        let box = label.boundingBox
        try PresentationTestSupport.click(window, at: root.convert(NSPoint(x: box.midX * root.bounds.width,
            y: (root.isFlipped ? 1 - box.midY : box.midY) * root.bounds.height), to: nil))
        try await Task.sleep(for: .milliseconds(350))
        let memory = try await PresentationTestSupport.capture(window, named: "remote-partial-memory", in: "stats-validation").text()
        XCTAssertTrue(memory.contains("memory-worker-4"), memory); XCTAssertTrue(memory.contains("memory-worker-2"), memory)
        XCTAssertFalse(memory.contains("memory-worker-1"))
        entry.state = .stale
        try await Task.sleep(for: .milliseconds(100))
        let stale = try await PresentationTestSupport.capture(window).text()
        XCTAssertTrue(stale.contains("Disconnected or paused")); XCTAssertTrue(stale.contains("memory-worker-4"))
        entry.processes = nil; entry.processesPartial = false; entry.state = .ready
        try await Task.sleep(for: .milliseconds(100))
        let visible = try await PresentationTestSupport.capture(window).text()
        XCTAssertTrue(visible.contains("Process data unavailable"))
    }
}

// At the end of the file: replays mark test steps by source line, so lines added above a recorded step stall it.
extension SettingsStatsPresentationTests {
    /// Source Code Pro, this Mac's monospaced fonts, a separator, then the rest of Dispatch's own.
    func assertFontMenuOrder() throws {
        let menu = SettingsView.fontMenuChoices
        let separator = try XCTUnwrap(menu.firstIndex(of: SettingsDropdown.separator))
        XCTAssertEqual(menu.first, "Source Code Pro")
        XCTAssertEqual(menu.filter { $0 == "Source Code Pro" }.count, 1)
        XCTAssertTrue(menu[1..<separator].allSatisfy { !AppFont.bundledFamilies.contains($0) }, "installed fonts before the separator")
        XCTAssertTrue(menu[(separator + 1)...].allSatisfy(AppFont.bundledFamilies.contains), "Dispatch's fonts after it")
        XCTAssertTrue(menu.contains("Hasklig") && menu.contains("JetBrains Mono"))
        XCTAssertEqual(Set(menu).subtracting([SettingsDropdown.separator]), Set(SettingsView.terminalFontFamilies))
    }
}

// At the end of the file: replays mark test steps by source line, so lines added above a recorded step stall it.
extension SettingsStatsPresentationTests {
    /// A sidebar host glyph shows the connection only: its host's latency stays on the background cadence until the
    /// popover, whose header shows the number, is on screen, and returns to it when the popover closes.
    func testHostGlyphLeavesLatencyInTheBackgroundUntilItsPopoverShows() async throws {
        try DesktopTestSupport.requireUnlocked()
        AppFont.register()
        let provider = GlyphLatencyProvider(), store = SSHStatisticsStore.shared
        let host = HostRecord(id: .authenticated(System.uuid().uuidString), name: "glyph-fixture", hostname: "glyph-fixture",
                              system: .init(os: "Linux", distribution: "debian", name: "Debian 13"),
                              destinations: ["ops@glyph-fixture.test"], order: 0)
        let key = try XCTUnwrap(store.register(provider, grant: .init(profile: .statistics), hostID: host.id))
        let entry = try XCTUnwrap(store.series[key])
        let toggle = GlyphPopoverToggle()
        let window = NSWindow(contentRect: NSRect(x: 0, y: 0, width: 200, height: 60), styleMask: [.titled], backing: .buffered, defer: false)
        window.isReleasedWhenClosed = false
        window.contentView = NSHostingView(rootView: GlyphPopoverFixture(host: host, preferred: provider.id, toggle: toggle))
        NSApp.activate(ignoringOtherApps: true)
        window.makeKeyAndOrderFront(nil)
        defer {
            toggle.presented = false
            window.close(); window.contentView = nil
            store.remove(provider.id); store.reset(host.id)
        }
        // Connecting opens one push stream; the glyph on screen subscribes nothing.
        try await TestSupport.eventually { provider.tripSubscriptions == 1 && entry.latency.state == .ready }
        try await TestSupport.pause(for: .milliseconds(300))
        XCTAssertTrue(entry.latencySubscriptions.isEmpty, "A host glyph must not subscribe latency")
        XCTAssertEqual(provider.tripSubscriptions, 1)
        toggle.presented = true
        try await TestSupport.eventually { !entry.latencySubscriptions.isEmpty && !entry.subscriptions.isEmpty }
        XCTAssertEqual(provider.tripSubscriptions, 1)
        // A closed popover keeps its view in a hidden window: its latency and stats subscriptions must still end.
        toggle.presented = false
        try await TestSupport.eventually(diagnostic: "latency \(entry.latencySubscriptions.count), stats \(entry.subscriptions.count), "
                                         + "windows \(NSApp.windows.map { "\(type(of: $0)) visible=\($0.isVisible)" })") {
            entry.latencySubscriptions.isEmpty && entry.subscriptions.isEmpty
        }
        // Shown again, it subscribes again while keeping the single push stream.
        toggle.presented = true
        try await TestSupport.eventually { !entry.latencySubscriptions.isEmpty && !entry.subscriptions.isEmpty }
        XCTAssertEqual(provider.tripSubscriptions, 1)
    }
}

@MainActor @Observable private final class GlyphPopoverToggle { var presented = false }

private struct GlyphPopoverFixture: View {
    let host: HostRecord
    let preferred: SSHConnectionID
    @Bindable var toggle: GlyphPopoverToggle

    var body: some View {
        HostGlyph(host: host)
            .frame(width: 160, height: 40)
            .popover(isPresented: $toggle.presented, arrowEdge: .bottom) {
                HostInformationView(host: host, state: .connected, preferred: preferred).fittedPopoverPresentation()
            }
    }
}

@MainActor private final class GlyphLatencyProvider: SSHStatisticsSampling {
    let id = SSHConnectionID()
    let scope = HostIntegrationScope(executable: "/usr/bin/ssh", destination: "glyph-fixture", configuration: "hostname glyph-fixture\nuser ops\n")!
    let host = "glyph-latency-fixture"
    let uid: UInt32 = 1000
    let supportsStatistics = true
    var tripSubscriptions = 0
    func trips() -> AsyncStream<UInt32?>? {
        tripSubscriptions += 1
        return AsyncStream(bufferingPolicy: .bufferingNewest(1)) { $0.yield(12) }
    }
    func measuredSample() async throws -> SSHStatisticsSample? {
        SSHStatisticsSample(date: System.date(), counters: .init(memoryTotal: 8_589_934_592, memoryUsed: 4_294_967_296, load: [1.25]))
    }
    func disks() async throws -> [SSHStatisticsDisk] { [] }
}
