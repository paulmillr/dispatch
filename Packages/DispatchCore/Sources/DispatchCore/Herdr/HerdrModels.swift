import Foundation

/// A failure with a message the app shows as is.
public struct HerdrFailure: LocalizedError, Sendable {
    public let message: String
    public init(_ message: String) { self.message = message }
    public var errorDescription: String? { message }
}
