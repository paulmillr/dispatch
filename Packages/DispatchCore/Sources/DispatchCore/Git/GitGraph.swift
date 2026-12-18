import Foundation

/// The Commits tab's graph (F4a), drawn by the app from the log's parents rather than `git log --graph`: lanes are
/// assigned top-down, each row says where its commit's dot sits and which lines cross it. Pure, so the view only
/// draws and the tests read the lanes.
///
/// A lane holds the hash it waits for. A commit takes the leftmost lane waiting for it (a tip takes the first free
/// lane); every other lane waiting for it ends in its dot. Its first parent continues in its lane, unless another
/// lane already waits for that parent, in which case the line joins that lane and the commit's lane frees; later
/// parents (a merge's) join a lane waiting for them or open the first free one. Freed lanes are reused, so a
/// finished branch gives its column back.
public struct GitGraph: Hashable, Sendable {
    /// How many lanes are drawn; deeper ones collapse into a count at the row's left edge.
    public static let maxLanes = 8
    /// The most lanes a layout keeps (a host's log may name any number of parents); past them a line goes to `laneLimit`, never drawn, only counted.
    public static let laneLimit = 1024

    public struct Line: Hashable, Sendable {
        public enum Kind: Hashable, Sendable {
            /// The top edge to the bottom edge in one lane: a branch passing the row.
            case pass
            /// The top edge at `from` into the dot at `to`: the commit's child line, or a branch that forked here.
            case into
            /// The dot at `from` to the bottom edge at `to`: a parent line, curving when it changes lane.
            case out
        }

        public var kind: Kind
        public var from: Int
        public var to: Int
        /// On the current branch's first-parent chain: drawn green, the rest slate.
        public var current: Bool

        public init(kind: Kind, from: Int, to: Int, current: Bool) {
            self.kind = kind
            self.from = from
            self.to = to
            self.current = current
        }
    }

    public struct Row: Hashable, Sendable {
        /// The dot's lane; at or beyond `maxLanes` the dot is not drawn and `hidden` counts it.
        public var lane: Int
        public var current: Bool
        /// Only lines within the drawn lanes.
        public var lines: [Line]
        /// Lanes beyond `maxLanes` with something in this row, shown as a count at the left edge.
        public var hidden: Int

        public init(lane: Int, current: Bool, lines: [Line], hidden: Int) {
            self.lane = lane
            self.current = current
            self.lines = lines
            self.hidden = hidden
        }
    }

    public var rows: [Row]
    /// The uncommitted changes' hollow dot over the log: its lane (HEAD's) and whether a line runs down to HEAD. Nil
    /// when asked for none.
    public var top: Row?
    /// The widest row's drawn lanes: the graph column's width.
    public var lanes: Int

    public init(rows: [Row], top: Row? = nil, lanes: Int) {
        self.rows = rows
        self.top = top
        self.lanes = lanes
    }

    public static let empty = GitGraph(rows: [], top: nil, lanes: 0)

    /// The graph of `commits` in log order. `head` (a full or abbreviated hash) marks the current branch: its
    /// first-parent chain is green. `uncommitted` adds the hollow dot above, joined to HEAD. `linked` false draws
    /// each commit alone in the first lane: a filtered log's parents are mostly not in it, and lines to them would
    /// run to the bottom.
    public static func layout(_ commits: [GitCommit], head: String?, uncommitted: Bool = false, linked: Bool = true,
                              maxLanes: Int = maxLanes) -> GitGraph {
        let headHash = head.flatMap { head in commits.first { !head.isEmpty && $0.hash.hasPrefix(head) }?.hash }
        let current = mainline(commits, from: headHash)
        guard linked else {
            let rows = commits.map { Row(lane: 0, current: current.contains($0.hash), lines: [], hidden: 0) }
            let top = uncommitted ? Row(lane: 0, current: true, lines: [], hidden: 0) : nil
            return GitGraph(rows: rows, top: top, lanes: commits.isEmpty && top == nil ? 0 : 1)
        }

        // Each lane: the hash it waits for and whether the line into it is the current branch's. Indexed both ways
        // (a host's log names as many parents as it likes): the lanes waiting for each hash, ascending, and the
        // free lanes, ascending, so finding them is no scan; at most `laneLimit` lanes are kept, and a line past them
        // goes to a lane that is never drawn (only counted).
        var lanes: [(hash: String, current: Bool)?] = []
        var waiters: [String: [Int]] = [:]
        var free: [Int] = []
        func insert(_ index: Int, into list: inout [Int]) {
            var low = 0, high = list.count
            while low < high { let mid = (low + high) / 2; if list[mid] < index { low = mid + 1 } else { high = mid } }
            if low == list.count || list[low] != index { list.insert(index, at: low) }
        }
        func remove(_ index: Int, from list: inout [Int]) {
            if let at = list.firstIndex(of: index) { list.remove(at: at) }
        }
        func set(_ index: Int, _ value: (hash: String, current: Bool)?) {
            guard index < lanes.count else { return }
            if let old = lanes[index] {
                remove(index, from: &waiters[old.hash, default: []])
                if waiters[old.hash]?.isEmpty == true { waiters[old.hash] = nil }
            }
            lanes[index] = value
            if let value { insert(index, into: &waiters[value.hash, default: []]); remove(index, from: &free) }
            else { insert(index, into: &free) }
        }
        var top: Row?
        if uncommitted {
            if let headHash {
                lanes = [nil]
                set(0, (headHash, true))
                top = Row(lane: 0, current: true, lines: [Line(kind: .out, from: 0, to: 0, current: true)], hidden: 0)
            } else {
                // HEAD is not loaded (another scope, or an unborn branch): the dot stands alone.
                top = Row(lane: 0, current: true, lines: [], hidden: 0)
            }
        }

        func freeLane() -> Int {
            if let index = free.first { return index }
            guard lanes.count < laneLimit else { return laneLimit }
            lanes.append(nil)
            free.append(lanes.count - 1)
            return lanes.count - 1
        }

        var rows: [Row] = []
        rows.reserveCapacity(commits.count)
        for commit in commits {
            let onCurrent = current.contains(commit.hash)
            let waiting = waiters[commit.hash] ?? []
            // The current branch keeps its own lane when two lines meet at its commit.
            let lane = waiting.first { lanes[$0]?.current == true } ?? waiting.first ?? freeLane()
            var lines: [Line] = []
            for index in lanes.indices {
                guard let waiter = lanes[index] else { continue }
                if waiter.hash == commit.hash {
                    lines.append(Line(kind: .into, from: index, to: lane, current: waiter.current))
                } else {
                    lines.append(Line(kind: .pass, from: index, to: index, current: waiter.current))
                }
            }
            for index in waiting { set(index, nil) }

            for (position, parent) in commit.parents.enumerated() {
                let edgeCurrent = onCurrent && position == 0
                let existing = waiters[parent]?.first
                if position == 0 {
                    // The first parent stays in this lane unless a lane already waits for it; the current branch's
                    // line keeps its lane even then (the two meet at the parent), so it does not wander right.
                    if let existing, !(edgeCurrent && lanes[existing]?.current == false) {
                        lines.append(Line(kind: .out, from: lane, to: existing, current: edgeCurrent))
                    } else {
                        set(lane, (parent, edgeCurrent))
                        lines.append(Line(kind: .out, from: lane, to: lane, current: edgeCurrent))
                    }
                } else if let existing {
                    lines.append(Line(kind: .out, from: lane, to: existing, current: false))
                } else {
                    let slot = freeLane()
                    set(slot, (parent, false))
                    lines.append(Line(kind: .out, from: lane, to: slot, current: false))
                }
            }
            while let last = lanes.last, last == nil { lanes.removeLast(); free.removeLast() }

            var deep: Set<Int> = lane >= maxLanes ? [lane] : []
            for line in lines {
                if line.from >= maxLanes { deep.insert(line.from) }
                if line.to >= maxLanes { deep.insert(line.to) }
            }
            rows.append(Row(lane: lane, current: onCurrent,
                            lines: lines.filter { $0.from < maxLanes && $0.to < maxLanes }, hidden: deep.count))
        }

        var widest = top == nil ? 0 : 1
        for row in rows {
            widest = max(widest, row.lane + 1)
            for line in row.lines { widest = max(widest, line.from + 1, line.to + 1) }
        }
        return GitGraph(rows: rows, top: top, lanes: min(widest, maxLanes))
    }

    /// HEAD and its first parents, as far as the log reaches.
    public static func mainline(_ commits: [GitCommit], from head: String?) -> Set<String> {
        guard let head else { return [] }
        let parents = Dictionary(commits.map { ($0.hash, $0.parents.first) }, uniquingKeysWith: { first, _ in first })
        var chain: Set<String> = []
        var next: String? = head
        while let hash = next, parents[hash] != nil, chain.insert(hash).inserted {
            next = parents[hash] ?? nil
        }
        return chain
    }

    /// The checked-out commit: the one carrying the current branch's or HEAD's ref, else the status's HEAD, else the
    /// first commit of a log of this branch (which starts at HEAD).
    public static func head(in commits: [GitCommit], status: GitStatus?, scope: GitLogScope) -> String? {
        if let marked = commits.first(where: { $0.refs.contains { $0.current || $0.kind == .head } }) {
            return marked.hash
        }
        if let short = status?.head, !short.isEmpty { return short }
        return scope == .branch ? commits.first?.hash : nil
    }
}
