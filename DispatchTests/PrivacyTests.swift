import Carbon.HIToolbox
import TermApple
import UserNotifications
import XCTest
@testable import DispatchApp

/// What Dispatch keeps from other apps, the lock screen and other people: keystrokes, banners, a program's clipboard
/// writes and its own files.
@MainActor final class PrivacyTests: RecordedCase {
    /// Off by default, so other apps keep their Option-only hotkeys; a choice already saved stays. On, engaged only
    /// while Dispatch is the active app, and released when either ends.
    func testSecureKeyboardEntryFollowsTheSettingAndTheActiveApp() throws {
        XCTAssertFalse(Preferences().secureKeyboardEntry)
        XCTAssertFalse(try JSONDecoder().decode(Preferences.self, from: Data("{}".utf8)).secureKeyboardEntry)
        var on = Preferences(); on.secureKeyboardEntry = true
        XCTAssertTrue(try JSONDecoder().decode(Preferences.self, from: JSONEncoder().encode(on)).secureKeyboardEntry)

        let (enabled, active) = (SecureKeyboardEntry.enabled, SecureKeyboardEntry.active)
        defer { AppReplay.retire { (SecureKeyboardEntry.enabled, SecureKeyboardEntry.active) = (enabled, active) } }
        (SecureKeyboardEntry.enabled, SecureKeyboardEntry.active) = (false, false)
        SecureKeyboardEntry.enabled = true
        XCTAssertFalse(SecureKeyboardEntry.engaged, "Another app is active")
        SecureKeyboardEntry.active = true
        XCTAssertTrue(SecureKeyboardEntry.engaged)
        XCTAssertTrue(IsSecureEventInputEnabled())
        SecureKeyboardEntry.active = false
        XCTAssertFalse(SecureKeyboardEntry.engaged, "Released for the app that became active")
        SecureKeyboardEntry.active = true
        SecureKeyboardEntry.enabled = false
        XCTAssertFalse(SecureKeyboardEntry.engaged)
    }

    /// With the setting off, a password prompt in the focused terminal still engages it, for as long as the prompt
    /// lasts and only while Dispatch is active; another terminal losing focus changes nothing.
    func testSecureKeyboardEntryEngagesAtAPasswordPromptWithTheSettingOff() async throws {
        let (enabled, active) = (SecureKeyboardEntry.enabled, SecureKeyboardEntry.active)
        final class Owner {}
        let (terminal, other) = (Owner(), Owner())
        defer {
            SecureKeyboardEntry.blur(terminal)
            (SecureKeyboardEntry.enabled, SecureKeyboardEntry.active) = (enabled, active)
        }
        (SecureKeyboardEntry.enabled, SecureKeyboardEntry.active) = (false, true)
        var prompt = false
        SecureKeyboardEntry.focus(terminal) { prompt }
        XCTAssertFalse(SecureKeyboardEntry.engaged, "No password is being asked for")
        prompt = true
        try await TestSupport.eventually { SecureKeyboardEntry.engaged }
        XCTAssertTrue(IsSecureEventInputEnabled())
        SecureKeyboardEntry.blur(other)
        XCTAssertTrue(SecureKeyboardEntry.engaged, "Focus left a terminal that did not have it")
        SecureKeyboardEntry.active = false
        XCTAssertFalse(SecureKeyboardEntry.engaged, "Released for the app that became active")
        SecureKeyboardEntry.active = true
        XCTAssertTrue(SecureKeyboardEntry.engaged)
        prompt = false
        try await TestSupport.eventually { !SecureKeyboardEntry.engaged }
        prompt = true
        SecureKeyboardEntry.blur(terminal)
        XCTAssertFalse(SecureKeyboardEntry.engaged, "The prompt's terminal lost the keyboard")
    }

    /// A password prompt is what `getpass` leaves on the tty: lines collected, nothing echoed. A raw TUI is not one.
    func testPasswordInputIsCanonicalModeWithoutEcho() throws {
        var (master, slave) = (Int32(-1), Int32(-1))
        XCTAssertEqual(openpty(&master, &slave, nil, nil, nil), 0)
        defer { close(master); close(slave) }
        var modes = termios()
        XCTAssertEqual(tcgetattr(slave, &modes), 0)
        XCTAssertFalse(Pty.passwordInput(master), "A new tty echoes")
        modes.c_lflag &= ~tcflag_t(ECHO)
        XCTAssertEqual(tcsetattr(slave, TCSANOW, &modes), 0)
        XCTAssertTrue(Pty.passwordInput(master))
        modes.c_lflag &= ~tcflag_t(ICANON)
        XCTAssertEqual(tcsetattr(slave, TCSANOW, &modes), 0)
        XCTAssertFalse(Pty.passwordInput(master), "Raw mode: a full-screen program")
        XCTAssertFalse(Pty.passwordInput(-1))
    }

    /// With previews hidden, a banner says only that an agent needs you: neither the pane, its folder nor the reply.
    func testHiddenNotificationPreviewsShowOnlyAPlaceholder() {
        let category = AttentionCoordinator.category
        XCTAssertEqual(category.hiddenPreviewsBodyPlaceholder, "An agent needs you")
        XCTAssertFalse(category.options.contains(.hiddenPreviewsShowTitle))
        XCTAssertFalse(category.options.contains(.hiddenPreviewsShowSubtitle))
    }

    /// A program's clipboard write is the text, marked concealed for clipboard managers.
    func testProgramClipboardWritesAreConcealed() throws {
        let pasteboard = NSPasteboard(name: NSPasteboard.Name("dispatch-test-" + System.uuid().uuidString))
        defer { AppReplay.retire { pasteboard.releaseGlobally() } }
        TerminalClipboard.concealed("hunter2", on: pasteboard)
        XCTAssertEqual(pasteboard.string(forType: .string), "hunter2")
        XCTAssertTrue(pasteboard.types?.contains(TerminalClipboard.concealedType) == true)
    }

    func testHistoryInteroperabilityAndIntegrity() throws {
        let root = System.temporary.appendingPathComponent(System.uuid().uuidString)
        defer { try? FileManager.default.removeItem(at: root) }
        let url = root.appendingPathComponent("decisions.tsv")
        let when = Date(timeIntervalSince1970: 1)
        let first = SafetyRecord(.approval, .allow, scope: "test-scope", operation: "fictional command", at: when)
        let one = try System.safetySnapshot(at: url, adding: first)
        XCTAssertEqual(one.head, "caf47082f4d61ab76bbe6bc538d8788e89d7d3c7b69245ac4fc10d4ef46e7f29")
        let edit = SafetyRecord(.host, .saved, scope: "studio", capabilities: ["udp", "file.read"], at: when)
        let two = try System.safetySnapshot(at: url, adding: edit)
        XCTAssertEqual(two.number, 2)
        XCTAssertTrue(two.lines[1].contains(one.head))
        XCTAssertTrue(two.lines[1].contains("file.read,udp"))
        let data = try Data(contentsOf: url)
        XCTAssertEqual(data, two.data)
        XCTAssertEqual(try FileManager.default.attributesOfItem(atPath: url.path)[.posixPermissions] as? Int, 0o600)
        let text = String(decoding: data, as: UTF8.self)
        for secret in ["test-scope", "fictional command", "studio"] { XCTAssertFalse(text.contains(secret)) }
        XCTAssertThrowsError(try SafetySnapshot(data.dropLast()))
        XCTAssertThrowsError(try SafetySnapshot(Data(data.dropFirst(one.data.count))))
        let changed = Data(text.replacingOccurrences(of: "allow", with: "deny").utf8)
        try changed.write(to: url)
        XCTAssertThrowsError(try System.safetySnapshot(at: url, adding: first))
        XCTAssertEqual(try Data(contentsOf: url), changed)
        XCTAssertTrue(try System.safetySnapshot(at: url, erase: true).lines.isEmpty)
        XCTAssertFalse(FileManager.default.fileExists(atPath: url.path))
    }

    func testHistoryRecordsEachApprovalOnlyOnce() async throws {
        let folder = System.temporary.appendingPathComponent(System.uuid().uuidString)
        defer { try? FileManager.default.removeItem(at: folder) }
        let history = SafetyHistory(file: folder.appendingPathComponent("decisions.tsv"))
        let approval = PendingApproval(key: "fictional", operation: "run example") { _ in }
        approval.resolve(.allow, history: history)
        approval.resolve(.deny, history: history)
        let expired = PendingApproval(key: "expired", operation: "unanswered") { _ in }
        expired.resolve(.expired, history: history)
        await history.flush()
        let saved = try await history.snapshot()
        XCTAssertEqual(saved.number, 1)
        XCTAssertTrue(saved.lines.first?.contains("\tapproval\tallow\t") == true)
    }

    func testHistoryRotationKeepsSequenceAndLinks() throws {
        var history = try SafetySnapshot(Data())
        let record = SafetyRecord(.approval, .deny, at: Date(timeIntervalSince1970: 2))
        for _ in 0...SafetySnapshot.limit { try history.append(record) }
        let checked = try SafetySnapshot(history.data)
        XCTAssertEqual(checked.lines.count, SafetySnapshot.limit)
        XCTAssertEqual(checked.head, history.head)
        XCTAssertEqual(checked.number, SafetySnapshot.limit + 1)
        XCTAssertThrowsError(try SafetySnapshot(Data((checked.lines[0] + "\n").utf8)))
    }

    /// Settings name the starting folder and shell: written owner-only, and an older readable file is narrowed on load.
    func testSettingsFileIsOwnerOnly() throws {
        let root = System.temporary.appendingPathComponent(System.uuid().uuidString)
        defer { AppReplay.retire { try? FileManager.default.removeItem(at: root) } }
        let file = root.appendingPathComponent("settings.json")
        func mode() throws -> Int? { (try FileManager.default.attributesOfItem(atPath: file.path)[.posixPermissions] as? NSNumber)?.intValue }
        try SettingsStore(file: file).save(Preferences())
        XCTAssertEqual(try mode(), 0o600)
        try FileManager.default.setAttributes([.posixPermissions: 0o644], ofItemAtPath: file.path)
        var preferences = Preferences(); preferences.cursorBlink = false
        try JSONEncoder().encode(preferences).write(to: file)
        try FileManager.default.setAttributes([.posixPermissions: 0o644], ofItemAtPath: file.path)
        XCTAssertFalse(SettingsStore(file: file).values.cursorBlink)
        XCTAssertEqual(try mode(), 0o600)
    }
}
