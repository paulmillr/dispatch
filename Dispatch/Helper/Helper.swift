import Darwin
import DispatchCore
import DispatchLink
import DispatchWire
import Foundation
import os

/// The app's local helper: one `dispatch-helper local` process, or on the iPhone the helper linked into the app (spec
/// "How protocol works?": the app's whole surface is `call` and `onNotify`). The part files (Dispatch/Helper) are the only
/// code that calls it.
actor AppHelper {
  typealias Objects = HelperObjectTable
  typealias Settings = HelperTransportSettings

  /// A stream of the helper's notifications (a host route, a login): each stream's last handling, which its next waits for.
  enum Stream: Hashable, Sendable { case route(UInt64), login(UInt64) }

  #if canImport(AppKit)
  /// Platform-injected SSH lifecycle hooks so `AppHelper` never reaches back into `TerminalRuntime.shared`.
  struct SSHHooks: Sendable {
    var connecting: @MainActor @Sendable (UInt64, Api.SshDestination) -> Void = { _, _ in }
    var ended: @MainActor @Sendable (UInt64, String) -> Void = { _, _ in }
    var typed: @MainActor @Sendable (UInt64, Host, Api.SshOpened) -> Void = { _, _, _ in }
    var consent: (@MainActor @Sendable (Api.PermissionRequest) async -> Api.PermissionDecision)? = nil
  }
  #endif

  /// Instance-scoped mutable state owned by an `AppHelper` (and its journal peer), replacing process-global statics.
  final class Context: Sendable {
    /// The objects the app opened (mux.open, pty.open, ...), by their id: each one's notifications go to who opened it.
    let objects = HelperObjectTable()
    /// The hosts' routes, by the SSH connection ssh.open opened them for: their workspaces call them (Mux).
    let routes = OSAllocatedUnfairLock(initialState: [SSHConnectionID: UInt64]())
    /// The logins of the ssh.open calls in flight, by call number.
    let logins = OSAllocatedUnfairLock(initialState: [UInt64: Login]())
    /// What each host route last said it runs on (ssh.open's route, ssh.opened) and why it is not UDP.
    let carriers = OSAllocatedUnfairLock(initialState: [UInt64: (transport: Api.HostTransport, reason: String?)]())
    let streams = OSAllocatedUnfairLock(initialState: [Stream: Task<Void, Never>]())
    /// Object closes are admitted before their tasks run, and stay owned until their actual replies arrive.
    let releases = OSAllocatedUnfairLock(initialState: [Objects.Key: Task<Void, Never>]())
    let settings = OSAllocatedUnfairLock(initialState: Settings())
    #if DEBUG
    let asked = OSAllocatedUnfairLock(initialState: [(route: UInt64, command: Api.Command, refused: Bool)]())
    /// Only a test run reads `asked`: any other Debug app keeps no history of its requests.
    static let recordsAsked = System.testing || System.environment("XCTestConfigurationFilePath") != nil
      || System.environment("XCTestSessionIdentifier") != nil
    /// Notes a request in `asked`, without the key material it carries; its place there (nil: not a test run).
    @discardableResult
    func note(_ route: UInt64, _ command: @autoclosure () -> Api.Command) -> Int? {
      guard Self.recordsAsked else { return nil }
      let command = command().withoutKeyMaterial
      return asked.withLock { $0.append((route, command, false)); return $0.count - 1 }
    }
    #if os(iOS)
    let scripted = OSAllocatedUnfairLock(initialState: (
      next: UInt64(1) << 49, links: [UInt64: (Helper, AsyncStream<[UInt8]>.Continuation)]()))
    #endif
    #endif
    #if canImport(AppKit)
    let sshHooks = OSAllocatedUnfairLock(initialState: SSHHooks())
    #endif
    init() {}
  }

  static let shared = AppHelper()
  #if DEBUG
  /// The routes of the iPhone's simulator demo (DemoScenario.route): past any a helper numbers, answered in process.
  static let demoRoutes: ClosedRange<UInt64> = (1 << 48)...((1 << 48) + 0xFF)
  /// A demo host's side conversation's chat (ChatLink.side on a demo route).
  static let demoSide: UInt32 = 0x2b1
  #if os(iOS)
  /// Unnamed scripted-app connections have their own silent peer, separate from the linked and simulator demo helpers.
  private static var scripted: OSAllocatedUnfairLock<(next: UInt64, links: [UInt64: (Helper, AsyncStream<[UInt8]>.Continuation)])> {
    shared.context.scripted
  }

  static func openScriptedRoute(send: @escaping @Sendable ([UInt8]) -> Void = { _ in }) -> UInt64 {
    let (chunks, end) = AsyncStream<[UInt8]>.makeStream()
    let helper = Helper(chunks: chunks, send: send, stop: { end.finish() })
    return scripted.withLock {
      $0.next += 1
      $0.links[$0.next] = (helper, end)
      return $0.next
    }
  }

  static func prepareScriptedRoute(_ route: UInt64) async {
    guard let (helper, _) = scripted.withLock({ $0.links[route] }) else { return }
    let objects = shared.context.objects
    let epoch = objects.epoch
    await helper.onNotify { notify, source in
      guard source == route else { return }
      objects.deliver(notify, route: route, epoch: epoch)
    }
  }

  static func receiveScripted(_ bytes: [UInt8], route: UInt64) {
    scripted.withLock { _ = $0.links[route]?.1.yield(bytes) }
  }

  static func closeScriptedRoute(_ route: UInt64) {
    guard let (_, end) = scripted.withLock({ $0.links.removeValue(forKey: route) }) else { return }
    end.finish()
    Stats.end(route: route)
    shared.context.objects.end(route: route)
  }
  #endif
  #endif
  static let journal = AppHelper(journal: true, context: shared.context, peer: shared)
  private let journal: Bool
  nonisolated let context: Context
  private let transport: any HelperTransport
  private weak var peer: AppHelper?

  init(journal: Bool = false, context: Context = Context(), transport: (any HelperTransport)? = nil, peer: AppHelper? = nil) {
    self.journal = journal
    self.context = context
    self.transport = transport ?? PlatformHelperTransport()
    self.peer = peer
  }

  /// Its own queue: a helper start and a journal row go on also when every thread of Swift's cooperative pool is held by a
  /// synchronous wait on the helper (a replay's query blocks its caller until the link answers).
  private nonisolated let serial = Serial("app-helper")
  nonisolated var unownedExecutor: UnownedSerialExecutor { serial.asUnownedSerialExecutor() }
  #if DEBUG
  /// What the app asked its helpers, in order (route, command): a test checks the app's own policy (asked once, asked on
  /// the tick, nothing asked) whatever answered, live or replayed; `refused` once the helper answered it with an error
  /// (an agent's `input` refusal typed nothing). TestSupport.isolate empties it per case. Test runs only, and never a key
  /// file, seed or passphrase (`Context.note`).
  static var asked: OSAllocatedUnfairLock<[(route: UInt64, command: Api.Command, refused: Bool)]> { shared.context.asked }
  #endif
  /// The objects the app opened (mux.open, pty.open, ...), by their id: each one's notifications go to who opened it.
  static var objects: Objects { shared.context.objects }
  /// The hosts' routes, by the SSH connection ssh.open opened them for: their workspaces call them (Mux).
  static var routes: OSAllocatedUnfairLock<[SSHConnectionID: UInt64]> { shared.context.routes }
  /// What answers a host login's questions: the helper's calls on route 0 while its ssh.open is pending (ssh.trust,
  /// sign, password, keyboard_interactive; on the iPhone permission.ask too), each naming that call by its number.
  struct Login: Sendable {
    var question: @Sendable (Api.Command) async -> Api.Outcome = { _ in .unsupported }
    var state: @MainActor @Sendable (Api.SshAuthentication) async -> Void = { _ in }
  }
  /// The logins of the ssh.open calls in flight, by call number.
  static var logins: OSAllocatedUnfairLock<[UInt64: Login]> { shared.context.logins }
  /// What each host route last said it runs on (ssh.open's route, ssh.opened) and why it is not UDP: the carrier a
  /// login actually got, which a silent fallback to ssh would hide (the test lifecycle logs it per case).
  static var carriers: OSAllocatedUnfairLock<[UInt64: (transport: Api.HostTransport, reason: String?)]> { shared.context.carriers }
  /// The helpers the app ships, one per platform: ssh.open installs the host's from these.
  static var payload: [Api.SshPayload] { payload(in: System.resources.appendingPathComponent("helper", isDirectory: true)) }

  /// The helpers in `resources`, by the platform the helper names a host (a Mac: darwin-universal, startup.rs). The build
  /// names the Mac's darwin-arm64 (Apple silicon only, scripts/build-ssh-helper.py). They are gzipped (`<file>.gz`), but
  /// for the Mac's own helper: the Mac app runs it itself, while App Store Connect refuses a Mach-O file that is not a
  /// bundle's executable, so the iPhone gzips it too; the helper's bootstrap expands them.
  static func payload(in resources: URL) -> [Api.SshPayload] {
    [("darwin-universal", "darwin-arm64"), ("linux-aarch64", "linux-aarch64"), ("linux-x86_64", "linux-x86_64")].map { platform, file in
      #if os(iOS)
      let suffix = ".gz"
      #else
      let suffix = platform == "darwin-universal" ? "" : ".gz"
      #endif
      // The file's native path bytes, as the file system names it.
      let path = resources.appendingPathComponent(file + suffix).withUnsafeFileSystemRepresentation { $0.map { Array(UnsafeRawBufferPointer(start: $0, count: strlen($0))) } }
      return Api.SshPayload(platform: platform, path: path ?? [])
    }
  }

  /// The link, whether it still runs (its process; a replay's recorded link and the linked helper always do) and its end
  /// (its process's exit status; none for the linked helper).
  private typealias Lifetime = (helper: Helper, running: @Sendable () -> Bool, ended: Task<Int32?, Never>)
  private var current: Lifetime? {
    didSet { let link = current.map { Link(helper: $0.helper, running: $0.running) }; published.withLock { $0 = link } }
  }
  /// The running link, read off this actor: the journal's rows reach it while app code holds the actor.
  nonisolated var link: Helper? { published.withLock { $0 }.flatMap { $0.running() ? $0.helper : nil } }
  /// A struct, not a tuple: a function stored in a tuple or Optional as a lock's state is reabstracted on each inout
  /// access (withLock), each read wrapping it one thunk deeper, and releasing the chain overflowed the stack (HerdrTests
  /// testLargeSession). A struct's stored function keeps its own abstraction.
  private struct Link: Sendable { let helper: Helper; let running: @Sendable () -> Bool }
  private nonisolated let published = OSAllocatedUnfairLock<Link?>(initialState: nil)
  /// When the link started: times on it count from there (spec Phase 2: "time relative to start of protocol").
  private var started = ContinuousClock.now
  /// The connection started last: why its helper ended, for the host that was opening (`open`).
  private var latest: HelperTransportConnection?
  private var closing: Task<Int32?, Never>?
  private var closedIn: UInt64?
  private var stopping: Task<Int32?, Never>?
  private var stopped = false
  // Public client identities belong to this helper lifetime, independently of synced logical host IDs.
  private var clients = (epoch: UInt64(0), values: [String: String]())
  private var flushing = false
  private var starting: Task<Helper, any Error>? {
    didSet { let task = starting; startingLink.withLock { $0 = task } }
  }
  /// The start under way, read off this actor (`AppReplay.step`: a step goes to a runtime helper still starting too).
  nonisolated var launching: Task<Helper, any Error>? { startingLink.withLock { $0 } }
  private nonisolated let startingLink = OSAllocatedUnfairLock<Task<Helper, any Error>?>(initialState: nil)
  /// Hosts ssh.open opened, by route: their end (ssh.ended's why), as given out and as told.
  private var hosts: [UInt64: (ended: AsyncStream<Ending>, more: AsyncStream<Ending>.Continuation)] = [:]
  /// Routes admitted by this helper, including ones whose hosts later ended. Cleared only with its epoch.
  private enum Ownership: Equatable { case active, retained, closed }
  private var ownedRoutes: [UInt64: Ownership] = [:]
  private struct HostKey: Hashable, Sendable { let epoch: UInt64; let route: UInt64 }
  private var hostClosings: [HostKey: Task<Void, any Error>] = [:]
  private struct Lease: Sendable { let host: HostKey; let id: UInt64 }
  @TaskLocal private static var lease: Lease?
  private var next = UInt64(0)
  private nonisolated let requests = OSAllocatedUnfairLock(initialState: [HostKey: [UInt64: (stream: AsyncStream<Void>, more: AsyncStream<Void>.Continuation)]]())

  struct Host: Sendable {
    let epoch: UInt64
    let route: UInt64
    /// Its identity and account (ssh.open's result: the host's own ssh.host).
    let host: Api.SshHost?
    /// Why the route is what it is (ssh.open's `reason`): with no host, why no helper runs there (upstream's plain fallback).
    let reason: String?
    let ended: AsyncStream<Ending>
  }

  /// Why a host's route ended (ssh.ended), and whether for good: `refused`, which the phone does not reconnect on its own.
  struct Ending: Sendable, Equatable {
    let why: String
    var refused = false
  }

  /// Spec "Server over server": MOSH_SERVER_NETWORK_TMOUT, in seconds, as the app's setting has it; the local helper
  /// passes it on in each udp.open. Unset names nothing, not even an inherited value: the helper keeps its 24 hours.
  static func launchEnvironment(_ environment: inout [String: String], _ settings: Settings) {
    environment["MOSH_SERVER_NETWORK_TMOUT"] = settings.moshServerNetworkTimeout.map(String.init)
  }
  static var currentSettings: Settings { shared.context.settings.withLock { $0 } }
  /// What its running helper was told (`Settings`); a helper starts with the defaults.
  private var told = Settings()

  /// What tells a helper that was told `told` the settings `wanted`: a call for each setting that changed.
  static func telling(_ told: Settings, _ wanted: Settings) -> [Api.Command] {
    told.lowPower == wanted.lowPower ? [] : [Api.Commands.LocalPower.command(.init(enabled: wanted.lowPower))]
  }

  /// Changes the app's settings (`Settings`): the running helper hears what changed, one started later what is not off.
  static func set(_ change: @escaping @Sendable (inout Settings) -> Void) {
    shared.updateSettings(change)
  }

  nonisolated func updateSettings(_ change: @escaping @Sendable (inout Settings) -> Void) {
    guard context.settings.withLock({ value in
      let before = value
      change(&value)
      return value != before
    }) else { return }
    Task { await self.tell() }
  }

  /// Low Power Mode, followed from the first helper start on both platforms. A test run's helpers keep the default
  /// unless a test sets it: the machine's own mode must not change what a recorded case sends.
  private static let followPower: Void = {
    guard !System.testing else { return }
    let read: @Sendable () -> Void = { set { $0.lowPower = ProcessInfo.processInfo.isLowPowerModeEnabled } }
    read()
    _ = NotificationCenter.default.addObserver(forName: .NSProcessInfoPowerStateDidChange, object: nil, queue: nil) { _ in read() }
  }()

  /// Tells the running helper what changed since it was last told (`Settings`).
  private func tell() async {
    guard let current, current.running() else { return }
    await tell(current.helper)
  }

  private func tell(_ helper: Helper) async {
    guard !journal else { return }
    let wanted = context.settings.withLock { $0 }
    let commands = Self.telling(told, wanted)
    told = wanted
    for command in commands {
      #if DEBUG
      context.note(0, command)
      #endif
      switch command {
      case .local(.power(let params)): _ = await helper.post(Api.Commands.LocalPower.self, params)
      case .local(.output(let params)): _ = await helper.post(Api.Commands.LocalOutput.self, params)
      default: break
      }
    }
  }

  #if os(macOS)
  /// The bundled helper; only a Debug build's test run may name another (DISPATCH_HELPER_EXECUTABLE: in a terminal's
  /// environment it names that terminal's helper, and an app launched from there must not adopt it). The test runner
  /// names its helper in DISPATCH_TEST_HELPER_EXECUTABLE: under the first name every shell and tmux server the tests
  /// start would inherit it and pass for a Dispatch terminal (scripts/codex_pty.py's typed launch).
  static var executable: URL {
    #if DEBUG
    if System.testing, let path = System.environment("DISPATCH_HELPER_EXECUTABLE") ?? System.environment("DISPATCH_TEST_HELPER_EXECUTABLE") {
      return URL(fileURLWithPath: path)
    }
    #endif
    return System.resources.appendingPathComponent("dispatch-helper")
  }
  #endif

  /// A call on the local helper (route 0) or a host it opened; its error as the app shows helper errors: one the helper
  /// got from its engine says "code: message" (helper/bin parts::why), its code what the app decides on; the helper's
  /// own errors have code "helper"; what the call names that ended meanwhile is "expired", which a view does not show.
  /// `sent`: the share of the call's frame written to the helper so far (an upload's progress, DispatchLink `call`).
  static func call<C: Api.Call>(_ command: C.Type, _ params: C.Params, route: UInt64 = 0, epoch: UInt64? = nil,
                                numbered: @escaping @Sendable (UInt64) -> Void = { _ in },
                                sent: (@Sendable (Double) -> Void)? = nil) async throws -> C.Result {
    try await shared.call(command, params, route: route, epoch: epoch, numbered: numbered, sent: sent)
  }

  nonisolated func call<C: Api.Call>(_ command: C.Type, _ params: C.Params, route: UInt64 = 0, epoch: UInt64? = nil,
                                     numbered: @escaping @Sendable (UInt64) -> Void = { _ in },
                                     sent: (@Sendable (Double) -> Void)? = nil) async throws -> C.Result {
    #if DEBUG
    // A demo host's (the iPhone's simulator demo, DemoHelper): what would change a host is unavailable, nothing is asked.
    if Self.demoRoutes.contains(route) { throw HelperFailure(code: "unavailable", message: "This is a demo host.") }
    #if os(iOS)
    if let helper = context.scripted.withLock({ $0.links[route]?.0 }) {
      guard epoch == nil || epoch == context.objects.epoch else { throw LinkError.lost }
      do { return try await helper.call(command, params, route: route, numbered: numbered, sent: sent) }
      catch LinkError.outcome(let outcome) { throw Self.failure(outcome, command: C.name) }
    }
    #endif
    #endif
    let admitted = try AppReplay.request()
    defer { AppReplay.complete(admitted) }
    #if DEBUG
    let index = context.note(route, C.command(params))
    #endif
    let owner = epoch ?? context.objects.epoch
    do {
      if AppReplay.fixture, epoch == nil, route == 0 {
        let helper = try await self.helper(recording: true)
        let owner = context.objects.epoch
        return try await Self.request(on: self, route: route, epoch: owner) {
          guard try await self.helper(epoch: owner, recording: true) === helper else { throw LinkError.lost }
          return try await helper.call(command, params, route: route,
                                       numbered: AppReplay.numbered(helper, route: route, name: C.name, then: numbered), sent: sent)
        }
      }
      return try await Self.request(on: self, route: route, epoch: owner) {
        let helper = try await self.helper(epoch: owner)
        return try await helper.call(command, params, route: route,
                                     numbered: AppReplay.numbered(helper, route: route, name: C.name, then: numbered), sent: sent)
      }
    }
    catch LinkError.routeEnded { throw LinkError.lost }
    // The helper's own word for a call whose connection ended under it (parts.rs `Part`: "lost"): the call may have run,
    // as when the link itself ends with it in flight.
    catch LinkError.outcome(.error("lost")) { throw LinkError.lost }
    catch LinkError.outcome(let outcome) {
      #if DEBUG
      if let index { context.asked.withLock { if index < $0.count, $0[index].route == route { $0[index].refused = true } } }
      #endif
      throw Self.failure(outcome, command: C.name)
    }
  }

  static func failure(_ outcome: Api.Outcome, command: String) -> HelperFailure {
    switch outcome {
    case .error(let message):
      let parts = message.split(separator: ":", maxSplits: 1, omittingEmptySubsequences: false)
      guard parts.count == 2, !parts[0].isEmpty, parts[0].allSatisfy({ $0.isLowercase || $0 == "_" }) else { return HelperFailure(code: "helper", message: message) }
      if parts[0] == "too_large" { return .tooLarge }
      return HelperFailure(code: String(parts[0]), message: parts[1].trimmingCharacters(in: .whitespaces))
    case .gone: return HelperFailure(code: "expired", message: command + ": what it names has ended.")
    default: return HelperFailure(code: "unsupported", message: command + " is not served.")
    }
  }

  /// A route's accepted operation includes the cleanup its failed calls must finish before that route closes.
  /// `cleanup`: an object's close the app already asked for. Closing its route ends pending calls before draining
  /// their cleanup; detach still drains before relinquishing ownership.
  static func request<T>(route: UInt64, epoch: UInt64, cleanup: Bool = false, isolation: isolated (any Actor)? = #isolation,
                         _ body: () async throws -> T) async throws -> T {
    try await request(on: shared, route: route, epoch: epoch, cleanup: cleanup, isolation: isolation, body)
  }

  /// `request` on a given helper (an actor's nonisolated method cannot take the caller's isolation itself).
  static func request<T>(on helper: AppHelper, route: UInt64, epoch: UInt64, cleanup: Bool = false,
                         isolation: isolated (any Actor)? = #isolation, _ body: () async throws -> T) async throws -> T {
    #if DEBUG && os(iOS)
    // Composite operations on a scripted route use its own link, not the live helper's route ownership.
    if helper.context.scripted.withLock({ $0.links[route] != nil }) {
      guard epoch == helper.context.objects.epoch else { throw LinkError.lost }
      return try await body()
    }
    #endif
    let admitted = try await helper.admit(HostKey(epoch: epoch, route: route), parent: lease, cleanup: cleanup)
    defer { helper.complete(admitted) }
    return try await $lease.withValue(admitted) { try await body() }
  }

  private func admit(_ host: HostKey, parent: Lease?, cleanup: Bool) throws -> Lease {
    guard owns(host.route, epoch: host.epoch) else { throw LinkError.routeEnded }
    let open = host.route == 0 || hosts[host.route] != nil && (hostClosings[host] == nil || cleanup)
    next &+= 1
    let lease = Lease(host: host, id: next)
    return try requests.withLock { requests in
      guard open || parent.map({ $0.host == host && requests[host]?[$0.id] != nil }) == true else { throw LinkError.routeEnded }
      let (values, more) = AsyncStream<Void>.makeStream()
      requests[host, default: [:]][lease.id] = (values, more)
      return lease
    }
  }

  private nonisolated func complete(_ lease: Lease) {
    let more = requests.withLock { requests in
      let more = requests[lease.host]?.removeValue(forKey: lease.id)?.more
      if requests[lease.host]?.isEmpty == true { requests[lease.host] = nil }
      return more
    }
    more?.finish()
  }

  func helper(epoch: UInt64? = nil, recording: Bool = false, taking: Helper? = nil) async throws -> Helper {
    let admitted = try AppReplay.request()
    defer { AppReplay.complete(admitted) }
    // A case lease admitted before stop still belongs to this lifetime: stop waits
    // for that borrow before ending it. It cannot admit work after final case close.
    guard (journal || recording || !AppReplay.stopped), !AppReplay.closed else { throw HelperFailure(code: "closed", message: "The helper has closed; start a new runtime before requesting more I/O.") }
    if let epoch, context.objects.epoch != epoch { throw LinkError.lost }
    if let current, current.running() {
      guard taking == nil || taking === current.helper else { throw LinkError.lost }
      return current.helper
    }
    if current != nil {
      await end()
      if let epoch, context.objects.epoch != epoch { throw LinkError.lost }
    }
    _ = await closing?.value
    closing = nil
    if let epoch, context.objects.epoch != epoch { throw LinkError.lost }
    if stopped { stopping = nil; stopped = false }
    if let current {
      guard taking == nil || taking === current.helper else { throw LinkError.lost }
      return current.helper
    }
    if let starting {
      let helper = try await starting.value
      guard taking == nil || taking === helper else { throw LinkError.lost }
      if let epoch, context.objects.epoch != epoch { throw LinkError.lost }
      return helper
    }
    let task = Task {
      guard let taking else { return try await self.start() }
      guard journal, let epoch, let owner = self.peer else { throw LinkError.lost }
      let (lifetime, began) = try await owner.take(taking, epoch: epoch)
      (current, started) = (lifetime, began)
      serial.task { [weak self] in
        _ = await lifetime.ended.value
        await self?.lost(lifetime.helper)
      }
      return taking
    }
    starting = task
    defer { starting = nil }
    let helper = try await task.value
    guard taking == nil || taking === helper else { throw LinkError.lost }
    if let epoch, context.objects.epoch != epoch { throw LinkError.lost }
    return helper
  }

  /// Before case code runs, SystemValues may classify the first physical peer as its recorder.
  /// Transfer the owned lifetime without reopening its transport or changing the objects' epoch.
  private func take(_ helper: Helper, epoch: UInt64) throws -> (Lifetime, ContinuousClock.Instant) {
    guard !journal, !stopped, starting == nil, closing == nil, context.objects.epoch == epoch,
          hosts.isEmpty, ownedRoutes.isEmpty, let current, current.helper === helper, current.running() else { throw LinkError.lost }
    self.current = nil
    return (current, started)
  }

  /// A helper just started has the defaults: it hears the settings that are not (`Settings`).
  private func greet(_ helper: Helper) async {
    _ = Self.followPower
    told = Settings()
    await tell(helper)
  }

  private func start() async throws -> Helper {
    let epoch = context.objects.epoch
    let role: HelperTransportRole = journal ? .journal : .runtime
    let currentSettings = context.settings.withLock { $0 }
    let connection = try await transport.open(
      role: role,
      epoch: epoch,
      settings: currentSettings,
      onNotify: { [weak self] notify, route in self?.notify(notify, route: route, epoch: epoch) },
      serve: { [weak self] command, route in await self?.serve(command, route: route) ?? .unsupported }
    )
    let helper = connection.helper
    (current, started) = ((helper, connection.isRunning, connection.ended), .now)
    latest = connection
    serial.task { [weak self] in
      _ = await connection.ended.value
      await self?.lost(helper)
    }
    await greet(helper)
    return helper
  }

  /// A notification's handling that hops to its actor, after the one before it of its stream (spec "Mosh": updates keep
  /// their order inside a stream; streams stay independent): a later notice is never applied before an earlier one.
  private nonisolated func ordered(_ stream: Stream, _ body: @escaping @Sendable () async -> Void) {
    context.streams.withLock { streams in
      let previous = streams[stream]
      streams[stream] = AppReplay.receive {
        await previous?.value
        await body()
      }
    }
  }

  /// A notification, in the order the helper sent them, on the link's own reader (handlers hop to their actor
  /// themselves): a host's end to its watcher, the rest to the object (ids are the app's, one space over every route).
  private nonisolated func notify(_ notify: Api.Notify, route: UInt64, epoch: UInt64) {
    guard context.objects.epoch == epoch else { return }
    if route == 0, case .ssh(.authentication(let authentication)) = notify {
      ordered(.login(authentication.open)) {
        guard self.context.objects.epoch == epoch, let login = self.context.logins.withLock({ $0[authentication.open] }) else { return }
        await login.state(authentication)
      }
      return
    }
    #if canImport(AppKit)
    // A pane's login before its tree shows it (its `dispatch-helper ssh`): what its ssh.ended may need.
    if route == 0, case .ssh(.connecting(let connecting)) = notify {
      let hook = context.sshHooks.withLock { $0.connecting }
      Task { @MainActor in hook(connecting.route, connecting.scope) }
      return
    }
    #endif
    if route == 0, case .ssh(.ended(let ended)) = notify {
      #if canImport(AppKit)
      let hook = context.sshHooks.withLock { $0.ended }
      Task { @MainActor in hook(ended.route, ended.why) }
      #endif
      ordered(.route(ended.route)) { await self.ended(ended.route, Ending(why: ended.why, refused: ended.refused), epoch: epoch) }
      return
    }
    // A route's round trip (ssh.rtt): its host's latency (the Mac's stats view, the iPhone's host session).
    if route == 0, case .ssh(.rtt(let rtt)) = notify { Stats.heard(rtt); return }
    #if canImport(AppKit)
    // A host opened from a pane (its `dispatch-helper ssh`): a route the app did not ask for, a host as ssh.open's.
    if route == 0, case .ssh(.opened(let opened)) = notify {
      let hook = context.sshHooks.withLock { $0.typed }
      ordered(.route(opened.route)) {
        guard let host = await self.opened(opened, epoch: epoch) else { return }
        await MainActor.run {
          guard self.context.objects.epoch == epoch else { return }
          hook(opened.route, host, opened)
        }
      }
      return
    }
    #endif
    if case .stats = notify { Stats.listen() }
    context.objects.deliver(notify, route: route, epoch: epoch)
  }

  /// The helper's calls: a host login's question goes to the login of the ssh.open it names; nothing else is served.
  private nonisolated func serve(_ command: Api.Command, route: UInt64) async -> Api.Outcome {
    #if os(macOS)
    // Consent (permission.ask) is the app's choice per consent scope, whoever's login asks: an ssh.open of the app's
    // or a pane's `dispatch-helper ssh`, whose question names its own call, not one of the app's.
    if route == 0, case .permission(.ask(let ask)) = command,
       let consent = context.sshHooks.withLock({ $0.consent }) {
      return .ok(await consent(ask).encoded())
    }
    #endif
    let open: UInt64? = switch command {
    case .ssh(.trust(let ask)): ask.open
    case .ssh(.sign(let ask)): ask.open
    case .ssh(.password(let ask)): ask.open
    case .ssh(.keyboardInteractive(let ask)): ask.open
    case .permission(.ask(let ask)): ask.parent
    default: nil
    }
    guard route == 0, let open, let login = context.logins.withLock({ $0[open] }) else { return .unsupported }
    return await login.question(command)
  }

  /// The helper ended: every open object and host hears it.
  private func lost(_ helper: Helper) {
    guard current?.helper === helper else { return }
    current = nil
    if !journal { context.objects.end(); Stats.end() }
    for host in hosts.values { host.more.yield(Ending(why: "helper ended")); host.more.finish() }
    hosts = [:]
    ownedRoutes = [:]
  }

  /// Whether the app shows a pane now (mux.show).
  func show(_ pane: UInt16, _ shown: Bool, route: UInt64, epoch: UInt64) async throws {
    guard let current, current.running(), context.objects.epoch == epoch else { return }
    // The link's clock (spec: time relative to the protocol's start); captures compare it by its presence only.
    let at = UInt64((ContinuousClock.now - started) / .milliseconds(1))
    try await send(Api.Commands.MuxShow.self, .init(pane: pane, shown: shown, at: at), route: route, epoch: epoch)
  }

  /// ssh.open: the host's route, and its end. `login` answers what opening it asks (the app's own credentials).
  func open(_ given: Api.SshOpenParams, login: Login? = nil) async throws -> Host {
    var params = given
    let epoch = context.objects.epoch
    if let logical = params.client {
      if clients.epoch != epoch {
        #if os(iOS)
        for client in clients.values.values { Helper.hold(client: client, false) }
        #endif
        clients = (epoch, [:])
      }
      // Concurrent hosts reach this actor in either order: record each logical client's wire identity by its input.
      let client = clients.values[logical] ?? AppReplay.made(kind: "ssh.client", input: logical) { System.uuid().uuidString }
      #if os(iOS)
      if clients.values[logical] == nil { Helper.hold(client: client, true) }
      #endif
      clients.values[logical] = client
      params.client = client
    }
    let number = OSAllocatedUnfairLock<UInt64?>(initialState: nil)
    defer { if let n = number.withLock({ $0 }) { _ = context.logins.withLock { $0.removeValue(forKey: n) } } }
    let opened: Api.Commands.SshOpen.Result
    do {
      opened = try await self.call(Api.Commands.SshOpen.self, params, epoch: epoch, numbered: { n in
        number.withLock { $0 = n }
        if let login { self.context.logins.withLock { $0[n] = login } }
      })
    } catch LinkError.lost {
      // The iPhone's helper, in this app, failed: that is why, not the host.
      guard let latest, !latest.isRunning(), let why = await latest.why() else { throw LinkError.lost }
      throw HelperFailure(code: "helper", message: "Dispatch’s own helper stopped before it reached the host: " + why)
    }
    context.carriers.withLock { $0[opened.route] = (opened.transport, opened.reason) }
    guard context.objects.epoch == epoch else { throw LinkError.lost }
    guard ownedRoutes[opened.route] != .closed, ownedRoutes[opened.route] != .retained else { throw LinkError.lost }
    if let known = hosts[opened.route] {
      ownedRoutes[opened.route] = .active
      return Host(epoch: epoch, route: opened.route, host: opened.host, reason: opened.reason, ended: known.ended)
    }
    let (ended, more) = AsyncStream<Ending>.makeStream(bufferingPolicy: .bufferingNewest(1))
    hosts[opened.route] = (ended, more)
    ownedRoutes[opened.route] = .active
    return Host(epoch: epoch, route: opened.route, host: opened.host, reason: opened.reason, ended: ended)
  }

  #if os(iOS)
  /// A host's run ended, its last `open` with it: the linked helper frees the hardware key it kept for the run's logins.
  func retire(client logical: String) {
    if let client = clients.values.removeValue(forKey: logical) { Helper.hold(client: client, false) }
  }
  #endif

  /// A host typed in a pane (ssh.opened): its route and its end, as `open` gives them. A later ssh.opened for the
  /// same route (the launcher's later state: its login terminal, a carrier decision) is the same host, its end the same.
  func opened(_ opened: Api.SshOpened, epoch: UInt64) -> Host? {
    context.carriers.withLock { $0[opened.route] = (opened.transport, opened.reason) }
    guard context.objects.epoch == epoch, ownedRoutes[opened.route] != .closed, ownedRoutes[opened.route] != .retained else { return nil }
    ownedRoutes[opened.route] = .active
    if let known = hosts[opened.route] { return Host(epoch: epoch, route: opened.route, host: opened.host, reason: opened.reason, ended: known.ended) }
    let (ended, more) = AsyncStream<Ending>.makeStream(bufferingPolicy: .bufferingNewest(1))
    hosts[opened.route] = (ended, more)
    return Host(epoch: epoch, route: opened.route, host: opened.host, reason: opened.reason, ended: ended)
  }

  func close(_ host: Host) async throws {
    guard context.objects.epoch == host.epoch else { return }
    let key = HostKey(epoch: host.epoch, route: host.route)
    if let lease = Self.lease, lease.host == key, requests.withLock({ $0[key]?[lease.id] != nil }) {
      throw HelperFailure(code: "owner", message: "A route cannot close inside its own accepted request.")
    }
    for _ in 0... {
      guard let task = hostClosings[key] else { break }
      try await task.value
      guard context.objects.epoch == host.epoch else { return }
    }
    guard context.objects.epoch == host.epoch, ownedRoutes[host.route] != .closed,
          ownedRoutes[host.route] == .retained || hosts[host.route] != nil else { return }
    let task = Task {
      defer { hostClosings.removeValue(forKey: key) }
      // Already-accepted object closes need the live route to acknowledge them. Do not drain
      // ordinary requests here: a pending read may finish only when ssh.close ends its route.
      await self.drainReleases(host)
      #if os(macOS)
      await PaneBackend.flush(route: host.route, epoch: host.epoch)
      #endif
      guard context.objects.epoch == host.epoch else { return }
      ownedRoutes[host.route] = .closed
      try await self.call(Api.Commands.SshClose.self, Api.SshRoute(route: host.route), epoch: host.epoch)
      // The route is gone: a reader still waiting on one of its objects (a list whose first value waits for its
      // summaries) hears it ended, as when the helper ends the route (`ended`), instead of waiting for good.
      context.objects.end(route: host.route)
      try await self.drain(host)
      guard context.objects.epoch == host.epoch else { return }
      Stats.end(route: host.route)
      hosts.removeValue(forKey: host.route)?.more.finish()
    }
    hostClosings[key] = task
    try await task.value
  }

  /// The returned ownership is retained only after this epoch's helper acknowledged retirement.
  func detach(_ host: Host) async throws -> Host {
    guard context.objects.epoch == host.epoch else { throw LinkError.lost }
    let key = HostKey(epoch: host.epoch, route: host.route)
    if let lease = Self.lease, lease.host == key, requests.withLock({ $0[key]?[lease.id] != nil }) {
      throw HelperFailure(code: "owner", message: "A route cannot detach inside its own accepted request.")
    }
    for _ in 0... {
      guard let task = hostClosings[key] else { break }
      try await task.value
      guard context.objects.epoch == host.epoch else { throw LinkError.lost }
    }
    guard context.objects.epoch == host.epoch else { throw LinkError.lost }
    if ownedRoutes[host.route] == .retained { return host }
    guard ownedRoutes[host.route] == .active, hosts[host.route] != nil else { throw LinkError.lost }
    let task = Task {
      defer { hostClosings.removeValue(forKey: key) }
      try await self.drain(host)
      guard context.objects.epoch == host.epoch else { throw LinkError.lost }
      try await self.call(Api.Commands.SshDetach.self, Api.SshDetachParams(route: host.route), epoch: host.epoch)
      guard context.objects.epoch == host.epoch else { throw LinkError.lost }
      ownedRoutes[host.route] = .retained
      hosts.removeValue(forKey: host.route)?.more.finish()
    }
    hostClosings[key] = task
    try await task.value
    return host
  }

  private func drain(_ host: Host) async throws {
      let key = HostKey(epoch: host.epoch, route: host.route)
      for _ in 0... {
        let streams = requests.withLock { $0[key]?.values.map(\.stream) ?? [] }
        guard !streams.isEmpty else { break }
        for stream in streams { for await _ in stream {} }
      }
      await drainReleases(host)
  }

  private func drainReleases(_ host: Host) async {
      for _ in 0... {
        guard context.objects.epoch == host.epoch else { return }
        let tasks = context.releases.withLock { $0.filter { $0.key.epoch == host.epoch && $0.key.route == host.route }.map(\.value) }
        guard !tasks.isEmpty else { break }
        for task in tasks { await task.value }
      }
      guard context.objects.epoch == host.epoch else { return }
  }

  private func ended(_ route: UInt64, _ ending: Ending, epoch: UInt64) {
    guard context.objects.epoch == epoch else { return }
    Stats.end(route: route)
    context.objects.end(route: route)
    guard let host = hosts.removeValue(forKey: route)?.more else { return }
    host.yield(ending)
    host.finish()
  }

  /// A remote route can admit calls only after this helper opened it. Ending a host does not erase its ownership.
  private func owns(_ route: UInt64, epoch: UInt64) -> Bool {
    context.objects.epoch == epoch && (route == 0 || ownedRoutes[route] != nil && ownedRoutes[route] != .closed)
  }

  /// Whether a helper runs now.
  func running() -> Bool { current?.running() ?? false }

  /// An object's end: it leaves the table, and the helper it was open on hears `command` while it runs. One that ended
  /// closed it with itself: then nothing goes, and a close never starts a helper (one would be outside any journal).
  @discardableResult
  static func release<C: Api.Call>(_ object: Objects.Key, _ command: C.Type, _ params: C.Params, route: UInt64, context: String? = nil,
                                   after opening: Task<Void, Never>? = nil) -> Task<Void, Never>? where C: SendableMetatype, C.Params: Sendable {
    shared.release(object, command, params, route: route, context: context, after: opening)
  }

  @discardableResult
  nonisolated func release<C: Api.Call>(_ object: Objects.Key, _ command: C.Type, _ params: C.Params, route: UInt64, context label: String? = nil,
                                        after opening: Task<Void, Never>? = nil) -> Task<Void, Never>? where C: SendableMetatype, C.Params: Sendable {
    precondition(object.route == route, "An object closes on its original route")
    guard let epoch = self.context.objects.close(object) else { return nil }
    guard let admitted = AppReplay.admit() else { return nil }
    return self.context.releases.withLock { tasks in
      let task = Task {
        defer {
          self.context.releases.withLock { $0[object] = nil }
          AppReplay.complete(admitted)
        }
        // The object's open first (`opening`): a close the helper hears before it is refused.
        await opening?.value
        do { try await self.send(C.self, params, route: route, epoch: epoch, closing: object) }
        catch where Self.alreadyEnded(error) {
          // The helper no longer has it: a capability this connection gave up (Chat switched off) ends that part's
          // objects there without a notice, so the close has nothing left to do.
          diagnostic("App object close: already ended on the helper" + (label.map { " " + $0 } ?? ""))
        } catch {
          if let label { diagnostic("App object close failure: " + label + " error=\(error)") }
          AppReplay.fail(error)
        }
      }
      tasks[object] = task
      return task
    }
  }

  /// A close the helper refused because the object is no longer this connection's (surface.rs `unowned`), or one whose
  /// route went with its host while it was in flight (`lost`): either way the object is gone and nothing is left to close.
  static func alreadyEnded(_ error: any Error) -> Bool {
    switch error as? LinkError {
    case .lost?, .routeEnded?: return true
    case .outcome(.error(let message))?: return message == "permission_denied: this connection does not own that object" || message == "lost"
    default: return false
    }
  }

  /// `command` to the helper of `epoch` (an object's: `Objects.epoch`, `Objects.close`), if it still runs: what an
  /// object asks goes only to the helper it is open on, and never starts one.
  /// `numbered` as `Helper.call`'s: the call went out (its number), before its reply.
  func send<C: Api.Call>(_ command: C.Type, _ params: C.Params, route: UInt64, epoch: UInt64, closing: Objects.Key? = nil,
                         numbered: @escaping @Sendable (UInt64) -> Void = { _ in }) async throws where C.Params: Sendable {
    let admitted = try AppReplay.request()
    defer { AppReplay.complete(admitted) }
    if let closing {
      guard closing.epoch == epoch, closing.route == route else { throw HelperFailure(code: "owner", message: "A cleanup must use its object’s helper and route.") }
      // An open rejected before route admission could not have reached a part. Retire its local object only.
      guard owns(route, epoch: epoch) else { return }
    }
    guard let current, current.running(), context.objects.epoch == epoch else { return }
    #if DEBUG
    context.note(route, C.command(params))
    #endif
    do {
      try await Self.request(on: self, route: route, epoch: epoch, cleanup: closing != nil) {
        _ = try await current.helper.call(command, params, route: route,
                                        numbered: AppReplay.numbered(current.helper, route: route, name: C.name, then: numbered))
      }
    }
    catch LinkError.routeEnded { if closing == nil { throw LinkError.routeEnded } }
  }

  /// Ends the helper and waits until it did: its exit status (none: none ran, or the linked helper).
  @discardableResult
  func stop(rotate: Bool = false) async -> Int32? {
    if journal {
      _ = try? await starting?.value
      let epoch = AppReplay.epoch
      let status = await end()
      return closedIn == epoch ? status : nil
    }
    guard !AppReplay.retiring else { return nil }
    if stopped, !AppReplay.stopped { stopping = nil; stopped = false }
    if let stopping {
      let status = await stopping.value
      if rotate { AppReplay.rotate() }
      return status
    }
    AppReplay.beginStop()
    let task = Task {
      // Runtime cleanup has joined its owned calls. Case observations may still be
      // waiting for that cleanup, so only the case owner drains their admission.
      // Send already queued journal rows before transferring the recording lease.
      if !flushing {
        flushing = true
        await AppReplay.flush()
        flushing = false
      }
      // The case keeps its recording lease when the runtime relinquishes its backend.
      // Admitted case rows wait for the actual backend close before the journal starts.
      let ending = Task {
        await AppReplay.relinquish()
        return await self.end()
      }
      AppReplay.handoff(after: ending)
      AppReplay.stopped = true
      let status = await ending.value
      await AppReplay.transferred()
      stopped = true
      AppReplay.endStop(rotate: rotate)
      return status
    }
    stopping = task
    return await task.value
  }

  /// Ends the helper and waits until it did, without waiting for the journal: replacing a dead one is the journal's own
  /// doing (its row waits for the next start), where a flush would wait on itself.
  @discardableResult
  private func end() async -> Int32? {
    if closing == nil, let current {
      if !journal {
        let epoch = context.objects.epoch
        // Accepted object closes keep this helper and epoch until their replies arrive.
        for _ in 0... {
          let tasks = context.releases.withLock { $0.filter { $0.key.epoch == epoch }.map(\.value) }
          guard !tasks.isEmpty else { break }
          for task in tasks { await task.value }
        }
      }
      if closing == nil, self.current?.helper === current.helper {
        let (helper, ended) = (current.helper, current.ended)
        lost(helper)
        closedIn = AppReplay.epoch
        closing = serial.task {
          // The link's last call (System.close): the helper has it before the link ends, so a recording ends where the app
          // ended it and a replay fails when the app ends it before doing what the recording did first.
          if current.running() { _ = try? await helper.call(Api.Commands.SystemClose.self, .init()) }
          await helper.close()
          return await ended.value
        }
      }
    }
    return await closing?.value
  }
}

/// Platform-native `HelperTransport` boundary: isolates C-ABI linked helper startup (iOS / `DISPATCH_LINKED_HELPER`),
/// subprocess spawning (macOS `dispatch-helper local`/`journal`), and `AppReplay` peer/capture binding from `AppHelper`.
private final class PlatformHelperTransport: HelperTransport, @unchecked Sendable {
  private let serial = Serial("platform-helper-transport")

  func open(
    role: HelperTransportRole,
    epoch: UInt64,
    settings: HelperTransportSettings,
    onNotify: @escaping @Sendable (Api.Notify, UInt64) -> Void,
    serve: @escaping @Sendable (Api.Command, UInt64) async -> Api.Outcome
  ) async throws -> HelperTransportConnection {
    #if os(iOS)
    return try await openEmbedded(role: role, epoch: epoch, onNotify: onNotify, serve: serve)
    #else
    #if DEBUG && DISPATCH_LINKED_HELPER
    if AppReplay.replaying || (role == .journal && AppReplay.capture != nil) {
      return try await openEmbedded(role: role, epoch: epoch, onNotify: onNotify, serve: serve)
    }
    #endif
    return try await openSubprocess(role: role, epoch: epoch, settings: settings, onNotify: onNotify, serve: serve)
    #endif
  }

  #if os(iOS) || (DEBUG && DISPATCH_LINKED_HELPER)
  private func openEmbedded(
    role: HelperTransportRole,
    epoch: UInt64,
    onNotify: @escaping @Sendable (Api.Notify, UInt64) -> Void,
    serve: @escaping @Sendable (Api.Command, UInt64) async -> Api.Outcome
  ) async throws -> HelperTransportConnection {
    let journal = (role == .journal)
    var replayIndex: Int?
    // No processes on the iPhone: the helper runs in this app, through its C entry (no local ptys in that build),
    // recording into the case AppReplay records; a replay's start is the recorded case's next one, served by the replay
    // crate's peer in the same library (test builds), as replay-peer serves the Mac's app.
    let opened: (helper: Helper, ended: Task<String?, Never>)?
    #if DEBUG
    if AppReplay.replaying {
      guard let start = AppReplay.start() else { throw HelperFailure(code: "replay", message: "A replay needs its recorded case.") }
      replayIndex = start.index
      opened = Helper.replayed(case: start.case.path, start: start.index)
    } else if journal, let capture = AppReplay.capture {
      if let recorder = Helper.journal(capture: capture) {
        AppReplay.observing(recorder.observe, bind: recorder.bind)
        opened = (recorder.helper, recorder.ended)
      } else { opened = nil }
    } else if let capture = AppReplay.capture {
      if let observed = Helper.observedLinked(capture: capture, binding: { AppReplay.observing(linked: $0, epoch: epoch) }) {
        replayIndex = observed.index; opened = (observed.helper, observed.ended)
      } else { opened = nil }
    } else { opened = Helper.linked(capture: AppReplay.capture) }
    #else
    opened = Helper.linked()
    #endif
    guard let (helper, closed) = opened else { throw HelperFailure(code: "linked", message: "The linked helper did not start.") }
    if !journal { await helper.onNotify(onNotify) }
    await helper.serve(serve)
    await AppReplay.started(helper, replay: replayIndex, epoch: epoch, recorder: journal)
    // How it ended, once closed: a replay's peer says where the app left the recording, and the case fails with it.
    let ended = Task<Int32?, Never> {
      guard let why = await closed.value else { return 0 }
      if AppReplay.replaying { AppReplay.fail(HelperFailure(code: "replay", message: why)) }
      else if journal, AppReplay.capture != nil { AppReplay.fail(HelperFailure(code: "capture", message: why)) }
      return 1
    }
    return HelperTransportConnection(helper: helper, isRunning: { helper.source.running }, ended: ended, why: { await closed.value })
  }
  #endif

  #if !os(iOS)
  private func openSubprocess(
    role: HelperTransportRole,
    epoch: UInt64,
    settings: HelperTransportSettings,
    onNotify: @escaping @Sendable (Api.Notify, UInt64) -> Void,
    serve: @escaping @Sendable (Api.Command, UInt64) async -> Api.Outcome
  ) async throws -> HelperTransportConnection {
    let journal = (role == .journal)
    var replayIndex: Int?
    let process = Process(), input = Pipe(), output = Pipe()
    // A replay's start is the recorded case's next one, answered from its recording (the replay crate's replay-peer,
    // which a Debug test run names): the app's helper link without a helper.
    if AppReplay.replaying {
      guard let peer = System.environment("DISPATCH_REPLAY_PEER"), let start = AppReplay.start() else {
        throw HelperFailure(code: "replay", message: "A replay needs DISPATCH_REPLAY_PEER and its recorded case.")
      }
      replayIndex = start.index
      process.executableURL = URL(fileURLWithPath: peer)
      process.arguments = [start.case.path, String(start.index)]
    } else {
      process.executableURL = AppHelper.executable
      process.arguments = [journal ? "journal" : "local"]
    }
    #if DEBUG
    // A test's Git observations come from its fixture: the helper asks it, and a replay asks it what the recording did.
    if System.testing, let arguments = try GitFixture.arguments() { process.arguments! += arguments }
    #endif
    var environment = System.inherited
    // Every shell this helper starts names the app's executables, which its wrappers and agent hooks run (upstream
    // HerdrLaunch.nativeEnvironment, merged into each terminals.create): the helper passes these on (native/startup.rs
    // INTEGRATION). An app started from a Dispatch terminal inherits that terminal's; its own replace them.
    environment["DISPATCH_EXECUTABLE"] = System.executable.path
    environment["DISPATCH_HELPER_EXECUTABLE"] = AppHelper.executable.path
    // A recording journal's rows go to this helper: it records into the journal's case, whenever it starts (AppReplay).
    if let capture = AppReplay.capture { environment["DISPATCH_CAPTURE"] = capture }
    // A test's helper (and the shells it starts) lives in the test's home, not the account's.
    if System.testing { environment["HOME"] = System.home.path }
    AppHelper.launchEnvironment(&environment, settings)
    process.environment = environment
    process.currentDirectoryURL = System.home
    process.standardInput = input
    process.standardOutput = output
    let (exited, more) = AsyncStream<Int32>.makeStream(bufferingPolicy: .bufferingNewest(1))
    process.terminationHandler = { process in
      more.yield(process.terminationStatus)
      more.finish()
    }
    // Helper owns these descriptors; Foundation's Pipe handles are closed once the process has its ends.
    let read = fcntl(output.fileHandleForReading.fileDescriptor, F_DUPFD_CLOEXEC, 0)
    let write = fcntl(input.fileHandleForWriting.fileDescriptor, F_DUPFD_CLOEXEC, 0)
    defer {
      for handle in [input.fileHandleForReading, input.fileHandleForWriting, output.fileHandleForReading, output.fileHandleForWriting] {
        try? handle.close()
      }
    }
    do {
      guard read >= 0, write >= 0 else { throw POSIXError(POSIXErrorCode(rawValue: errno) ?? .EIO) }
      try process.run()
    } catch {
      if read >= 0 { Darwin.close(read) }
      if write >= 0 { Darwin.close(write) }
      throw error
    }
    #if DEBUG
    let observation = AppReplay.observing(process: process.processIdentifier, epoch: epoch)
    let helper = observation.map { Helper.observed(input: read, output: write, observe: $0.observe) } ?? Helper(input: read, output: write)
    if let observation { replayIndex = observation.index }
    #else
    let helper = Helper(input: read, output: write)
    #endif
    if !journal { await helper.onNotify(onNotify) }
    await helper.serve(serve)
    await AppReplay.started(helper, replay: replayIndex, epoch: epoch)
    nonisolated(unsafe) let child = process
    let ended = serial.task { () -> Int32? in
      var status: Int32?
      for await code in exited { status = code }
      #if DEBUG
      if let status { observation?.observe(child.terminationReason == .uncaughtSignal ? 6 : 5, Int64(status), []) }
      #endif
      // A replay's start failed where the app did not do what the recording did (replay-peer names it): the case fails
      // at once, also when the app itself stopped that start.
      if AppReplay.replaying, let status, status != 0 {
        AppReplay.fail(HelperFailure(code: "replay", message: "The replaying helper failed (exit status \(status))."))
      }
      return status
    }
    return HelperTransportConnection(helper: helper, isRunning: { child.isRunning && helper.source.running }, ended: ended)
  }
  #endif
}

#if DEBUG
extension Api.Command {
  /// The command as `AppHelper.asked` keeps it: key files, passphrases, seeds and Secure Enclave handles left out.
  var withoutKeyMaterial: Self {
    func bare(_ key: Api.SshKeyMaterial) -> Api.SshKeyMaterial {
      switch key {
      case .openssh: .openssh(.init())
      case .ed25519: .ed25519(.init())
      case .cryptoKitP256(let value): .cryptoKitP256(.init(publicKey: value.publicKey))
      case .unknown(let tag, _): .unknown(tag, [])
      }
    }
    switch self {
    case .ssh(.key(var params)):
      guard case .material(let source) = params.source else { return self }
      params.source = .material(.init(key: bare(source.key)))
      return .ssh(.key(params))
    case .ssh(.open(var params)):
      guard case .swift(var transport) = params.transport else { return self }
      transport.identity = []
      transport.credentials = transport.credentials?.map { credential in
        guard case .material(let value) = credential else { return credential }
        return .material(.init(key: bare(value.key)))
      }
      params.transport = .swift(transport)
      return .ssh(.open(params))
    default: return self
    }
  }
}
#endif
