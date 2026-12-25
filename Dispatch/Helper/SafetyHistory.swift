import CryptoKit
import Foundation
import SwiftUI
import UniformTypeIdentifiers

/// A decision is evidence of the choice sent to the handler. Delivery and execution can still fail.
/// Only fixed event names, registry names, decisions and SHA-256 fingerprints go on disk.
struct SafetyRecord: Sendable {
    enum Event: String {
        // `previews` is no longer written (its setting is gone); a log that holds one must still read.
        case approval, side, host, trust, hook, localHook, clipboard, unsafePaste, paste, previews
        case automaticGrants, reconnect, refresh, terminalHistory, chatHistory, keyboard, helper, chat, integration
    }
    enum Choice: String { case allow, deny, terminal, session, saved, removed, enabled, disabled }
    let time: Int64
    let event: Event
    let choice: Choice
    let scope: String
    let operation: String
    let capabilities: [String]

    init(_ event: Event, _ choice: Choice, scope: String = "", operation: String = "",
         capabilities: [String] = [], at date: Date) {
        time = Int64(date.timeIntervalSince1970 * 1000)
        self.event = event
        self.choice = choice
        self.scope = scope
        self.operation = operation
        self.capabilities = capabilities
    }

    static func digest(_ text: String) -> String {
        let hex = Array("0123456789abcdef".utf8)
        var bytes = [UInt8]()
        bytes.reserveCapacity(64)
        for byte in SHA256.hash(data: Data(text.utf8)) {
            bytes.append(hex[Int(byte >> 4)])
            bytes.append(hex[Int(byte & 15)])
        }
        return String(decoding: bytes, as: UTF8.self)
    }

    func line(number: Int, previous: String) -> String {
        let fields = ["v1", String(number), String(time), event.rawValue, choice.rawValue,
                      Self.digest(scope), Self.digest(operation), capabilities.sorted().joined(separator: ","), previous]
        let payload = fields.joined(separator: "\t")
        return payload + "\t" + Self.digest(payload)
    }
}

struct SafetySnapshot: Sendable {
    static let limit = 1024
    static let genesis = String(repeating: "0", count: 64)
    private(set) var lines: [String] = []
    private(set) var number = 0
    private(set) var head = genesis
    var data: Data { Data(lines.map { $0 + "\n" }.joined().utf8) }

    init(_ data: Data) throws {
        if data.isEmpty { return }
        guard let text = String(data: data, encoding: .utf8), text.last == "\n" else { throw Failure.invalid }
        let rows = text.dropLast().split(separator: "\n", omittingEmptySubsequences: false)
        guard rows.count <= Self.limit else { throw Failure.invalid }
        for row in rows {
            let f = row.split(separator: "\t", omittingEmptySubsequences: false)
            guard f.count == 10, f[0] == "v1", let n = Int(f[1]), n > 0, n < Int.max,
                  Int64(f[2]) != nil, SafetyRecord.Event(rawValue: String(f[3])) != nil,
                  SafetyRecord.Choice(rawValue: String(f[4])) != nil,
                  [5, 6, 8].allSatisfy({ f[$0].count == 64 && f[$0].allSatisfy(\.isHexDigit) }),
                  f[7].utf8.allSatisfy({ Self.allowed.contains($0) }),
                  (lines.isEmpty && rows.count == Self.limit && n > 1) || (n == number + 1 && f[8] == head),
                  SafetyRecord.digest(f.dropLast().joined(separator: "\t")) == f[9] else { throw Failure.invalid }
            number = n
            head = String(f[9])
            lines.append(String(row))
        }
    }

    enum Failure: Error { case invalid }
    private static let allowed = Set("abcdefghijklmnopqrstuvwxyzABCDEFGHIJKLMNOPQRSTUVWXYZ0123456789._,-".utf8)

    mutating func append(_ record: SafetyRecord) throws {
        guard number < Int.max - 1, record.capabilities.allSatisfy({ $0.utf8.allSatisfy { Self.allowed.contains($0) } }) else {
            throw Failure.invalid
        }
        number += 1
        let line = record.line(number: number, previous: head)
        head = String(line.suffix(64))
        if lines.count == Self.limit { lines.removeFirst() }
        lines.append(line)
    }
}

extension System {
    /// Serialize separate builds sharing an application support directory across atomic renames.
    static func safetySnapshot(at url: URL, adding record: SafetyRecord? = nil, erase: Bool = false) throws -> SafetySnapshot {
        let folder = url.deletingLastPathComponent()
        try FileManager.default.createDirectory(at: folder, withIntermediateDirectories: true)
        let lock = open(folder.path, O_RDONLY | O_DIRECTORY | O_CLOEXEC | O_NOFOLLOW)
        guard lock >= 0 else { throw POSIXError(.EIO) }
        defer { close(lock) }
        guard flock(lock, LOCK_EX) == 0 else { throw POSIXError(.EIO) }
        if erase {
            guard unlink(url.path) == 0 || errno == ENOENT else { throw POSIXError(.EIO) }
            return try SafetySnapshot(Data())
        }
        let fd = open(url.path, O_RDONLY | O_NOFOLLOW | O_CLOEXEC | O_NONBLOCK)
        var snapshot = try SafetySnapshot(Data())
        if fd >= 0 {
            let file = FileHandle(fileDescriptor: fd, closeOnDealloc: true)
            defer { try? file.close() }
            var info = stat()
            guard fstat(fd, &info) == 0, info.st_mode & S_IFMT == S_IFREG,
                  info.st_size > 0, info.st_size <= 2_097_152,
                  let data = try file.read(upToCount: Int(info.st_size)), data.count == info.st_size else {
                throw SafetySnapshot.Failure.invalid
            }
            snapshot = try SafetySnapshot(data)
        } else if errno != ENOENT {
            throw POSIXError(.EIO)
        }
        if let record {
            try snapshot.append(record)
            guard snapshot.data.count <= 2_097_152 else { throw SafetySnapshot.Failure.invalid }
            try PrivateFile.write(snapshot.data, to: url, excludedFromBackup: true)
        }
        return snapshot
    }
}

@MainActor @Observable
final class SafetyHistory {
    static let shared = SafetyHistory()
    private let queue = DispatchQueue(label: "yachts.dispatch.safety-history", qos: .utility)
    private let file: URL
    private let fixture: Bool

    init(file: URL? = nil) {
        fixture = file != nil
        self.file = file ?? Home.support.appendingPathComponent("Safety/decisions.tsv")
    }
    private(set) var revision = 0
    private(set) var missed = false

    func record(_ event: SafetyRecord.Event, _ choice: SafetyRecord.Choice, scope: String = "",
                operation: String = "", capabilities: [String] = []) {
        guard fixture || (!System.testing && AppReplay.epoch == nil) else { return }
        let record = SafetyRecord(event, choice, scope: scope, operation: operation, capabilities: capabilities, at: System.date())
        queue.async { [file] in
            do { _ = try System.safetySnapshot(at: file, adding: record) }
            catch { Task { @MainActor in self.missed = true } }
        }
        revision &+= 1
    }

    func changed(_ event: SafetyRecord.Event, from old: Bool, to new: Bool) {
        if old != new { record(event, new ? .enabled : .disabled) }
    }

    func snapshot() async throws -> SafetySnapshot {
        try await withCheckedThrowingContinuation { continuation in
            queue.async { [file] in continuation.resume(with: Result { try System.safetySnapshot(at: file) }) }
        }
    }

    func flush() async {
        await withCheckedContinuation { done in queue.async { done.resume() } }
    }

    func erase() {
        do {
            try queue.sync { [file] in _ = try System.safetySnapshot(at: file, erase: true) }
            missed = false
        } catch { missed = true }
        revision &+= 1
    }
}

struct HistoryExport: FileDocument {
    static let readableContentTypes = [UTType.plainText]
    let data: Data
    init(_ snapshot: SafetySnapshot) { data = snapshot.data }
    init(configuration: ReadConfiguration) throws { throw CocoaError(.fileReadUnsupportedScheme) }
    func fileWrapper(configuration: WriteConfiguration) throws -> FileWrapper { FileWrapper(regularFileWithContents: data) }
}

#if os(iOS)
struct SafetyHistoryView: View {
    private let history = SafetyHistory.shared
    @State private var snapshot: SafetySnapshot?
    @State private var failed = false
    @State private var exporting = false
    @State private var exportFailed = false

    var body: some View {
        VStack(alignment: .leading, spacing: 6) {
            Text("Decision history").bold()
            if history.missed || failed {
                Text("History incomplete. Dispatch could not read, verify or save decisions.").foregroundStyle(.red)
            }
            if let snapshot {
                Text("\(snapshot.lines.count) recent choices · last record \(snapshot.number)")
                if snapshot.number > 0 {
                    Text("Keep this fingerprint separately to check later exports.")
                    Text(snapshot.head).font(.caption.monospaced()).textSelection(.enabled)
                    Button("Export decision history…") { exporting = true }
                        .fileExporter(isPresented: $exporting, document: HistoryExport(snapshot), contentType: .plainText,
                                      defaultFilename: "dispatch-decisions.txt") { result in
                            if case .failure = result { exportFailed = true } else { exportFailed = false }
                        }
                    if exportFailed { Text("Export failed.").foregroundStyle(.red) }
                }
            }
            Text("Up to 1,024 choices stay on this device. Exports include times, permissions and fingerprints. A choice can be recorded even if delivery fails.")
        }.task(id: history.revision) {
            do {
                let read = try await history.snapshot()
                if !Task.isCancelled { snapshot = read; failed = false }
            } catch { snapshot = nil; failed = true }
        }
    }
}
#endif
