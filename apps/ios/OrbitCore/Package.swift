// swift-tools-version: 6.0
// The Rust client core (crates/orbit-mobile) for the iOS app: the
// XCFramework and the Swift bindings UniFFI generates for it. Both are
// built by `scripts/mobile/build-core.sh ios` and not committed.

import PackageDescription

let package = Package(
    name: "OrbitCore",
    platforms: [.iOS(.v17)],
    products: [
        .library(name: "OrbitCore", targets: ["OrbitCore"]),
    ],
    targets: [
        .binaryTarget(name: "OrbitCoreFFI", path: "OrbitCoreFFI.xcframework"),
        .target(
            name: "OrbitCore",
            dependencies: ["OrbitCoreFFI"],
            path: "Sources/OrbitCore",
            linkerSettings: [.linkedFramework("Security"), .linkedFramework("SystemConfiguration")]
        ),
    ]
)
