import Foundation

// The Commits tab's log, shared with the iPhone app (docs/ios.md, Shared sources): the exact `files.git` argument lists
// of the log and the refs, and the pages a filter's queries load. Each app runs them through its own helper source
// (the Mac's `GitQueries`, the phone's `CommitsQueries`).

/// Which commits a log page holds. A filter runs twice, once against messages and once against authors, and the
/// two are merged by hash (`GitLogPages`).
enum GitLogMatch: Hashable, Sendable {
    case everything
    case message(String)
    case author(String)
}

/// One page of the log and whether git had more to give.
struct GitLogPage: Hashable, Sendable {
    var commits: [GitCommit]
    /// The page came back shorter than asked (not because the bound cut it): nothing follows.
    var exhausted: Bool
}

/// The log as the Commits tab loads it, page by page: one query, or a filter's two (message and author) merged by
/// hash, newest first.
struct GitLogPages: Hashable, Sendable {
    struct Query: Hashable, Sendable {
        var match: GitLogMatch
        /// Each commit once.
        var commits: [GitCommit] = []
        var exhausted = false
        /// What git has printed so far, repeats included: where the next page starts.
        var fetched = 0
    }

    var scope: GitLogScope
    var filter: String
    /// The commit the branch scope pages from (HEAD, or the branch shown instead, when the first page was read), so a
    /// commit or checkout between two pages cannot shift the second; nil follows HEAD (nothing committed yet). The
    /// refs check notices the move and starts the pages over.
    var tip: String?
    /// Only the commits a tag names: a page keeps those its tags decorate.
    var tagged: Bool
    var queries: [Query]

    init(scope: GitLogScope, filter: String, tip: String? = nil, tagged: Bool = false) {
        self.scope = scope
        self.filter = filter
        self.tip = tip
        self.tagged = tagged
        let text = filter.trimmingCharacters(in: .whitespacesAndNewlines)
        queries = text.isEmpty ? [Query(match: .everything)] : [Query(match: .message(text)), Query(match: .author(text))]
    }

    var exhausted: Bool { queries.allSatisfy(\.exhausted) }

    /// The merged commits whose order is certain: those no later page of an unfinished query could precede.
    var commits: [GitCommit] {
        if queries.count == 1 { return queries[0].commits }
        var seen = Set<String>(), merged: [GitCommit] = []
        var cursors = queries.map { $0.commits[...] }
        while true {
            var best: Int?
            for index in cursors.indices {
                guard let head = cursors[index].first else { continue }
                if let current = best, let other = cursors[current].first, other.date >= head.date { continue }
                best = index
            }
            guard let index = best, let next = cursors[index].popFirst() else { break }
            if seen.insert(next.hash).inserted { merged.append(next) }
        }
        let cutoff = queries.filter { !$0.exhausted }.compactMap { $0.commits.last?.date }.max()
        guard let cutoff else { return merged }
        return merged.filter { $0.date >= cutoff }
    }

    /// Loads each unfinished query up to `wanted` commits, `page` at a time through `read` (its match, skip, count and
    /// the tip): the helper refuses more than 1,000 a call, and starting over after the refs moved may want several
    /// thousand. A page that repeats commits (`--all` while a ref moved) adds only the new ones.
    mutating func fill<Failure: Error>(_ wanted: Int, page: Int,
                                       read: (GitLogMatch, Int, Int, String?) async throws(Failure) -> GitLogPage)
        async throws(Failure) {
        for index in queries.indices {
            while !queries[index].exhausted, queries[index].commits.count < wanted {
                let query = queries[index]
                let loaded = try await read(query.match, query.fetched, min(wanted - query.commits.count, page), tip)
                var seen = Set(query.commits.map(\.hash))
                let kept = tagged ? loaded.commits.filter { $0.refs.contains { $0.kind == .tag } } : loaded.commits
                queries[index].commits += kept.filter { seen.insert($0.hash).inserted }
                queries[index].fetched += loaded.commits.count
                queries[index].exhausted = loaded.exhausted
                if loaded.commits.isEmpty { break }
            }
        }
    }
}
