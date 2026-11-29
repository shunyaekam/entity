// swift-tools-version:6.2
// entity-face: the face (ear + mouth) as one native Swift binary on FluidAudio (CoreML / ANE).
// Same stdin/stdout JSONL contract as the Python face in /face. See docs/face.md.
import PackageDescription

let package = Package(
    name: "entity-face",
    platforms: [.macOS(.v15)],
    products: [.executable(name: "entity-face", targets: ["EntityFace"])],
    dependencies: [
        // Diarizer off: the face never needs it.
        .package(url: "https://github.com/FluidInference/FluidAudio.git", exact: "0.18.4", traits: ["TTS", "NemoTextProcessing"]),
    ],
    targets: [
        .executableTarget(
            name: "EntityFace",
            dependencies: [.product(name: "FluidAudio", package: "FluidAudio")],
            swiftSettings: [.swiftLanguageMode(.v5)]
        ),
    ]
)
