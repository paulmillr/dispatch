import Foundation

/// The first look at a large commit's files: those it changed most, which say what it is about. All of them, by folder, are a
/// click away.
public enum GitFilePreview {
    /// A commit of no more files than this lists them all, by folder.
    public static let most = 8
    /// The files shown of a larger one: where they fill two columns, and in one.
    public static let wide = 8, narrow = 5

    public static func applies(_ files: Int) -> Bool { files > most }

    /// The largest change first and equal ones as git has them. What tools write comes after everything people did, however
    /// large it is.
    public static func order(_ files: [GitChange]) -> [GitChange] {
        let ranked = files.enumerated().map { (place: $0.offset, file: $0.element, generated: generated($0.element.path), lines: ($0.element.additions ?? 0) + ($0.element.deletions ?? 0)) }
        return ranked.sorted { a, b in
            if a.generated != b.generated { return b.generated }
            return a.lines == b.lines ? a.place < b.place : a.lines > b.lines
        }.map(\.file)
    }

    /// The files as their list has them, for stepping through: by size in the preview, else by folder.
    public static func listed(_ files: [GitChange], all: Bool) -> [GitChange] {
        applies(files.count) && !all ? order(files) : GitFolder.folders(files).flatMap(\.files)
    }

    /// How many of `order` show: `count`, and as many more as it takes to reach the file at `index`, which is open.
    public static func shown(_ count: Int, reaching index: Int?) -> Int { max(count, (index ?? -1) + 1) }

    /// Lock files, Xcode projects and built or minified code.
    public static func generated(_ path: String) -> Bool {
        let name = (path as NSString).lastPathComponent.lowercased()
        return names.contains(name) || endings.contains(where: name.hasSuffix)
    }

    private static let names: Set<String> = ["project.pbxproj", "package.resolved", "package-lock.json", "npm-shrinkwrap.json", "pnpm-lock.yaml",
                                             "bun.lock", "bun.lockb", "go.sum", "gradle.lockfile"]
    private static let endings = [".lock", ".lock.json", ".min.js", ".min.css", ".js.map", ".css.map", ".pb.go", ".g.dart"]
}
