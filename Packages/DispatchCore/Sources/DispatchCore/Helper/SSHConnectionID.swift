import Foundation

public struct SSHConnectionID: Hashable, Codable, Sendable {
    public let rawValue: UUID

    public init(_ rawValue: UUID) {
        self.rawValue = rawValue
    }
}
