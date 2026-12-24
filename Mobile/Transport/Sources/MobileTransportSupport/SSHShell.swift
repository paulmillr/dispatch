import Foundation
import MobileTransport

/// An interactive login shell on its own session channel with a PTY (`SSHConnection.shell`).
public final class SSHShell: AsyncSequence, Sendable {
  /// PTY output: stdout and stderr merged by the server.
  public typealias Element = Data

  private let state: ExecState
  let descriptor: Descriptor
  private let control: any EngineShell

  static func start(term: String, columns: Int, rows: Int, on session: any EngineSession) async throws -> SSHShell {
    let state = ExecState()
    let control = session.shell(term: term, columns: cells(columns), rows: cells(rows), events: state)
    let fd = try await state.started.value.get()
    return SSHShell(state: state, fd: fd, control: control)
  }

  private init(state: ExecState, fd: Int32, control: any EngineShell) {
    self.state = state
    descriptor = Descriptor(fd)
    self.control = control
  }

  /// Writes input (keystrokes, pastes); suspends while the socket (and so the SSH window) is full.
  public func write(_ data: Data) async throws {
    try await descriptor.write(data)
  }

  /// Sends the new grid to the server (`window-change`, no pixel size).
  public func resize(columns: Int, rows: Int) async throws {
    guard descriptor.fd != nil, state.ended.current == nil else { throw SSHTransportError.channelClosed }
    control.resize(columns: cells(columns), rows: cells(rows))
  }

  /// Status when the shell ended by exit; 128 on a signal; throws `SSHTransportError.channelClosed` when the channel
  /// or connection was lost before an exit status.
  public func exitStatus() async throws -> Int32 {
    try await state.exitStatus(refusal: false)
  }

  /// Closes the socket, which closes the channel at once.
  public func close() async {
    descriptor.close()
  }

  public struct AsyncIterator: AsyncIteratorProtocol, Sendable {
    let shell: SSHShell
    public mutating func next() async throws -> Data? {
      try await shell.state.output(shell.descriptor)
    }
  }

  public func makeAsyncIterator() -> AsyncIterator { AsyncIterator(shell: self) }
}

extension SSHConnection {
  /// Opens a session channel with a PTY of `columns` x `rows` and starts the login shell on it.
  public func shell(term: String, columns: Int, rows: Int) async throws -> SSHShell {
    try await SSHShell.start(term: term, columns: columns, rows: rows, on: session)
  }
}

/// A grid dimension for the engine: at least one cell.
private func cells(_ count: Int) -> UInt32 { UInt32(clamping: Swift.max(count, 1)) }
