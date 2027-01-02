import DispatchCore
import SwiftUI

/// A commit's size as a circle cut like a pie into what it added and, from the top clockwise, what it removed.
struct GitSizePie: View {
    let size: GitCommitSize
    let added: Color
    let removed: Color

    var body: some View {
        let share = size.removedShare
        Canvas { context, area in
            context.fill(Path(ellipseIn: CGRect(origin: .zero, size: area)), with: .color(share < 1 ? added : removed))
            guard share > 0, share < 1 else { return }
            let middle = CGPoint(x: area.width / 2, y: area.height / 2)
            var slice = Path()
            slice.move(to: middle)
            slice.addArc(center: middle, radius: area.width / 2, startAngle: .degrees(-90), endAngle: .degrees(-90 + 360 * share),
                         clockwise: false)
            slice.closeSubpath()
            context.fill(slice, with: .color(removed))
        }
    }
}

/// The graph beside one row of Commits' history (`GitCommitsView`, the phone's `CommitsListView`): the lanes of `GitGraph` that cross it, a colour each,
/// bending into and out of the commit's dot. A history that never branches is one straight line.
struct GitRail: View {
    enum Part: Equatable {
        /// A commit's own row: how far down its dot's middle is, and the dot's side.
        case commit(y: CGFloat, side: CGFloat)
        /// What stands over the row: the lines that reach it from there run through.
        case above
        /// What the row unfolds to: the lines that leave it run on.
        case below
    }

    let row: GitGraph.Row
    /// The lanes drawn; a commit in a deeper one has its dot in the last.
    var lanes = 1
    /// The first lane's middle, and the step to the next.
    let x: CGFloat
    let step: CGFloat
    /// Main's part of the history, where the branch shown runs on in slate; its own commits are green.
    var trunk = false
    var part = Part.below

    /// A commit in a history that has no lanes.
    static let straight = GitGraph.Row(lane: 0, current: true, lines: [.init(kind: .into, from: 0, to: 0, current: true),
                                                                       .init(kind: .out, from: 0, to: 0, current: true)], hidden: 0)

    /// A commit of another branch than the one shown: its dot is a plain one, as large as every other branch's.
    var other: Bool { !row.current }
    /// The dot's middle.
    var dot: CGFloat { place(min(row.lane, lanes - 1)) }
    var color: Color { color(row.lane, current: row.current) }

    func part(_ part: Part) -> GitRail {
        var rail = self
        rail.part = part
        return rail
    }

    private func place(_ lane: Int) -> CGFloat { x + step * CGFloat(lane) }

    private func color(_ lane: Int, current: Bool) -> Color {
        #if canImport(AppKit)
        let green = Chrome.content.graphCurrent, slate = Chrome.content.graphMerged
        #else
        let green = Color.graphCurrent, slate = Color.graphMerged
        #endif
        if current { return trunk ? slate : green }
        return lane > 0 ? Self.lane(lane) : slate
    }

    /// The lanes other than the first cycle through colours told apart with any colour vision (Okabe and Ito's: blue,
    /// orange, sky blue, vermilion, reddish purple), so crossing branches can be followed.
    static func lane(_ lane: Int) -> Color {
        let colors: [Color] = [Color(red: 0 / 255, green: 114 / 255, blue: 178 / 255),
                               Color(red: 230 / 255, green: 159 / 255, blue: 0 / 255),
                               Color(red: 86 / 255, green: 180 / 255, blue: 233 / 255),
                               Color(red: 213 / 255, green: 94 / 255, blue: 0 / 255),
                               Color(red: 204 / 255, green: 121 / 255, blue: 167 / 255)]
        return colors[(max(1, lane) - 1) % colors.count]
    }

    var body: some View {
        Canvas { context, size in
            for line in row.lines {
                guard let path = path(line, height: size.height) else { continue }
                // One between two lanes is the outer one's, a branch's from where it left to where it came back.
                context.stroke(path, with: .color(color(max(line.from, line.to), current: line.current).opacity(0.7)), lineWidth: 2)
            }
        }
        .allowsHitTesting(false)
        .accessibilityHidden(true)
    }

    private func path(_ line: GitGraph.Line, height: CGFloat) -> Path? {
        let from = place(line.from), to = place(line.to)
        func straight(_ x: CGFloat, _ top: CGFloat, _ bottom: CGFloat) -> Path {
            Path { $0.move(to: CGPoint(x: x, y: top)); $0.addLine(to: CGPoint(x: x, y: max(top, bottom))) }
        }
        switch part {
        case .above: return line.kind == .out ? nil : straight(from, 0, height)
        case .below: return line.kind == .into ? nil : straight(to, 0, height)
        case .commit(let y, let side):
            // The dot stands free of its lines.
            let gap = side / 2 + 2.5
            switch line.kind {
            case .pass: return straight(from, 0, height)
            case .into where from == to: return straight(from, 0, y - gap)
            case .out where from == to: return straight(from, y + gap, height)
            case .into, .out:
                // Along the other lane, then around a corner into the dot's side.
                let other = line.kind == .into ? from : to, dot = line.kind == .into ? to : from
                let toward: CGFloat = other > dot ? -1 : 1, edge = dot - toward * gap
                let corner = min(8, max(1, abs(edge - other))), up: CGFloat = line.kind == .into ? -1 : 1
                // One that joins a lane already running ends in it.
                let joins = row.lines.contains { $0.kind == .pass && $0.from == (line.kind == .into ? line.from : line.to) }
                return Path {
                    $0.move(to: CGPoint(x: other, y: joins ? y + up * corner : line.kind == .into ? 0 : height))
                    $0.addLine(to: CGPoint(x: other, y: y + up * corner))
                    $0.addQuadCurve(to: CGPoint(x: other + toward * corner, y: y), control: CGPoint(x: other, y: y))
                    $0.addLine(to: CGPoint(x: edge, y: y))
                }
            }
        }
    }
}
