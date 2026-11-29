import XCTest

/// iOS/iPadOS Simulator UI smoke test target (`xcodebuild test -scheme EntityNode`).
final class EntityNodeSmokeUITests: XCTestCase {
    override func setUpWithError() throws {
        continueAfterFailure = false
    }

    @MainActor
    func testSceneOutwardGateAndSessionsNavigation() throws {
        let app = XCUIApplication()
        app.launchArguments = ["--smoke-demo"]
        app.launch()

        // 1. Scene renders with outward choice behind ✓ gate
        let sendChoice = app.buttons["scene-choice-send_reply"]
        XCTAssertTrue(sendChoice.waitForExistence(timeout: 5))
        sendChoice.tap()
        XCTAssertTrue(app.buttons["outward-gate-confirm"].waitForExistence(timeout: 3))

        // 2. Voice controls present
        XCTAssertTrue(app.buttons["voice-handsfree-toggle"].exists)

        // 3. Switch to Sessions (compact) or interact with Sessions rail (iPad)
        let sessionsTab = app.buttons["tab-sessions"]
        if sessionsTab.exists {
            sessionsTab.tap()
        }
        XCTAssertTrue(app.staticTexts["Refactor auth token refresh & tests"].waitForExistence(timeout: 5))
        app.staticTexts["Refactor auth token refresh & tests"].tap()
        XCTAssertTrue(app.buttons["session-continue-button"].waitForExistence(timeout: 5))

        // 4. Open connection settings sheet
        app.buttons["settings-button"].tap()
        XCTAssertTrue(app.staticTexts["NODE IDENTITY"].waitForExistence(timeout: 3))
    }
}
