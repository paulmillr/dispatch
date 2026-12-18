import Foundation
import MobileTransport

/// A remote command on its own session channel.
public final class SSHExec: AsyncSequence, Sendable {
  public enum Output: Sendable, Equatable {
    case stdout(Data)
    case stderr(Data)
  }
  public typealias Element = Output

  let state: ExecState
  let descriptor: Descriptor

  static func start(_ command: String, on session: any EngineSession) async throws -> SSHExec {
    let state = ExecState()
    session.exec(command, events: state)
    let fd = try await state.started.value.get()
    return SSHExec(state: state, fd: fd)
  }

  init(state: ExecState, fd: Int32) {
    self.state = state
    descriptor = Descriptor(fd)
  }

  /// Writes stdin; suspends while the socket (and so the SSH window) is full.
  public func write(_ data: Data) async throws {
    try await descriptor.write(data)
  }

  /// Sends EOF on stdin.
  public func finishInput() async throws {
    descriptor.finishWriting()
  }

  /// The exit status once the command ended (a signal reports 128).
  public func exitStatus() async throws -> Int32 {
    try await state.exitStatus(refusal: true)
  }

  /// The server's refusal of the exec request (`commandFailed(status: -1, …)`), once the exec ended so; nil otherwise.
  public var refusal: SSHTransportError? {
    if case .refused(let message)? = state.ended.current { return .commandFailed(status: -1, stderr: message) }
    return nil
  }

  /// The first 64 KiB of stderr.
  public var stderr: String { String(decoding: state.collectedStderr, as: UTF8.self) }

  /// Abandons the command: closes the socket, which closes the channel once the remote writes again.
  public func close() async {
    descriptor.close()
  }

  /// Hands the socket over: this exec no longer reads or closes it.
  public func takeFileDescriptor() -> Int32? {
    let fd = descriptor.take()
    if fd != nil { state.stopQueueing() }
    return fd
  }

  public struct AsyncIterator: AsyncIteratorProtocol, Sendable {
    let exec: SSHExec
    public mutating func next() async throws -> Output? {
      if let chunk = exec.state.nextStderr() { return .stderr(chunk) }
      if let data = try await exec.state.output(exec.descriptor) { return .stdout(data) }
      return exec.state.nextStderr().map(Output.stderr)
    }
  }

  public func makeAsyncIterator() -> AsyncIterator { AsyncIterator(exec: self) }
}

/// An exec's or a shell's channel events from the engine, kept for the exec, its iterator and `exitStatus()`.
final class ExecState: EngineChannelEvents, @unchecked Sendable {
  let started = Once<Result<Int32, SSHTransportError>>()
  let ended = Once<EngineExit>()
  private let lock = NSLock()
  private var pendingStderr: [Data] = []
  private var queueing = true
  private var allStderr = Data()
  private var stdoutEnded = false

  var collectedStderr: Data { lock.withLock { allStderr } }

  func stopQueueing() {
    lock.withLock {
      queueing = false
      pendingStderr = []
    }
  }

  func stderr(_ data: Data) {
    lock.withLock {
      if queueing { pendingStderr.append(data) }
      if allStderr.count < 65_536 { allStderr.append(data.prefix(65_536 - allStderr.count)) }
    }
  }

  func nextStderr() -> Data? {
    lock.withLock { pendingStderr.isEmpty ? nil : pendingStderr.removeFirst() }
  }

  func opened(_ result: Result<Int32, SSHTransportError>) { started.set(result) }

  func exited(_ exit: EngineExit) { ended.set(exit) }

  func output(_ descriptor: Descriptor) async throws -> Data? {
    if !lock.withLock({ stdoutEnded }), let data = try await descriptor.read() {
      if !data.isEmpty { return data }
      lock.withLock { stdoutEnded = true }
    }
    _ = await ended.value
    return nil
  }

  func exitStatus(refusal: Bool) async throws -> Int32 {
    switch await ended.value {
    case .status(let status): return Int32(bitPattern: status)
    case .signal: return 128
    case .refused(let message) where refusal: throw SSHTransportError.commandFailed(status: -1, stderr: message)
    case .lost, .refused: throw SSHTransportError.channelClosed
    }
  }
}

/// The socket end Swift owns until it is closed or handed over.
final class Descriptor: @unchecked Sendable {
  private let lock = NSLock()
  private var value: Int32?
  private var users = 0
  private var closing: Int32?

  init(_ fd: Int32) { value = fd }
  deinit { if let fd = value ?? closing { Darwin.close(fd) } }

  var fd: Int32? { lock.withLock { value } }

  func take() -> Int32? {
    lock.withLock {
      guard users == 0 else { return nil }
      defer { value = nil }
      return value
    }
  }

  func close() {
    lock.withLock {
      guard let fd = value else { return }
      value = nil
      _ = shutdown(fd, SHUT_RDWR)
      if users == 0 { Darwin.close(fd) } else { closing = fd }
    }
  }

  @discardableResult
  func using<T>(_ body: (Int32) throws -> T) rethrows -> T? {
    guard let fd = acquire() else { return nil }
    defer { release() }
    return try body(fd)
  }

  private func acquire() -> Int32? {
    lock.withLock {
      guard let value else { return nil }
      users += 1
      return value
    }
  }

  private func release() {
    lock.withLock {
      users -= 1
      if users == 0, let fd = closing {
        closing = nil
        Darwin.close(fd)
      }
    }
  }

  func finishWriting() {
    using { _ = shutdown($0, SHUT_WR) }
  }

  func write(_ data: Data) async throws {
    guard let fd = acquire() else { throw SSHTransportError.channelClosed }
    try await Blocking.run { [self] in
      defer { release() }
      try data.withUnsafeBytes { bytes in
        var offset = 0
        while offset < bytes.count {
          let written = Darwin.write(fd, bytes.baseAddress! + offset, bytes.count - offset)
          if written < 0 {
            if errno == EINTR { continue }
            throw SSHTransportError.channelClosed
          }
          offset += written
        }
      }
    }
  }

  func read() async throws -> Data? {
    guard let fd = acquire() else { return nil }
    return try await Blocking.run { [self] () -> Data in
      defer { release() }
      return withUnsafeTemporaryAllocation(byteCount: 256 * 1024, alignment: 1) { bytes in
        var count: Int
        repeat { count = Darwin.read(fd, bytes.baseAddress, bytes.count) } while count < 0 && errno == EINTR
        return count > 0 ? Data(bytes: bytes.baseAddress!, count: count) : Data()
      }
    }
  }
}

/// Blocking socket calls off the cooperative pool.
enum Blocking {
  private static let queue = DispatchQueue(label: "yachts.dispatch.mobile-ssh.io", attributes: .concurrent)

  static func run<T: Sendable>(_ work: @escaping @Sendable () throws -> T) async throws -> T {
    try await withCheckedThrowingContinuation { continuation in
      queue.async { continuation.resume(with: Result { try work() }) }
    }
  }
}
