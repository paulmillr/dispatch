import Foundation
import Synchronization

/// The phone's periodic reads of its hosts on one clock (docs/ios.md, Traffic): an unviewed host's stats reads and the
/// branch poll end their waits on the same 15 s ticks of the wall clock (the stats chart's bars), so every host's reads
/// come together and a cellular radio, whose tail lasts about 10 s after a burst, can idle between them instead of
/// never. The link's liveness is the helpers' own heartbeat, not a read of the app's.
enum HostTraffic {
    /// The shared cadence: one stats read per chart bar.
    static let interval: Duration = .seconds(15)
    /// The frugal cadence (`Frugal`): every other tick of the shared clock.
    static let frugalInterval: Duration = .seconds(30)

    /// A poll's cadence of `interval` now: under frugal mode at least `frugalInterval`, so it leaves with the stats'
    /// samples instead of waking the radio on the ticks between.
    @MainActor static func cadence(_ interval: Duration, frugal: Bool = Frugal.active) -> Duration {
        frugal ? max(interval, frugalInterval) : interval
    }

    /// The first tick of `grid` (its multiples on the wall clock) at least `minimum` after `date`.
    static func tick(after date: Date, minimum: Duration, grid: Duration = interval) -> Date {
        let span = grid.seconds
        guard span > 0 else { return date.addingTimeInterval(minimum.seconds) }
        let time = date.timeIntervalSinceReferenceDate + minimum.seconds
        return Date(timeIntervalSinceReferenceDate: (time / span).rounded(.up) * span)
    }

    /// A loop's wait until its next tick of `grid` at least half of one away (a read taken off the grid, a viewer that
    /// closed, a reconnect, moves onto it within one and a half), and that tick.
    static func wait(every grid: Duration = interval, from date: Date) -> (delay: Duration, tick: Date) {
        let tick = tick(after: date, minimum: grid / 2, grid: grid)
        return (.milliseconds(Int((tick.timeIntervalSince(date) * 1000).rounded(.up))), tick)
    }
}

extension Duration {
    /// In seconds, with the fraction.
    var seconds: Double { Double(components.seconds) + Double(components.attoseconds) / 1e18 }
}
