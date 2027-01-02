import Foundation

/// When a commit was made, in the reader's own time and in words, for what its age opens.
public enum GitWhen {
    public struct Event: Hashable, Sendable, Identifiable {
        public enum Kind: String, Sendable { case written, committed }
        public var kind: Kind
        public var date: Date
        /// The UTC offset git recorded, "+0200"; nil until the raw headers are read.
        public var zone: String?
        public var id: Kind { kind }
        public var title: String { kind == .written ? "Written" : "Committed" }

        public init(_ kind: Kind, _ date: Date, _ zone: String?) {
            self.kind = kind
            self.date = date
            self.zone = zone
        }
    }

    /// When the change was written, and when this version of it was committed (after a rebase or an amend) where that is
    /// another minute.
    public static func events(_ commit: GitCommit) -> [Event] {
        var events = [Event(.written, commit.date, commit.zone)]
        if let committer = commit.distinctCommitter, abs(committer.date.timeIntervalSince(commit.date)) >= 60 {
            events.append(Event(.committed, committer.date, committer.zone))
        }
        return events
    }

    /// "Today at 10:28", "Yesterday at 14:23", "12 Dec 2026 at 14:23".
    public static func words(_ date: Date, now: Date, calendar: Calendar = .current, locale: Locale = .current) -> String {
        day(date, now: now, calendar: calendar, locale: locale) + " at " + time(date, calendar: calendar, locale: locale)
    }

    /// The author's own clock, "8:23 GMT-5", with the day where theirs was another; nil where their clock read the same, and for an offset of
    /// zero, which says how a machine is set up more often than where its user is.
    public static func author(_ event: Event, calendar: Calendar = .current, locale: Locale = .current) -> String? {
        guard event.kind == .written, let zone = event.zone.flatMap(zone), zone.secondsFromGMT() != 0,
              zone.secondsFromGMT() != calendar.timeZone.secondsFromGMT(for: event.date) else { return nil }
        var theirs = calendar
        theirs.timeZone = zone
        let same = theirs.dateComponents([.year, .month, .day], from: event.date) == calendar.dateComponents([.year, .month, .day], from: event.date)
        let time = time(event.date, calendar: theirs, locale: locale)
        // Read beside the day in the reader's time, so never "today" or "yesterday".
        return (same ? time : day(event.date, now: nil, calendar: theirs, locale: locale) + " at " + time) + " " + name(zone)
    }

    /// "GMT-6", "GMT+5:30".
    private static func name(_ zone: TimeZone) -> String {
        let minutes = abs(zone.secondsFromGMT()) / 60, rest = minutes % 60
        return "GMT" + (zone.secondsFromGMT() < 0 ? "-" : "+") + "\(minutes / 60)" + (rest == 0 ? "" : rest < 10 ? ":0\(rest)" : ":\(rest)")
    }

    private static func day(_ date: Date, now: Date?, calendar: Calendar, locale: Locale) -> String {
        if let now {
            if calendar.isDate(date, inSameDayAs: now) { return "Today" }
            if let yesterday = calendar.date(byAdding: .day, value: -1, to: now), calendar.isDate(date, inSameDayAs: yesterday) { return "Yesterday" }
        }
        return date.formatted(Date.FormatStyle(date: .abbreviated, time: .omitted, locale: locale, calendar: calendar, timeZone: calendar.timeZone))
    }

    private static func time(_ date: Date, calendar: Calendar, locale: Locale) -> String {
        date.formatted(Date.FormatStyle(date: .omitted, time: .shortened, locale: locale, calendar: calendar, timeZone: calendar.timeZone))
    }

    /// "+0530" as a zone.
    private static func zone(_ text: String) -> TimeZone? {
        guard text.count == 5, let sign = text.first, sign == "+" || sign == "-",
              let hours = Int(text.dropFirst().prefix(2)), let minutes = Int(text.suffix(2)) else { return nil }
        return TimeZone(secondsFromGMT: (sign == "-" ? -1 : 1) * (hours * 3600 + minutes * 60))
    }
}
