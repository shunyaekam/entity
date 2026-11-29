// swift-tools-version:6.2
import PackageDescription

let package = Package(
    name: "EntityNode",
    platforms: [
        .iOS(.v18),
        .macOS(.v15),
    ],
    products: [
        .library(name: "EntityNodeKit", targets: ["EntityNodeKit"]),
        .library(name: "EntityNodeUI", targets: ["EntityNodeUI"]),
    ],
    dependencies: [
        .package(path: "../face-swift"),
    ],
    targets: [
        .target(
            name: "EntityNodeKit",
            dependencies: [
                .product(name: "EntityFaceCore", package: "face-swift"),
            ],
            path: "Sources/EntityNodeKit",
            swiftSettings: [.swiftLanguageMode(.v5)]
        ),
        .target(
            name: "EntityNodeUI",
            dependencies: [
                "EntityNodeKit",
                .product(name: "EntityFaceCore", package: "face-swift"),
            ],
            path: "Sources/EntityNodeUI",
            swiftSettings: [.swiftLanguageMode(.v5)]
        ),
        .executableTarget(
            name: "SnapshotHarness",
            dependencies: ["EntityNodeKit", "EntityNodeUI"],
            path: "Sources/SnapshotHarness",
            swiftSettings: [.swiftLanguageMode(.v5)]
        ),
        .testTarget(
            name: "EntityNodeKitTests",
            dependencies: [
                "EntityNodeKit",
                "EntityNodeUI",
                .product(name: "EntityFaceCore", package: "face-swift"),
            ],
            path: "Tests/EntityNodeKitTests",
            swiftSettings: [.swiftLanguageMode(.v5)]
        ),
    ]
)
