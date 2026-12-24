// swift-tools-version: 6.2
import PackageDescription

// Swift 6 language mode: complete strict concurrency checking (no unsafe flags, so the iOS app can
// depend on this package by path).
let strict: [SwiftSetting] = [.swiftLanguageMode(.v6)]

// iOS, or DISPATCH_LINKED_HELPER (as helper/protocol/swift's manifest reads it): a build with the helper linked in
// (DispatchLink: `DISPATCH_LINKED_HELPER || os(iOS)`). Then MobileTransport holds HelperSSHEngine.swift, the C table
// the helper calls (CDispatchHelper; DispatchLink links libdispatch_helper.a). Else (`swift test` on the Mac) it is left out.
let linked = Context.environment["DISPATCH_LINKED_HELPER"] != nil

// The iPhone's SSH engine (upstream 0.1.10, fadb9ce): the Swift one (Sources/SSHEngine) behind upstream's seam
// (Sources/MobileTransport: Engine.swift, SwiftEngine*.swift and the wrappers its tests drive). The helper linked into
// the app (helper/linked, helper/ssh `--features swift`) is the connection layer: it calls back into this engine through
// the C ABI in helper/ssh's engine.rs, which `HelperSSHEngine.swift` answers. There is no Rust SSH engine.
let package = Package(
  name: "MobileTransport",
  // macOS only runs `swift test` on the Mac; 26 for CryptoKit's ML-KEM (SSHEngine's mlkem768x25519-sha256).
  platforms: [.macOS(.v26), .iOS(.v26)],
  products: [
    .library(name: "MobileTransport", targets: ["MobileTransport"]),
    // Used by the separate Fuzzing/ package. That package is not part of this manifest, so neither `swift build`
    // nor `swift test` builds a fuzz harness unless it is invoked explicitly from Fuzzing/.
    .library(name: "SSHEngine", targets: ["SSHEngine"]),
  ],
  dependencies: [.package(path: "../../helper/protocol/swift")],
  targets: [
    .target(name: "MobileTransport",
            dependencies: ["SSHEngine", .product(name: "CDispatchHelper", package: "swift",
                                                 condition: linked ? nil : .when(platforms: [.iOS]))],
            swiftSettings: strict + (linked ? [.define("DISPATCH_LINKED_HELPER")] : [])),
    // The Swift SSH client engine (Sources/SSHEngine/README.md): Apple's frameworks only, no package dependency.
    .target(name: "SSHEngine", exclude: ["README.md"], swiftSettings: strict),
    // Test-only high-level wrappers (SSHConnection, SSHExec, SSHShell, SSHKey) kept out of the shipping iOS product.
    .target(name: "MobileTransportSupport", dependencies: ["MobileTransport", "SSHEngine"], swiftSettings: strict),
    // MobileTransportSupport too: the parity tests drive the engine through its high-level wrappers against the scripted server.
    // Primitives/Vectors: test vectors, including derived SSH fixtures (its README gives their origins and licences).
    .testTarget(name: "SSHEngineTests", dependencies: ["SSHEngine", "MobileTransport", "MobileTransportSupport"],
                resources: [.copy("Primitives/Vectors")], swiftSettings: strict),
    .testTarget(name: "MobileTransportTests", dependencies: ["MobileTransport", "MobileTransportSupport"],
                swiftSettings: strict),
  ]
)
