import Foundation

/// Remote host counters delivered by the helper alongside measured CPU and network rates.
struct SSHStatisticsCounters: Codable, Sendable {
    var memoryTotal: UInt64?
    var memoryUsed: UInt64?
    var swapTotal: UInt64?
    var swapUsed: UInt64?
    var load: [Double]?
    var uptime: Double?
}

struct SSHStatisticsDisk: Codable, Sendable {
    let paths: [String]
    let identity: String
    let total: UInt64
    let free: UInt64
}

struct SSHStatisticsSample: Sendable {
    let date: Date
    let counters: SSHStatisticsCounters
    var cpu: Double?
    var cores: [Double]?
    var receivedPerSecond: Double?
    var sentPerSecond: Double?
}
