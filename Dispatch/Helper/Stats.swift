import DispatchCore
import DispatchLink
import DispatchWire
import Foundation
import os

/// The stats part (spec "Stats"): stats.get asks a host for a send now and its faster rate; the helper pushes
/// stats.sample, stats.processes and stats.disk (home's; none without one) independently, newest only. The app's sampling
/// calls (HostSampler, RouteStatisticsProvider) take the newest push the route's helper sent (spec "Stats": stats are
/// state the helper pushes, last one wins; a get bumps the rate and asks for a send, it has no answer of its own).
enum Stats {
  /// What a reader waits for. A send's disk comes after its sample and processes (the part sorts them), so a new disk
  /// revision is a whole send: the default, as reads took whole sends before readers had topics.
  enum Topic: Hashable, Sendable { case all, sample, processes, disk }
  struct Revision: Sendable { var epoch: UInt64 = 0; var value = 0 }
  final class Reader: Sendable {
    let route: UInt64
    let topic: Topic
    private let hub: Hub
    private let cursor = OSAllocatedUnfairLock(initialState: Revision())
    init(route: UInt64 = 0, topic: Topic = .disk, hub: Hub = Stats.shared) {
      self.route = route
      self.topic = topic
      self.hub = hub
    }
    func next() async throws -> Pushed {
      let pushed = try await hub.next(route: route, topic: topic, after: cursor.withLock { $0 })
      cursor.withLock { $0 = Revision(epoch: pushed.epoch, value: pushed.versions[topic] ?? 0) }
      return pushed
    }
  }
  struct Pushed: Sendable, Equatable {
    var sample: Api.StatsSample?
    var processes: Api.StatsProcesses?
    var disk: Api.StatsDisk?
    /// The helper that sent it (AppHelper.objects.epoch): a route number names another host after a restart.
    var epoch: UInt64 = 0
    var versions: [Topic: Int] = [:]

    @discardableResult
    mutating func apply(_ notify: Api.Notify) -> Bool {
      let topic: Topic
      switch notify {
      case .stats(.sample(let value)): sample = value; topic = .sample
      case .stats(.processes(let value)): processes = value; topic = .processes
      case .stats(.disk(let value)): disk = value; topic = .disk
      default: return false
      }
      versions[topic, default: 0] += 1
      versions[.all, default: 0] += 1
      return true
    }
  }

  typealias Watcher = (epoch: UInt64, more: AsyncStream<Pushed>.Continuation)

  /// Instance-scoped stats & RTT hub replacing process-global mutable dictionaries on `Stats`.
  final class Hub: Sendable {
    let helper: AppHelper
    private let state = OSAllocatedUnfairLock(initialState: (listening: false, pushed: [UInt64: Pushed](),
                              waiting: [UInt64: [UUID: Watcher]]()))
    private let rtts = OSAllocatedUnfairLock(initialState: [UInt64: UInt32]())
    private let watchers = OSAllocatedUnfairLock(initialState: [UInt64: [UUID: AsyncStream<UInt32?>.Continuation]]())

    init(helper: AppHelper = .shared) {
      self.helper = helper
    }

    func next(route: UInt64 = 0, topic: Topic = .disk, after: Revision = .init()) async throws -> Pushed {
      try Task.checkCancellation()
      #if DEBUG
      if AppHelper.demoRoutes.contains(route), let pushed = Stats.demo?(route, after) { return pushed }
      #endif
      listen()
      // Starting the existing helper is distinct from asking it to increase a host's sampling rate.
      _ = try await helper.helper(recording: route == 0 && AppReplay.fixture)
      let objects = helper.context.objects
      let epoch = objects.epoch, id = UUID()
      let previous = after.epoch == epoch ? after.value : 0
      let (values, more) = AsyncStream<Pushed>.makeStream(bufferingPolicy: .bufferingNewest(1))
      state.withLock { state in
        state.waiting[route, default: [:]][id] = (epoch, more)
        if let pushed = state.pushed[route], pushed.epoch == epoch { more.yield(pushed) }
      }
      defer { state.withLock { $0.waiting[route]?[id] = nil }; more.finish() }
      guard objects.epoch == epoch else { throw LinkError.lost }
      for await pushed in values {
        try Task.checkCancellation()
        guard objects.epoch == epoch, pushed.epoch == epoch else { throw LinkError.lost }
        if (pushed.versions[topic] ?? 0) > previous { return pushed }
      }
      try Task.checkCancellation()
      throw LinkError.lost
    }

    func viewing(route: UInt64 = 0, sleep: @Sendable (Duration) async throws -> Void = Stats.interestWait) async {
      do {
        try Task.checkCancellation()
        _ = try await helper.helper(recording: route == 0 && AppReplay.fixture)
        let epoch = helper.context.objects.epoch
        while !Task.isCancelled {
          try await helper.call(Api.Commands.StatsGet.self, .init(), route: route, epoch: epoch)
          try await sleep(.seconds(60))
        }
      } catch { }
    }

    func heard(_ rtt: Api.SshRtt) {
      rtts.withLock { $0[rtt.route] = rtt.rtt }
      for watcher in watchers.withLock({ Array(($0[rtt.route] ?? [:]).values) }) { watcher.yield(rtt.rtt) }
    }

    func trips(route: UInt64, replayCached: Bool = true) -> AsyncStream<UInt32?> {
      AsyncStream(bufferingPolicy: .bufferingNewest(1)) { more in
        let id = UUID()
        watchers.withLock { $0[route, default: [:]][id] = more }
        more.onTermination = { [weak self] _ in self?.watchers.withLock { $0[route]?[id] = nil } }
        if replayCached, let rtt = rtts.withLock({ $0[route] }) { more.yield(rtt) }
      }
    }

    func listen() {
      let objects = helper.context.objects
      state.withLock { setup in
        guard !setup.listening else { return }
        objects.listen(part: Api.Commands.StatsGet.part) { [weak self] notify, route in
          guard let self else { return }
          let epoch = objects.epoch
          let scope = AppReplay.Scope(consumer: "stats.cache", epoch: epoch, route: route, object: 0)
          AppReplay.apply(scope) {
            let (pushed, watchers) = self.state.withLock { state -> (Pushed?, [Watcher]) in
              var pushed = state.pushed[route].flatMap { $0.epoch == epoch ? $0 : nil } ?? Pushed(epoch: epoch)
              guard pushed.apply(notify) else { return (nil, []) }
              state.pushed[route] = pushed
              return (pushed, Array((state.waiting[route] ?? [:]).values))
            }
            guard let pushed else { return }
            for watcher in watchers {
              if watcher.epoch == epoch { watcher.more.yield(pushed) } else { watcher.more.finish() }
            }
          }
        }
        setup.listening = true
      }
    }

    func end(route: UInt64? = nil) {
      let readers = state.withLock { state -> [Watcher] in
        let routes = route.map { [$0] } ?? Array(Set(state.pushed.keys).union(state.waiting.keys))
        return routes.flatMap { route -> [Watcher] in
          state.pushed[route] = nil
          return Array((state.waiting.removeValue(forKey: route) ?? [:]).values)
        }
      }
      for reader in readers { reader.more.finish() }
      rtts.withLock { if let route { $0[route] = nil } else { $0.removeAll() } }
      let trips = watchers.withLock { values -> [AsyncStream<UInt32?>.Continuation] in
        if let route { return Array((values.removeValue(forKey: route) ?? [:]).values) }
        defer { values.removeAll() }
        return values.values.flatMap { $0.values }
      }
      for trip in trips { trip.finish() }
    }
  }

  static let shared = Hub()

  /// A moment of a host's last 15 minutes, in percent; nil: a number the host could not read.
  struct Recorded: Sendable, Equatable {
    let date: Date
    let cpu: Double?
    let memory: Double?
    let disk: Double?
  }

  /// The 15 minutes the host's recorder kept (stats.history), also from while no app was connected; oldest first. Empty
  /// from a host that has no recorder yet, or lets none run.
  static func history(route: UInt64) async throws -> [Recorded] {
    #if DEBUG
    if AppHelper.demoRoutes.contains(route) { return [] }
    #endif
    let answer = try await AppHelper.call(Api.Commands.StatsHistory.self, .init(), route: route)
    let now = System.date()
    return answer.points.map {
      Recorded(date: now.addingTimeInterval(-Double($0.age) / 1000),
               cpu: StatisticsHistory.clampedPercent($0.cpu),
               memory: StatisticsHistory.clampedPercent($0.memory),
               disk: StatisticsHistory.clampedPercent($0.disk))
    }.sorted { $0.date < $1.date }
  }

  #if DEBUG
  /// A demo host's pushes (the iPhone's simulator demo, HostStatsDemo.install): on its route nothing reaches a helper.
  nonisolated(unsafe) static var demo: (@Sendable (UInt64, Revision) -> Pushed?)?
  #endif

  /// Read current state or await a revision after this reader's cursor. Waiting creates no view interest;
  /// a healthy background host may send only once in five minutes. Other topics never delay this one's readers.
  static func next(route: UInt64 = 0, topic: Topic = .disk, after: Revision = .init()) async throws -> Pushed {
    try await shared.next(route: route, topic: topic, after: after)
  }

  /// The wait between a viewer's stats.get calls (recorded on the Mac as its other waits are).
  #if canImport(AppKit)
  static let interestWait: @Sendable (Duration) async throws -> Void = { try await System.sleep(for: $0, "stats.interest") }
  #else
  static let interestWait: @Sendable (Duration) async throws -> Void = { try await Task.sleep(for: $0) }
  #endif
  /// Only an open stats surface owns this task. The helper owns sample cadence and Low Power Mode scaling.
  static func viewing(route: UInt64 = 0, sleep: @Sendable (Duration) async throws -> Void = interestWait) async {
    await shared.viewing(route: route, sleep: sleep)
  }

  /// Each route's link round trip as its helper said it last (ssh.rtt, ms), the newest only; none: no estimate yet.
  static func heard(_ rtt: Api.SshRtt) { shared.heard(rtt) }

  /// `route`'s round trips (ms) as its helper says them when they change: the newest so far first (unless
  /// `replayCached` is false, e.g. on wake), then each new one (`nil` when the helper clears its estimate).
  static func trips(route: UInt64, replayCached: Bool = true) -> AsyncStream<UInt32?> {
    shared.trips(route: route, replayCached: replayCached)
  }

  /// Hears independent topic updates, including the first unsolicited sample before any consumer exists.
  static func listen() { shared.listen() }

  /// The existing helper/route lifecycle ends its readers and forgets values from that connection.
  static func end(route: UInt64? = nil) { shared.end(route: route) }

  #if canImport(AppKit)
  /// A send as the app's sample, its processes and storage when asked. The
  /// part sends optional measured host fields; old notifications leave appended fields unavailable.
  static func host(_ pushed: Pushed, storage: Bool, processes: Bool) -> HostSample {
    var result = HostSample()
    (result.cpuAvailable, result.memoryAvailable, result.swapAvailable, result.networkAvailable) = (false, false, false, false)
    if let s = pushed.sample {
      // The rate, not the counters' presence, says CPU is shown (a first read has no interval yet).
      result.cpuAvailable = s.cpu != nil
      result.cpu = s.cpu ?? 0
      result.cores = s.cores
      result.load = s.effectiveLoads ?? []
      result.memoryAvailable = s.effectiveMemoryTotal != nil && s.effectiveMemoryUsed != nil
      result.memoryTotal = s.effectiveMemoryTotal ?? 0
      result.memoryUsed = s.effectiveMemoryUsed ?? 0
      result.networkAvailable = s.received != nil && s.sent != nil
      result.receivedPerSecond = s.received ?? 0
      result.sentPerSecond = s.sent ?? 0
      result.swapAvailable = s.swapUsed != nil
      result.swapUsed = s.swapUsed ?? 0
      result.uptime = s.uptime ?? 0
    }
    if processes, let p = pushed.processes {
      result.processes = Self.processes(p)
      result.processesPartial = p.truncated
    }
    if storage, let disk = pushed.disk {
      (result.diskTotal, result.diskFree) = (disk.total, disk.available)
      result.volumes = disk.volumes?.dropFirst().map { HostVolume(path: $0.paths.joined(separator: " · "), total: $0.total, free: $0.available) } ?? []
    }
    return result
  }

  static func processes(_ p: Api.StatsProcesses) -> [HostProcess] {
    p.rows.map { HostProcess(id: Int($0.pid), name: $0.name, cpu: $0.cpu, memory: $0.rss ?? 0) }
  }
  #endif
}

#if canImport(AppKit)
/// A host's stats from its helper's stats part over its route (ssh.open). The link's own state gives latency (ssh.rtt),
/// not a ping.
@MainActor
final class RouteStatisticsProvider: SSHStatisticsSampling {
  let id: SSHConnectionID
  let scope: HostIntegrationScope
  let host: String
  let hostname: String?
  let uid: UInt32
  let route: UInt64
  private let samples: Stats.Reader
  private let rows: Stats.Reader
  private let storage: Stats.Reader
  let supportsStatistics = true
  let supportsProcesses = true

  init(id: SSHConnectionID, scope: HostIntegrationScope, greeting: SSHGreeting, route: UInt64) {
    (self.id, self.scope, host, hostname, uid, self.route) = (id, scope, greeting.host, greeting.hostname, greeting.uid, route)
    samples = Stats.Reader(route: route, topic: .sample)
    rows = Stats.Reader(route: route, topic: .processes)
    storage = Stats.Reader(route: route, topic: .disk)
  }

  func trips() -> AsyncStream<UInt32?>? { Stats.trips(route: route) }
  func trips(replayCached: Bool) -> AsyncStream<UInt32?>? { Stats.trips(route: route, replayCached: replayCached) }

  func measuredSample() async throws -> SSHStatisticsSample? {
    let pushed = try await samples.next()
    guard let s = pushed.sample else { return nil }
    // The helper owns counter history; measured rates do not need a second App-side delta.
    let counters = SSHStatisticsCounters(memoryTotal: s.effectiveMemoryTotal, memoryUsed: s.effectiveMemoryUsed,
                                         swapTotal: s.swapTotal, swapUsed: s.swapUsed, load: s.effectiveLoads, uptime: s.uptime)
    return SSHStatisticsSample(date: System.date(), counters: counters, cpu: s.cpu, cores: s.cores, receivedPerSecond: s.received, sentPerSecond: s.sent)
  }

  func measuredProcesses() async throws -> (processes: [HostProcess], partial: Bool)? {
    guard let p = try await rows.next().processes else { return nil }
    return (Stats.processes(p), p.truncated)
  }

  /// Complete measured filesystems; an older helper retains the inherited home-disk fallback.
  func disks() async throws -> [SSHStatisticsDisk] {
    (try await storage.next().disk).map { disk in
      disk.volumes.map { $0.map { SSHStatisticsDisk(paths: $0.paths, identity: $0.identity, total: $0.total, free: $0.available) } }
        ?? [SSHStatisticsDisk(paths: [], identity: "", total: disk.total, free: disk.available)]
    } ?? []
  }

  func viewing() async { await Stats.viewing(route: route) }
  func history() async throws -> [Stats.Recorded] { try await Stats.history(route: route) }
}
#endif

extension Api.StatsSample {
  var effectiveMemoryTotal: UInt64? { memoryTotal ?? memory?.total }
  var effectiveMemoryUsed: UInt64? { memoryUsed ?? memory?.used }
  var effectiveLoads: [Double]? { loads ?? load.map { [$0] } }
}
