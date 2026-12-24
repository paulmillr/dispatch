#if DEBUG && os(macOS)
import DispatchCore
import Darwin
import DispatchLink
import DispatchWire
import Foundation
import os

/// Test physical observations use the ordinary helper process and its recorded Git boundary.
final class GitFixture: @unchecked Sendable {
    typealias Handler = @Sendable (String, SystemValue) async throws -> SystemValue
    // Weak owners and their handlers are accessed only under the registry lock.
    private final class Entry: @unchecked Sendable {
        weak var owner: AnyObject?
        let id: String
        let handler: Handler
        init(owner: AnyObject, id: String, handler: @escaping Handler) { self.owner = owner; self.id = id; self.handler = handler }
    }
    private struct State {
        var next: UInt64 = 0
        var handlers: [ObjectIdentifier: Entry] = [:]
        var connections: [Connection] = []
        var closed = false
    }
    private static let current = OSAllocatedUnfairLock<GitFixture?>(initialState: nil)
    static let prefix = "/dispatch-fixture/git"
    private let state = OSAllocatedUnfairLock(initialState: State())
    private struct Transport { let listener: DispatchSourceRead; let ended: Task<Void, Never> }
    private let transport = OSAllocatedUnfairLock<Transport?>(initialState: nil)
    private let socket: String

    static func begin(home: URL) throws {
        let fixture = GitFixture(home: home)
        current.withLock { precondition($0 == nil); $0 = fixture }
    }
    static func arguments() throws -> [String]? {
        guard let fixture = current.withLock({ $0 }) else { return nil }
        try fixture.listen()
        return ["--fixture-io", fixture.socket, prefix]
    }
    static func root<Owner: AnyObject & Sendable>(_ owner: Owner, path: String, handler: @escaping Handler) throws -> String {
        guard let fixture = current.withLock({ $0 }) else { throw POSIXError(.ENOTCONN) }
        return try fixture.state.withLock { state in
            guard !state.closed else { throw CancellationError() }
            let key = ObjectIdentifier(owner)
            if state.handlers[key]?.owner !== owner {
                state.next += 1
                state.handlers[key] = Entry(owner: owner, id: String(state.next), handler: handler)
            }
            return prefix + "/" + state.handlers[key]!.id + (path.hasPrefix("/") ? path : "/" + path)
        }
    }
    static func close() async {
        guard let fixture = current.withLock({ value in let old = value; value = nil; return old }) else { return }
        let connections = fixture.state.withLock { state in state.closed = true; return state.connections }
        let transport = fixture.transport.withLock { value in let old = value; value = nil; return old }
        transport?.listener.cancel()
        await transport?.ended.value
        for connection in connections { await connection.close() }
        if transport != nil { try? FileManager.default.removeItem(atPath: fixture.socket) }
    }
    private init(home: URL) { socket = home.appendingPathComponent(".git-io-\(getpid())").path }
    private func listen() throws {
        try transport.withLock { transport in
            guard transport == nil else { return }
            let fd = Darwin.socket(AF_UNIX, SOCK_STREAM, 0)
            guard fd >= 0 else { throw POSIXError(POSIXErrorCode(rawValue: errno) ?? .EIO) }
            var address = sockaddr_un()
            address.sun_family = sa_family_t(AF_UNIX)
            let bytes = Array(socket.utf8) + [0]
            guard bytes.count <= MemoryLayout.size(ofValue: address.sun_path) else { Darwin.close(fd); throw POSIXError(.ENAMETOOLONG) }
            withUnsafeMutableBytes(of: &address.sun_path) { $0.copyBytes(from: bytes) }
            address.sun_len = UInt8(MemoryLayout.size(ofValue: address))
            let bound = withUnsafePointer(to: &address) { pointer in
                pointer.withMemoryRebound(to: sockaddr.self, capacity: 1) { Darwin.bind(fd, $0, socklen_t(MemoryLayout<sockaddr_un>.size)) }
            }
            guard bound == 0, chmod(socket, 0o600) == 0, Darwin.listen(fd, 32) == 0,
                  fcntl(fd, F_SETFD, FD_CLOEXEC) == 0, fcntl(fd, F_SETFL, O_NONBLOCK) == 0 else {
                let error = POSIXError(POSIXErrorCode(rawValue: errno) ?? .EIO)
                Darwin.close(fd)
                if bound == 0 { try? FileManager.default.removeItem(atPath: socket) }
                throw error
            }
            let (events, more) = AsyncStream<Void>.makeStream()
            let ended = Task { for await _ in events {} }
            let listener = DispatchSource.makeReadSource(fileDescriptor: fd, queue: DispatchQueue(label: "git-fixture-accept"))
            listener.setCancelHandler { Darwin.close(fd); more.finish() }
            listener.setEventHandler { [weak self] in
                guard let self else { return }
                for _ in 0... {
                    let client = accept(fd, nil, nil)
                    if client < 0 {
                        if errno == EINTR { continue }
                        return
                    }
                    // Darwin inherits the listener's nonblocking mode; the owned reader and writer are blocking.
                    let flags = fcntl(client, F_GETFL)
                    guard flags >= 0, fcntl(client, F_SETFL, flags & ~O_NONBLOCK) == 0,
                          fcntl(client, F_SETFD, FD_CLOEXEC) == 0, fcntl(client, F_SETNOSIGPIPE, 1) == 0 else {
                        Darwin.close(client)
                        continue
                    }
                    let connection = Connection(fd: client) { [weak self] kind, value in
                        guard let self, case .map(let fields) = value,
                              case .bytes(let root)? = fields["root"], let path = String(data: root, encoding: .utf8),
                              path.hasPrefix(Self.prefix + "/"), let args = fields["args"] else { throw POSIXError(.EINVAL) }
                        let rest = path.dropFirst(Self.prefix.count + 1)
                        let id = String(rest.prefix { $0 != "/" })
                        let handler = self.state.withLock { state in state.handlers.values.first { $0.id == id }?.handler }
                        guard let handler else { throw POSIXError(.ENOENT) }
                        return try await handler(kind, .map(["root": .string(String(rest.dropFirst(id.count))), "args": args]))
                    }
                    let accepted = self.state.withLock { state in
                        guard !state.closed else { return false }
                        state.connections.append(connection)
                        return true
                    }
                    if accepted { Task { await connection.start() } } else { Darwin.close(client) }
                }
            }
            transport = Transport(listener: listener, ended: ended)
            listener.resume()
        }
    }

    /// Served reply tasks retain this descriptor until their last send, even when their reader has ended.
    private final class Writer: @unchecked Sendable {
        let fd: Int32
        init(fd: Int32) { self.fd = fd }
        deinit { Darwin.close(fd) }
        func stop() { _ = shutdown(fd, SHUT_RDWR) }
        func send(_ bytes: [UInt8]) {
            var at = 0
            for _ in 0... {
                guard at < bytes.count else { break }
                let count = bytes[at...].withUnsafeBytes { Darwin.write(fd, $0.baseAddress, $0.count) }
                if count < 0 && errno == EINTR { continue }
                guard count > 0 else { break }
                at += count
            }
        }
    }

    private actor Connection {
        let fd: Int32
        let handler: Handler
        var helper: Helper?
        var work: Task<Api.Outcome, Never>?
        var waiters: [CheckedContinuation<Void, Never>] = []
        var cancelled = false
        var completed = false
        var closed = false
        var reader: Task<Void, Never>?
        init(fd: Int32, handler: @escaping Handler) { self.fd = fd; self.handler = handler }
        func start() async {
            guard !closed else { return }
            let (chunks, more) = AsyncStream<[UInt8]>.makeStream()
            let fd = self.fd
            let output = fcntl(fd, F_DUPFD_CLOEXEC, 0)
            guard output >= 0 else { await close(); return }
            let writer = Writer(fd: output)
            let helper = Helper(chunks: chunks, send: { writer.send($0) }, stop: { writer.stop() })
            self.helper = helper
            await helper.serve { [weak self] command, _ in
                guard let self, case .system(.call(let call)) = command else { return .unsupported }
                return await self.run(call)
            }
            guard !closed else { return }
            let (finished, done) = AsyncStream<Void>.makeStream()
            reader = Task { for await _ in finished {} }
            DispatchQueue(label: "git-fixture-read").async {
                var bytes = [UInt8](repeating: 0, count: 65536)
                for _ in 0... {
                    let count = bytes.withUnsafeMutableBytes { Darwin.read(fd, $0.baseAddress, $0.count) }
                    if count < 0 && errno == EINTR { continue }
                    guard count > 0 else { break }
                    more.yield(Array(bytes[..<count]))
                }
                more.finish()
                done.finish()
                Task { await self.close() }
            }
        }
        func run(_ call: Api.SystemCallParams) async -> Api.Outcome {
            if call.kind == "cancel" {
                cancelled = true
                if let work { work.cancel(); _ = await work.value }
                else if !closed && !completed { await withCheckedContinuation { waiters.append($0) } }
                return .ok(Api.SystemCall(result: SystemValue.null.wire).encoded())
            }
            guard !closed, !completed, work == nil, let value = call.value else { return Self.failure(POSIXError(.EINVAL)) }
            let handler = self.handler
            let kind = call.kind
            let task = Task<Api.Outcome, Never> {
                do {
                    try Task.checkCancellation()
                    return .ok(Api.SystemCall(result: try await handler(kind, SystemValue(value)).wire).encoded())
                }
                catch { return Self.failure(error) }
            }
            work = task
            if cancelled { task.cancel() }
            let answer = await task.value
            work = nil
            completed = true
            for waiter in waiters { waiter.resume() }
            waiters = []
            return answer
        }
        func close() async {
            guard !closed else { return }
            closed = true
            _ = shutdown(fd, SHUT_RDWR)
            if let work { work.cancel(); _ = await work.value }
            for waiter in waiters { waiter.resume() }
            waiters = []
            await helper?.close()
            helper = nil
            await reader?.value
            Darwin.close(fd)
        }
        /// A handler's error as the system's (the helper reads its kind and message): a files source's own error by its
        /// kind (git missing is unsupported, a gone path not found), its message kept.
        private static func failure(_ error: any Error) -> Api.Outcome {
            let code = (error as? POSIXError)?.code.rawValue
            let kind: String = switch error as? FilesSourceError {
            case .cancelled?: "Interrupted"
            case .offline?: "NotConnected"
            case .unsupported?: "Unsupported"
            case .notFound?: "NotFound"
            case .permissionDenied?: "PermissionDenied"
            case .notDirectory?: "NotADirectory"
            case .exists?: "AlreadyExists"
            case .busy?: "ResourceBusy"
            default: error is CancellationError ? "Interrupted" : "Other"
            }
            let value = SystemValue.map(["errno": code.map { .signed(Int64($0)) } ?? .null, "code": .string(kind),
                "os": .string("macos"), "message": .string((error as? FilesSourceError)?.message ?? error.localizedDescription)])
            return .ok(Api.SystemCall(error: value.wire).encoded())
        }
    }
}
#endif
