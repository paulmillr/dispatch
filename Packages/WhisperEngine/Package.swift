// swift-tools-version: 6.2
import PackageDescription

// Swift 6 language mode: complete strict concurrency checking.
let strict: [SwiftSetting] = [.swiftLanguageMode(.v6)]
// Accelerate's current CBLAS headers (the old ones are deprecated); a local package may use unsafe flags.
let accelerate: [SwiftSetting] = [.unsafeFlags(["-Xcc", "-DACCELERATE_NEW_LAPACK"])]

// WhisperEngine: OpenAI's Whisper in Swift, reading whisper.cpp's ggml model files, with a CPU (Accelerate) and a
// Metal backend. No C, C++ or Objective-C; the Metal kernels are MSL source compiled when the engine first runs
// (Xcode 27 ships no Metal toolchain). Their text is built into the code, so an app gets no resource bundle.
let kernels = [
  "ggml-metal-impl.h", "common.h", "ggml-common.h", "dequantize.h",
  "mul_mm.metal", "mul_mv.metal", "norm.metal", "binbcast.metal", "unary.metal", "softmax.metal",
  "fa_common.metal", "fa_f32.metal", "cpy_get_rows.metal", "whisper.metal",
]
let package = Package(
  name: "WhisperEngine",
  platforms: [.macOS(.v14), .iOS(.v26)],
  products: [.library(name: "WhisperEngine", targets: ["WhisperEngine"])],
  targets: [
    .target(
      name: "WhisperEngine",
      path: "Sources/WhisperEngine",
      exclude: ["Kernels/PROVENANCE.md"],
      resources: kernels.map { .embedInCode("Kernels/\($0)") },
      swiftSettings: strict + accelerate,
      linkerSettings: [.linkedFramework("Accelerate"), .linkedFramework("Metal")]
    ),
    .testTarget(
      name: "WhisperEngineTests", dependencies: ["WhisperEngine"], path: "Tests/WhisperEngineTests",
      swiftSettings: strict),
  ]
)
