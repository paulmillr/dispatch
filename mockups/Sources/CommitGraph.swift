import SwiftUI

/// The log as the app draws it (`Mobile/Commits/CommitsListView.swift`, `CommitRow.swift`): the history as one column, a
/// commit's size in its dot, main's commits under its name, the merged branch's lane in a colour of its own, and the
/// picked commit unfolded where it stands.
enum MockLog {
    enum Row: Identifiable {
        case uncommitted
        case commit(MockGit.Commit)
        /// Main's name; empty, the room over a release, whose own row is its tag's heading.
        case heading(String)
        var id: String {
            switch self {
            case .uncommitted: "uncommitted"
            case .commit(let commit): commit.hash
            case .heading(let name): "heading:" + name
            }
        }
    }

    static let rows: [Row] = [.uncommitted] + MockGit.commits.prefix(3).map(Row.commit) + [.heading("main")]
        + MockGit.commits[3..<6].map(Row.commit) + [.heading("")] + MockGit.commits[6...].map(Row.commit)
    /// Where the merged branch leaves main and joins it again.
    static let merge = "9b7ac11", base = "b0c7e26"
}

struct CommitGraphList: View {
    /// The picked commit's hash, or "uncommitted".
    var open: String? = nil
    /// The file whose code shows beside the list (iPad).
    var file: String? = nil
    /// The list's width: initials from 460 points, names and files in columns from 900.
    var width: CGFloat = 402

    static let line: CGFloat = 22, step: CGFloat = 13, text: CGFloat = 53, trailing: CGFloat = 16, height: CGFloat = 44

    private var wide: Bool { width >= 900 }

    var body: some View {
        VStack(spacing: 0) {
            ForEach(MockLog.rows) { row in
                switch row {
                case .heading(let name): heading(name)
                case .uncommitted: title(nil); unfolded(nil)
                case .commit(let commit): title(commit); unfolded(commit)
                }
            }
        }
        .frame(maxWidth: .infinity, alignment: .leading)
    }

    private func heading(_ name: String) -> some View {
        Text(name).font(.footnote).foregroundStyle(.secondary)
            .padding(.leading, Self.text).padding(.bottom, name.isEmpty ? 0 : 4)
            .frame(maxWidth: .infinity, minHeight: name.isEmpty ? 12 : 36, alignment: .bottomLeading)
            .background(alignment: .leading) { lines(main: name.isEmpty, side: name.isEmpty) }
    }

    /// The straight lines through a row: the branch's (green, main's slate) and the merged branch's.
    private func lines(main: Bool, side: Bool) -> some View {
        ZStack(alignment: .topLeading) {
            bar(main ? .graphMerged : .graphCurrent).offset(x: Self.line - 1)
            if side { bar(.graphSide).offset(x: Self.line + Self.step - 1) }
        }
    }

    private func bar(_ color: Color) -> some View { Rectangle().fill(color.opacity(0.7)).frame(width: 2) }

    @ViewBuilder private func title(_ commit: MockGit.Commit?) -> some View {
        let id = commit?.hash ?? "uncommitted", picked = open == id, release = commit?.refs.contains { $0.1 == .tag } == true
        let main = commit.map { c in MockGit.commits.firstIndex { $0.hash == c.hash }! >= 3 } ?? false
        HStack(alignment: .firstTextBaseline, spacing: 9) {
            (release ? Text("\(Image(systemName: "tag")) \(commit?.subject ?? "")") : Text(commit?.subject ?? "Not committed"))
                .font(.body.weight(picked || release ? .semibold : .regular)).foregroundStyle(.primary).lineLimit(picked ? 5 : 1)
            Spacer(minLength: 6)
            if wide, picked, let commit { glass { Text(commit.hash) }.padding(.trailing, 20) }
            if let commit, width >= 460 {
                let name = wide ? commit.author : commit.author.split(separator: " ").compactMap(\.first).map(String.init).joined()
                Group { if picked { glass { Text(name) } } else { Text(name) } }
                    .frame(width: wide ? 100 : 26, alignment: .leading).padding(.trailing, wide ? 0 : 17)
                if wide {
                    Group { if picked, commit.signed { glass { seal } } else { seal.hidden() } }.frame(width: 16).padding(.leading, 17)
                }
            }
            Group {
                if picked, let commit { glass { Text(commit.age) } } else { Text(commit?.age ?? "now") }
            }
            .frame(minWidth: 32, alignment: .trailing)
        }
        .font(.subheadline).monospacedDigit().foregroundStyle(.secondary)
        .padding(.leading, Self.text).padding(.trailing, Self.trailing)
        // The first line stands at the dot however many follow.
        .padding(.vertical, picked ? 11 : 0)
        .frame(maxWidth: .infinity, minHeight: Self.height, alignment: .leading)
        .background(alignment: .topLeading) { rail(commit, main: main) }
    }

    private var seal: some View { Image(systemName: "checkmark.seal.fill").font(.footnote.weight(.semibold)).foregroundStyle(Color.added) }

    /// The lines that reach and leave the row's dot, and the dot: a pie of what was added and removed as wide as the
    /// commit is large, a ring for what is not committed, a plain one on another branch's lane.
    private func rail(_ commit: MockGit.Commit?, main: Bool) -> some View {
        let side = commit?.lane == 1, size = Self.side(commit)
        let merge = commit?.hash == MockLog.merge, base = commit?.hash == MockLog.base
        let passes = commit?.hash == "41f0d9a"
        return ZStack(alignment: .topLeading) {
            Canvas { context, area in
                let y = Self.height / 2, x = Self.line, other = x + Self.step, gap = size / 2 + 2.5
                let color: Color = main ? .graphMerged : .graphCurrent
                func draw(_ color: Color, _ path: (inout Path) -> Void) { context.stroke(Path(path), with: .color(color.opacity(0.7)), lineWidth: 2) }
                func straight(_ color: Color, _ x: CGFloat, _ top: CGFloat, _ bottom: CGFloat) {
                    draw(color) { $0.move(to: CGPoint(x: x, y: top)); $0.addLine(to: CGPoint(x: x, y: bottom)) }
                }
                if side {
                    straight(color, x, 0, area.height)
                    straight(.graphSide, other, 0, y - gap); straight(.graphSide, other, y + gap, area.height)
                } else {
                    if commit != nil { straight(color, x, 0, y - gap) }
                    straight(color, x, y + gap, area.height)
                }
                if passes { straight(.graphSide, other, 0, area.height) }
                if merge || base {
                    let end: CGFloat = merge ? area.height : 0, turn: CGFloat = merge ? 8 : -8
                    draw(.graphSide) {
                        $0.move(to: CGPoint(x: other, y: end)); $0.addLine(to: CGPoint(x: other, y: y + turn))
                        $0.addQuadCurve(to: CGPoint(x: x + gap, y: y), control: CGPoint(x: other, y: y))
                    }
                }
            }
            .frame(width: Self.text)
            dot(commit, side: side).frame(width: size, height: size)
                .offset(x: Self.line + (side ? Self.step : 0) - size / 2, y: Self.height / 2 - size / 2)
        }
    }

    static func side(_ commit: MockGit.Commit?) -> CGFloat {
        if commit?.lane == 1 { return 9 }
        let lines = commit.map { $0.add + $0.del } ?? MockGit.additions + MockGit.deletions
        return min(13, 7 + 6 * (CGFloat(lines) / 10_000).squareRoot() + (commit == nil ? 3 : 0))
    }

    @ViewBuilder private func dot(_ commit: MockGit.Commit?, side: Bool) -> some View {
        let add = commit?.add ?? MockGit.additions, del = commit?.del ?? MockGit.deletions, share = Double(del) / Double(add + del)
        let pie = ZStack {
            Circle().fill(Color.added)
            if share >= 0.02 {
                GeometryReader { place in
                    Path { p in
                        let c = CGPoint(x: place.size.width / 2, y: place.size.height / 2)
                        p.move(to: c)
                        p.addArc(center: c, radius: c.x, startAngle: .degrees(-90), endAngle: .degrees(-90 + 360 * share), clockwise: false)
                    }.fill(Color.destructive)
                }
            }
        }
        if side { Circle().fill(Color.graphSide) } else if commit == nil { pie.mask { Circle().strokeBorder(lineWidth: 2.5) } } else { pie }
    }

    private func glass(@ViewBuilder _ label: () -> some View) -> some View {
        label().fixedSize().foregroundStyle(Color(uiColor: .label).opacity(0.72)).padding(.horizontal, 10).padding(.vertical, 5)
            .glassEffect(.regular.interactive(), in: Capsule()).padding(.horizontal, -10).padding(.vertical, -5)
    }

    // MARK: Unfolded

    @ViewBuilder private func unfolded(_ commit: MockGit.Commit?) -> some View {
        if open == (commit?.hash ?? "uncommitted") {
            VStack(alignment: .leading, spacing: 0) {
                if let commit {
                    HStack(spacing: 8) {
                        if !wide { glass { Text(commit.hash).monospacedDigit() }.padding(.horizontal, 10) }
                        if width < 460 { glass { HStack(spacing: 5) { Text(commit.author); seal } }.padding(.horizontal, 10) }
                        else if !wide { glass { seal }.padding(.horizontal, 10) }
                        HStack(spacing: 4) { Image(systemName: "arrow.triangle.branch").font(.caption2); Text(commit.refs.map(\.0).joined(separator: ", ")) }
                            .foregroundStyle(.secondary)
                    }
                    .font(.subheadline).lineLimit(1).padding(.vertical, 5)
                    Text(commit.body).font(.subheadline).lineSpacing(3).foregroundStyle(.secondary)
                        .frame(maxWidth: 720, alignment: .leading).padding(.top, 7).padding(.bottom, 10)
                }
                let files = commit == nil ? MockGit.changes : MockGit.commitFiles
                CommitFiles(files: files, selected: file, columns: wide ? 2 : 1, uncommitted: commit == nil)
                    .frame(width: wide ? 2 * 340 + 28 : nil)
            }
            .padding(.leading, Self.text).padding(.trailing, Self.trailing).padding(.bottom, 14)
            .frame(maxWidth: .infinity, alignment: .leading)
            .background { lines(main: false, side: false).frame(maxWidth: .infinity, maxHeight: .infinity, alignment: .topLeading) }
        }
    }
}

/// A commit's files under their folders: the total over them, then each with its letter unless it is only modified and a
/// bar for how much it changed.
struct CommitFiles: View {
    let files: [MockChange]
    var selected: String? = nil
    var columns = 1
    var uncommitted = false

    private struct Folder: Identifiable {
        let path: String
        var files: [MockChange]
        var id: String { path }
    }

    private var folders: [Folder] {
        var folders: [Folder] = []
        for file in files {
            if let at = folders.firstIndex(where: { $0.path == file.folder }) { folders[at].files.append(file) }
            else { folders.append(Folder(path: file.folder, files: [file])) }
        }
        return folders
    }

    var body: some View {
        let folders = folders
        VStack(spacing: 0) {
            HStack(spacing: 6) {
                // A commit of more than 8 files shows its largest here, and "Show all" (`GitFilePreview`).
                Text("\(files.count) files").foregroundStyle(.secondary)
                Spacer()
                Counts(add: files.reduce(0) { $0 + $1.add }, del: files.reduce(0) { $0 + $1.del }, font: .subheadline.monospacedDigit())
            }
            .font(.subheadline).frame(height: 38)
            .overlay(alignment: .bottom) { Rectangle().fill(Color(uiColor: .separator)).frame(height: 0.5) }
            .padding(.bottom, 6)
            if columns > 1 {
                HStack(alignment: .top, spacing: 28) {
                    VStack(spacing: 0) { rows([folders[0]], named: true) }.frame(maxWidth: .infinity, alignment: .top)
                    VStack(spacing: 0) { rows(Array(folders.dropFirst()), named: true) }.frame(maxWidth: .infinity, alignment: .top)
                }
            } else {
                rows(folders, named: false)
            }
        }
    }

    private func rows(_ folders: [Folder], named: Bool) -> some View {
        ForEach(folders) { folder in
            let lone = !named && folder.files.count == 1
            if !lone {
                HStack(spacing: 8) {
                    Image(systemName: "folder").font(.footnote).frame(width: 18)
                    Text(folder.path.dropLast()).font(.subheadline)
                    Spacer(minLength: 0)
                }
                .foregroundStyle(.secondary).frame(height: 32)
            }
            ForEach(folder.files) { file in
                HStack(spacing: 8) {
                    Color.clear.frame(width: 18, height: 1)
                    HStack(spacing: 0) {
                        if lone { Text(file.folder).foregroundStyle(.secondary).truncationMode(.head) }
                        Text(file.name).layoutPriority(1)
                    }
                    .lineLimit(1)
                    if file.status != "M" { Text(file.status).font(.caption.monospaced().weight(.bold)).foregroundStyle(Color.added) }
                    if uncommitted, file.area == .staged { Text("staged").font(.caption).foregroundStyle(.secondary) }
                    Spacer(minLength: 4)
                    bar(file)
                }
                .font(.subheadline).frame(height: 38)
                .background { if selected == file.path { RoundedRectangle(cornerRadius: 8).fill(Color.lens).padding(.horizontal, -8) } }
            }
        }
    }

    private func bar(_ file: MockChange) -> some View {
        let lines = file.add + file.del, length = max(3, 36 * min(1, (CGFloat(lines) / 200).squareRoot()))
        return HStack(spacing: 0) {
            Rectangle().fill(Color.added).frame(width: length * CGFloat(file.add) / CGFloat(lines))
            Rectangle().fill(Color.destructive).frame(width: length * CGFloat(file.del) / CGFloat(lines))
        }
        .frame(height: 6).clipShape(RoundedRectangle(cornerRadius: 1.5)).frame(width: 36, alignment: .trailing)
    }
}

extension Color {
    /// The graph's lanes as the app draws them: the current branch a vivid green, main's slate.
    static let graphCurrent = dynamic(light: 0x12804A, dark: 0x3FD98A)
    static let graphMerged = dynamic(light: 0x56698A, dark: 0x8FA6C7)
    /// Another branch's lane (`GitRail.lane`).
    static let graphSide = dynamic(light: 0x0072B2, dark: 0x0072B2)
    /// An sRGB colour per appearance, written as 0xRRGGBB.
    static func dynamic(light: UInt32, dark: UInt32) -> Color {
        func ui(_ v: UInt32) -> UIColor {
            UIColor(red: CGFloat(v >> 16 & 0xFF) / 255, green: CGFloat(v >> 8 & 0xFF) / 255, blue: CGFloat(v & 0xFF) / 255, alpha: 1)
        }
        return Color(UIColor { $0.userInterfaceStyle == .dark ? ui(dark) : ui(light) })
    }
}
