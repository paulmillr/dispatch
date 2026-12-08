import DispatchLink
import DispatchWire
import Foundation

/// The phone's operations on a host's route that are not one call.
enum MobileParts {
    /// The host's chat list once (chat.open of the list, closed after its first state).
    static func chats(_ route: UInt64) async throws -> [Api.ChatRow] {
        #if DEBUG
        if let rows = DemoHelper.rows(route: route) { return rows }
        #endif
        let admitted = try AppReplay.request()
        defer { AppReplay.complete(admitted) }
        // A list the helper could not send (larger than its link carries) arrives absent: HelperFailure.tooLarge.
        let (values, more) = AsyncStream<Result<Api.ChatList, any Error>>.makeStream()
        let object = AppHelper.objects.open(route: route) { _, notify in
            guard let notify else { return more.finish() }
            do { if let list = try ChatLink.list(notify) { more.yield(.success(list)) } } catch { more.yield(.failure(error)) }
        }
        defer { AppHelper.release(object, Api.Commands.ChatClose.self, .init(object: object.id), route: route) }
        // The host did not open it: it leaves the table here, so the release sends no close (as Mux's open).
        do { try await AppHelper.call(Api.Commands.ChatOpen.self, .init(object: object.id, key: .list), route: route) }
        catch { AppHelper.objects.close(object); throw error }
        for await value in values { return try value.get().chats }
        throw LinkError.lost
    }

    /// Each change of the host's chat list the helper pushes, while the caller runs (019 `agents.activity`: the helper
    /// says an agent changed, so the Agents rows are read again instead of waiting for the next poll). The first value is
    /// the list as it is, not a change.
    static func listChanges(_ route: UInt64, _ changed: @escaping @Sendable () -> Void) async {
        let (values, more) = AsyncStream<Void>.makeStream()
        let object = AppHelper.objects.open(route: route) { _, notify in
            if case .chat(.list)? = notify { more.yield(()) }
            if notify == nil { more.finish() }
        }
        defer { AppHelper.release(object, Api.Commands.ChatClose.self, .init(object: object.id), route: route) }
        do { try await AppHelper.call(Api.Commands.ChatOpen.self, .init(object: object.id, key: .list), route: route) }
        catch { AppHelper.objects.close(object); return }
        var first = true
        for await _ in values {
            if Task.isCancelled { return }
            if first { first = false } else { changed() }
        }
    }

    /// A new pane in `parent` running the launch's program (the helper supplies it; the phone never builds a harness
    /// wrapper).
    static func create(_ route: UInt64, parent: UInt64, launch: Api.ChatLaunch) async throws -> UInt64 {
        guard let program = launch.program else { throw Mux.unsupported("Starting this launch") }
        return UInt64(try await Mux.send(Api.Commands.MuxCreate.self, .init(parent: try Mux.node(parent), command: program), route: route).pane)
    }

    /// A whole UTF-8 text file up to 2 MB on the host's route (the files part's read of the limit and one byte more);
    /// anything else is unsupported.
    static func text(_ path: String, route: UInt64) async throws -> String {
        let limit: UInt64 = 2 << 20
        let read = try await FilesLink.read(route, path: path, offset: 0, length: limit + 1)
        guard UInt64(read.data.count) <= limit, let text = String(data: read.data, encoding: .utf8) else {
            throw HelperFailure(code: "unsupported", message: "Only UTF-8 text files up to 2 MB can be shown.")
        }
        return text
    }
}
