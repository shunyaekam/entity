// swift-tools-version:6.2
// entity-face: the face (ear + mouth) as a reusable Swift library (EntityFaceCore, macOS + iOS)
// plus the native macOS CLI binary (entity-face) on FluidAudio (CoreML / ANE).
// Same stdin/stdout JSONL contract as the Python face in /face. See docs/face.md.
import PackageDescription

let package = Package(
    name: "entity-face",
    platforms: [.macOS(.v15), .iOS(.v18)],
    products: [
        .library(name: "EntityFaceCore", targets: ["EntityFaceCore"]),
        .executable(name: "entity-face", targets: ["EntityFace"]),
    ],
    dependencies: [
        // Diarizer off: the face never needs it.
        .package(url: "https://github.com/FluidInference/FluidAudio.git", exact: "0.18.4", traits: ["TTS", "NemoTextProcessing"]),
    ],
    targets: [
        .target(
            name: "EntityFaceCore",
            dependencies: [.product(name: "FluidAudio", package: "FluidAudio")],
            swiftSettings: [.swiftLanguageMode(.v5)]
        ),
        .executableTarget(
            name: "EntityFace",
            dependencies: [
                "EntityFaceCore",
                .product(name: "FluidAudio", package: "FluidAudio"),
            ],
            swiftSettings: [.swiftLanguageMode(.v5)]
        ),
    ]
)
