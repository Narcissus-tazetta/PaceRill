// swift-tools-version: 6.2
import PackageDescription

let package = Package(
    name: "PaceRill",
    defaultLocalization: "en",
    platforms: [.macOS(.v26)],
    dependencies: [
        .package(url: "https://github.com/sparkle-project/Sparkle.git", exact: "2.10.1")
    ],
    targets: [
        .target(name: "PaceRillCore", resources: [.process("Resources")]),
        .executableTarget(
            name: "PaceRill",
            dependencies: ["PaceRillCore", .product(name: "Sparkle", package: "Sparkle")]
        ),
        .testTarget(name: "PaceRillCoreTests", dependencies: ["PaceRillCore"]),
    ],
    // The sources predate Swift 6's strict concurrency checking; the poller and the advice thread
    // guard their state with locks instead.
    swiftLanguageModes: [.v5]
)
