# entity iOS / iPadOS Node (`apps/ios`)

Native SwiftUI iOS 18+ / iPadOS 18+ node app for **entity**. Reuses `EntityFaceCore` (`apps/face-swift`) for on-device voice (Silero VAD + Smart Turn v3.2 + Parakeet TDT v3 + Kokoro 82M ANE v3 + echo-cancelled `AVAudioEngine` VoiceProcessingIO) and implements the full deterministic hand gesture grammar (`docs/interaction.md`).

## Structure

- `EntityNode.xcodeproj` — Universal iPhone + iPad Xcode project (`EntityNode` app + `EntityNodeUITests` smoke target), linking the local Swift packages.
- `Package.swift` — Swift package with:
  - `EntityNodeKit`: Proto contracts (`Event`, `Session`, `TranscriptLine`, `Scene`, `ScenePatch`, `Depth`), deterministic `TouchKernel`, `NodeTransport` protocol + `WebSocketTransport` + `IrohWireTransportPlaceholder`, `NodeIdentity` (Ed25519 key in Keychain), `SessionStore`, `VoiceController` (reusing `EntityFaceCore`), `NeedsYouNotifier` (`UNUserNotificationCenter`), `NodeController`.
  - `EntityNodeUI`: Adaptive SwiftUI workbench (iPad split workbench + iPhone compact workspace), `SceneCanvasView`, `ThingFormView` (true forms + sandboxed `WKWebView` for `view` things), `OutwardGateBar` (✓ gate for outward commitments), `SessionsListView`, `SessionDetailView`, `VoiceDockView`, `ConnectionSettingsView`.
  - `SnapshotHarness`: Headless SwiftUI renderer for automated smoke screenshots.

## Build & Test

Keep build caches outside the repo (`~/.cache/entity-ios`):

```sh
# 1. Unit tests (EntityNodeKit + EntityFaceCore)
cd apps/ios
taskpolicy -b swift test --scratch-path ~/.cache/entity-ios/build

# 2. iOS Simulator app build (no signing; requires Xcode first-launch setup completed)
taskpolicy -b xcodebuild \
  -project apps/ios/EntityNode.xcodeproj \
  -scheme EntityNode \
  -destination 'generic/platform=iOS Simulator' \
  -derivedDataPath ~/.cache/entity-ios/DerivedData \
  CODE_SIGNING_ALLOWED=NO \
  build

# 3. iOS Simulator UI smoke test (requires an iOS Simulator runtime installed in Xcode)
taskpolicy -b xcodebuild \
  -project apps/ios/EntityNode.xcodeproj \
  -scheme EntityNode \
  -destination 'platform=iOS Simulator,name=iPhone 16 Pro' \
  -derivedDataPath ~/.cache/entity-ios/DerivedData \
  CODE_SIGNING_ALLOWED=NO \
  test
```

## Connecting to Core (`ws://<host>:7878`)

- **On LAN** (if core is bound to LAN or forwarded): set Bridge URL to `ws://<host-ip>:7878` in Connection settings.
- **Over SSH tunnel** (recommended while bridge has no auth): forward `7878` from backdesk/Mac (e.g., via Blink/Termius local port forward `7878 -> 127.0.0.1:7878`) and point the app to `ws://127.0.0.1:7878`.
- **iroh wire (next)**: `NodeTransport` isolates the wire layer; linking the `crates/wire` UniFFI XCFramework swaps `IrohWireTransportPlaceholder` with direct NAT-traversing QUIC + BLAKE3 blobs using the app's persistent Ed25519 `NodeIdentity`.

## Running on a Real iPhone / iPad (Signing)

1. Run `sudo xcodebuild -runFirstLaunch` once if Xcode was recently updated.
2. Open `apps/ios/EntityNode.xcodeproj` in Xcode.
3. Select the **EntityNode** target → **Signing & Capabilities**:
   - Check **Automatically manage signing**.
   - Pick your **Team** (free Personal Team works for 7-day device sideloading; a paid Apple Developer account unlocks 1-year provisioning, Push Notifications / APNs, and CallKit later).
   - Change **Bundle Identifier** if needed (e.g. `dev.<yourname>.entity.node`).
4. Connect your iPhone or iPad via USB (enable **Settings → Privacy & Security → Developer Mode** on the device), select it as the run destination, and press **⌘R**.
5. On first launch, allow **Local Network**, **Microphone**, and **Notifications**; then tap **Load Models** in Settings to cache Parakeet + Kokoro + Silero VAD + Smart Turn (~0.86 GB) into the device's `Library/Caches/entity-face` (excluded from iCloud backup).
