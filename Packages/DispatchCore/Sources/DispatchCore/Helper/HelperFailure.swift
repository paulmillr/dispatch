import Foundation

/// A helper's refusal or failure as the app decides on it: `code` what the app acts on, `message` what it shows.
public struct HelperFailure: Codable, Error, Equatable, Sendable, LocalizedError {
    public let code: String
    public let message: String

    public init(code: String, message: String) {
        self.code = code
        self.message = message
    }

    public var errorDescription: String? {
        code == "uncertain" ? message + " Its outcome may be uncertain; it was not retried." : message
    }

    /// The helper's answer to a call whose result is larger than the link carries ("too_large: …"), told in the
    /// user's words wherever it shows, instead of the link's.
    public static let tooLarge = HelperFailure(code: "too_large", message: "This is too large to show: it is more than the helper’s link carries (12 MB).")

    /// `text` is the helper's too-large refusal (a result's error, or a state's error text).
    public static func isTooLarge(_ text: String) -> Bool { text.hasPrefix("too_large:") }
}
