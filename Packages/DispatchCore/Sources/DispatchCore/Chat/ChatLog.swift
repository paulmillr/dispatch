import Foundation

/// The chat log: what happened to each message sent and each chat opened, so a failure can be counted and explained
/// afterwards. An entry has no message text, title, path, host, account or conversation id by construction: its fields
/// are fixed words, numbers and a reason code (`ChatLog.code`), and a chat is a token that means nothing outside the
/// run that wrote it. Kept on the device only (docs/security.md, Data stored on your Mac).
public struct ChatLogEntry: Codable, Equatable, Sendable {
    public enum Event: String, Codable, Sendable {
        /// A chat's subscription: asked for, answered, failed, its agent gone, its link gone.
        case opening, opened, openFailed, exited, linkLost
        /// A message or command: sent, written to the agent, refused with nothing typed, or maybe delivered.
        case send, sent, refused, uncertain
        /// A refusal that passes: the message waits in the queue and goes again, or gave up waiting.
        case waiting, gaveUp
        /// A message whose delivery was uncertain was found in the transcript.
        case settled
        /// A queued message the host could not take or paused.
        case uploadFailed, paused
        case stop, stopFailed, answerFailed
        /// The agent's turn, as the helper tells it.
        case busy, idle
        /// A state that lasted too long, and what trying again gave.
        case stuck, recovered
        /// The phone's terminal did not attach.
        case attachFailed
    }

    public var date: Date
    public var event: Event
    /// Which chat, for this run only.
    public var chat: String
    public var agent: String
    public var version: String?
    /// The agent runs on another machine.
    public var remote: Bool
    /// Why, as a code.
    public var code: String?
    /// How the message went ("prompt", "steer", "command", "queue"), or which state was stuck.
    public var mode: String?
    /// How long it took or lasted.
    public var ms: Int?
    /// Which try this was, from 1.
    public var attempt: Int?
}

public final class ChatLog: Sendable {
    /// A chat as the log names it.
    public struct Subject: Sendable {
        public let chat: UUID
        public let agent: String
        public let version: String?
        public let remote: Bool
        public init(chat: UUID, agent: String, version: String? = nil, remote: Bool) {
            (self.chat, self.agent, self.version, self.remote) = (chat, agent, version, remote)
        }
    }

    public static let name = "chat.jsonl"
    public static let previousName = "chat.previous.jsonl"

    public let directory: URL
    private let maximumBytes: Int
    private let queue = DispatchQueue(label: "yachts.dispatch.chat-log", qos: .utility)
    private let on: Locked<Bool>
    /// Mixed into each chat's token: the same chat has another token in the next run.
    private let salt = UInt64.random(in: .min ... .max)

    /// `maximumBytes`: the size at which the file becomes the previous one; two are kept.
    public init(directory: URL, enabled: Bool, maximumBytes: Int = 1 << 20) {
        self.directory = directory
        self.maximumBytes = max(1, maximumBytes)
        on = .init(enabled)
    }

    public var isEnabled: Bool {
        get { on.value }
        set { on.value = newValue }
    }

    public func record(_ event: ChatLogEntry.Event, _ subject: Subject, code: String? = nil, mode: String? = nil,
                       seconds: Double? = nil, attempt: Int? = nil) {
        guard isEnabled else { return }
        let entry = ChatLogEntry(
            date: Date(), event: event, chat: token(subject.chat), agent: Self.word(subject.agent) ?? "other",
            version: subject.version.flatMap(Self.version), remote: subject.remote, code: code.flatMap(Self.word),
            mode: mode.flatMap(Self.word),
            ms: seconds.flatMap { $0.isFinite ? Int(min(max($0, 0), 1_000_000) * 1000) : nil }, attempt: attempt)
        queue.async { [self] in append(entry) }
    }

    /// Everything recorded so far is in the file.
    public func flush() { queue.sync {} }

    /// Deletes both files.
    public func clear() {
        queue.sync {
            for name in [Self.name, Self.previousName] {
                try? FileManager.default.removeItem(at: directory.appendingPathComponent(name))
            }
        }
    }

    /// The files there are, older first.
    public var files: [URL] {
        flush()
        return [Self.previousName, Self.name].map { directory.appendingPathComponent($0) }
            .filter { FileManager.default.fileExists(atPath: $0.path) }
    }

    private func token(_ chat: UUID) -> String {
        // FNV-1a over the run's salt and the chat's id: only to tell chats of one run apart.
        var hash: UInt64 = 0xcbf2_9ce4_8422_2325 ^ salt
        for byte in chat.uuidString.utf8 { hash = (hash ^ UInt64(byte)) &* 0x100_0000_01b3 }
        return String(String(hash, radix: 16).suffix(8))
    }

    private func append(_ entry: ChatLogEntry) {
        let encoder = JSONEncoder()
        encoder.dateEncodingStrategy = .iso8601
        encoder.outputFormatting = [.sortedKeys]
        guard var line = try? encoder.encode(entry) else { return }
        line.append(0x0a)
        let manager = FileManager.default
        let current = directory.appendingPathComponent(Self.name)
        try? manager.createDirectory(at: directory, withIntermediateDirectories: true, attributes: [.posixPermissions: 0o700])
        let size = ((try? manager.attributesOfItem(atPath: current.path))?[.size] as? NSNumber)?.intValue ?? 0
        if size > 0, size + line.count > maximumBytes {
            let previous = directory.appendingPathComponent(Self.previousName)
            try? manager.removeItem(at: previous)
            try? manager.moveItem(at: current, to: previous)
        }
        if !manager.fileExists(atPath: current.path) {
            guard manager.createFile(atPath: current.path, contents: nil, attributes: [.posixPermissions: 0o600]) else { return }
            // Device backups leave it out, as the app's other files.
            var file = current, values = URLResourceValues()
            values.isExcludedFromBackup = true
            try? file.setResourceValues(values)
        }
        // A log that cannot be written is not a chat's failure: the entry is lost.
        guard let handle = try? FileHandle(forWritingTo: current) else { return }
        defer { try? handle.close() }
        _ = try? handle.seekToEnd()
        try? handle.write(contentsOf: line)
    }

    // MARK: Reasons

    /// A short word of lowercase letters, digits, `_`, `.` and `-`, else nil: free text never passes.
    static func word(_ text: String) -> String? {
        guard !text.isEmpty, text.utf8.count <= 40,
              text.utf8.allSatisfy({ (97...122).contains($0) || (48...57).contains($0) || [95, 46, 45].contains($0) }) else { return nil }
        return text
    }

    /// A version number's leading part ("2.1.355").
    static func version(_ text: String) -> String? {
        let number = text.prefix { $0.isASCII && ($0.isNumber || $0 == ".") }.prefix(16)
        return number.isEmpty ? nil : String(number)
    }

    /// What the helper answers when it has no code of its own: the operating system's error, by Rust's names.
    private static let system: [(String, String)] = [
        ("operation would block", "would_block"), ("entity not found", "not_found"), ("permission denied", "permission"),
        ("not connected", "not_connected"), ("broken pipe", "broken_pipe"), ("invalid input parameter", "invalid"),
        ("invalid data", "invalid_data"), ("entity already exists", "exists"), ("timed out", "timed_out"),
        ("connection reset", "reset"), ("unexpected end of file", "eof"), ("unsupported", "unsupported"),
    ]

    /// The reason in `text` ("busy: Input is already being sent") as its code alone.
    public static func code(reason text: String) -> String {
        if let head = text.split(separator: ":", maxSplits: 1, omittingEmptySubsequences: false).first, head.count < text.count,
           let code = word(String(head)) { return code }
        let lower = text.lowercased()
        return system.first { lower.hasPrefix($0.0) }.map { "system." + $0.1 } ?? "other"
    }

    /// Why something failed, as a code.
    public static func code(_ error: any Error) -> String {
        if error is CancellationError { return "cancelled" }
        if let failure = error as? HelperFailure {
            return failure.code == "helper" ? code(reason: failure.message) : word(failure.code) ?? "other"
        }
        return "other"
    }
}

/// A lock around one value (the package's deployment targets have no `Mutex`).
final class Locked<Value: Sendable>: @unchecked Sendable {
    private let lock = NSLock()
    private var held: Value
    init(_ value: Value) { held = value }
    var value: Value {
        get { lock.withLock { held } }
        set { lock.withLock { held = newValue } }
    }
}
