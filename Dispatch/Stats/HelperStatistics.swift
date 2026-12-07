import Foundation

/// This Mac's next pushed stats; viewer interest is separate (Dispatch/Helper/Stats.swift).
enum HelperStatistics {
  static func sample(reader: Stats.Reader, includeStorage: Bool, includeProcesses: Bool) async throws -> HostSample {
    Stats.host(try await reader.next(), storage: includeStorage, processes: includeProcesses)
  }

  static func storage(reader: Stats.Reader) async throws -> HostSample {
    Stats.host(try await reader.next(), storage: true, processes: false)
  }
}
