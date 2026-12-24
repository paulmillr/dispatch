import Foundation

/// A failure with a message the app shows as is.
public struct ShownFailure: LocalizedError, Sendable {
    public let message: String
    public init(_ message: String) { self.message = message }
    public var errorDescription: String? { message }
}
