import Foundation

/// Finger scrolling for a helper-owned terminal: converts pixel travel into whole lines (carrying the remainder across
/// gesture updates) and tracks the helper's reported history position.
struct TerminalScrollModel: Equatable, Sendable {
    /// The server's position (lines back from its live screen) as last reported.
    private(set) var serverOffset: UInt64 = 0
    private(set) var serverMaximum: UInt64?
    /// Finger travel in points not yet a whole line.
    private(set) var pending = 0.0

    /// Finger travel (points, positive: the finger moves down, toward older output) as whole lines; the remainder
    /// carries over to the next movement.
    mutating func lines(points: Double, lineHeight: Double) -> Int {
        guard lineHeight > 0, points.isFinite else { return 0 }
        let total = pending + points
        let lines = (total / lineHeight).rounded(.towardZero)
        pending = total - lines * lineHeight
        return Int(lines)
    }

    /// A gesture ended or changed direction: the partial line is dropped.
    mutating func endGesture() { pending = 0 }

    /// The server reported its position.
    mutating func history(_ position: TerminalHistoryPosition) {
        serverOffset = min(position.offset, position.maximum)
        serverMaximum = position.maximum
    }

    /// A new attachment of the same terminal: the server's position is reported again.
    mutating func reattached() {
        serverOffset = 0
        serverMaximum = nil
        pending = 0
    }
}
