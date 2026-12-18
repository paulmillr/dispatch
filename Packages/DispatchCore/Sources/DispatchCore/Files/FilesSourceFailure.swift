import DispatchLink
import Foundation

/// Typed helper failures shared by the two Files adapters. Transport timeouts remain the caller's concern:
/// a Mac write may still have completed when its timer expires.
public struct FilesSourceFailure: Sendable {
    public enum Code: String, Sendable {
        case notFound = "not_found", permissionDenied = "permission_denied", notDirectory = "not_directory"
        case isDirectory = "is_directory", changed, exists, limit, busy, unsupported
        case unavailable, connectionClosed = "connection_closed", invalidResponse = "invalid_response", offline, cancelled
    }

    public enum Context: Sendable {
        case desktop(host: String?)
        case mobile(host: String)

        public var host: String? {
            switch self {
            case .desktop(let host): host
            case .mobile(let host): host
            }
        }

        public var isMobile: Bool { if case .mobile = self { true } else { false } }
        public var helper: String { host.map { "The helper on " + $0 } ?? "This Mac’s helper" }
    }

    public let code: String
    public let message: String
    public var kind: Code? { Code(rawValue: code) }

    public init(code: String, message: String) {
        self.code = code
        self.message = message
    }

    public func error(path: String, context: Context) -> FilesSourceError {
        func detail(_ fallback: String) -> String {
            if !message.isEmpty { return message }
            return context.isMobile ? context.helper + " failed (\(code))" : fallback
        }
        switch kind {
        case .notFound: return .notFound(path)
        // The helper passes the system's words on: EPERM ("os error 1") is the system refusing, not the file's modes.
        case .permissionDenied where message.contains("(os error 1)"): return .privacyBlocked(path, host: context.host)
        case .permissionDenied: return .permissionDenied(path)
        case .notDirectory: return .notDirectory(path)
        case .isDirectory: return .isDirectory(path)
        case .changed: return .changed(path)
        case .exists where !context.isMobile: return .exists(path)
        case .limit: return .limit(detail("\(path) is larger than the helper copies at once"))
        case .busy: return .busy(detail(context.helper + " is busy with another copy"))
        case .unsupported: return .unsupported(detail(context.helper + " can’t do this yet"))
        case .unavailable, .connectionClosed, .invalidResponse:
            if let host = context.host { return .offline(host) }
            return .other(code: kind == .invalidResponse ? "disconnected" : code,
                          message: detail(context.helper + " is unavailable"))
        case .offline:
            return context.host.map(FilesSourceError.offline) ?? .other(code: code, message: detail(context.helper + " failed (\(code))"))
        case .cancelled: return .cancelled
        default: return .other(code: code, message: detail(context.helper + " failed (\(code))"))
        }
    }

    public static func map(_ error: any Error, path: String, context: Context) -> FilesSourceError {
        if let error = error as? FilesSourceError { return error }
        if error is CancellationError { return .cancelled }
        if let link = error as? LinkError, link == .malformed || link == .lost {
            return context.host.map(FilesSourceError.offline)
                ?? .other(code: "disconnected", message: context.helper + " stopped answering")
        }
        guard let failure = error as? HelperFailure else {
            return .other(code: "internal", message: error.localizedDescription)
        }
        return Self(code: failure.code, message: failure.message).error(path: path, context: context)
    }
}
