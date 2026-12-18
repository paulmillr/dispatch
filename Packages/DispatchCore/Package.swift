// swift-tools-version: 6.2
import PackageDescription

// Platform-neutral domain core shared by the Mac and iOS apps: pure Foundation + DispatchProtocol,
// zero AppKit/UIKit/SwiftUI, strict Swift 6 concurrency.
let strict: [SwiftSetting] = [.swiftLanguageMode(.v6)]

let package = Package(
  name: "DispatchCore",
  platforms: [.macOS(.v14), .iOS(.v26)],
  products: [
    .library(name: "DispatchCore", targets: ["DispatchCore"]),
  ],
  dependencies: [
    .package(path: "../../helper/protocol/swift"),
  ],
  targets: [
    .target(
      name: "DispatchCore",
      dependencies: [
        .product(name: "DispatchWire", package: "swift"),
        .product(name: "DispatchLink", package: "swift"),
      ],
      path: "Sources/DispatchCore",
      swiftSettings: strict
    ),
    .testTarget(
      name: "DispatchCoreTests",
      dependencies: [
        "DispatchCore",
        .product(name: "DispatchWire", package: "swift"),
        .product(name: "DispatchLink", package: "swift"),
      ],
      path: "Tests/DispatchCoreTests",
      swiftSettings: strict
    ),
  ]
)
