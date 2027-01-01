import XCTest

/// Scheduled, from its list to a new task: nothing is saved without a review,
/// and nothing runs or goes away without asking first.
final class AidenScheduledUITests: XCTestCase {
    override func setUp() {
        continueAfterFailure = false
    }

    private func openScheduled() -> XCUIApplication {
        let app = AidenStateMatrix.launch(scenario: .full)
        XCTAssertTrue(AidenStateMatrix.openDrawer(in: app), "The drawer did not open")
        app.buttons["Scheduled tasks"].firstMatch.tap()
        XCTAssertTrue(app.navigationBars["Scheduled"].waitForExistence(timeout: 10), "Scheduled didn't open")
        return app
    }

    private func row(_ name: String, in app: XCUIApplication) -> XCUIElement {
        app.buttons.matching(NSPredicate(format: "label BEGINSWITH %@", name)).firstMatch
    }

    func testANewTaskIsReviewedBeforeItCanBeCreated() {
        let app = openScheduled()
        XCTAssertTrue(row("Morning brief", in: app).waitForExistence(timeout: 10), "No tasks")
        app.buttons["scheduled.create.manual"].firstMatch.tap()
        XCTAssertTrue(app.navigationBars["New task"].waitForExistence(timeout: 5), "No editor")

        let review = app.buttons["Review"].firstMatch
        XCTAssertFalse(review.isEnabled, "A task with no name can't be reviewed")
        XCTAssertFalse(app.buttons["Create task"].exists, "The editor must not create a task itself")

        app.textFields["Name"].firstMatch.tap()
        app.typeText("Release check")
        let prompt = app.descendants(matching: .any).matching(
            NSPredicate(format: "label == 'Prompt' AND elementType IN %@", [XCUIElement.ElementType.textField, .textView].map(\.rawValue))
        ).firstMatch
        prompt.tap()
        app.typeText("Say what is left before the release.")
        XCTAssertTrue(review.isEnabled, "A name and a prompt are enough to review")
        review.tap()

        XCTAssertTrue(app.navigationBars["Review task"].waitForExistence(timeout: 5), "No review")
        XCTAssertTrue(app.staticTexts["Release check"].exists)
        XCTAssertTrue(app.staticTexts["Say what is left before the release."].exists)
        XCTAssertTrue(
            app.staticTexts.matching(NSPredicate(format: "label BEGINSWITH 'Confirm only if this unattended work'")).firstMatch.isHittable,
            "The review says what saving means, in sight of the button"
        )
        XCTAssertTrue(app.buttons["Create task"].firstMatch.isEnabled)
    }

    func testRunningAndDeletingATaskAskFirst() {
        let app = openScheduled()
        let brief = row("Morning brief", in: app)
        XCTAssertTrue(brief.waitForExistence(timeout: 10), "No tasks")
        brief.tap()
        XCTAssertTrue(app.navigationBars["Morning brief"].waitForExistence(timeout: 5), "The task didn't open")

        app.buttons["Run now"].firstMatch.tap()
        XCTAssertTrue(app.staticTexts["Run this task now?"].waitForExistence(timeout: 5), "Run now didn't ask")
        app.buttons["Cancel"].firstMatch.tap()
        XCTAssertTrue(app.staticTexts["Run this task now?"].waitForNonExistence(timeout: 5))

        let delete = app.buttons["Delete task"].firstMatch
        for _ in 0..<5 where !(delete.exists && delete.isHittable) { app.swipeUp() }
        delete.tap()
        XCTAssertTrue(app.staticTexts["Delete Morning brief?"].waitForExistence(timeout: 5), "Delete didn't ask")
        app.buttons["Cancel"].firstMatch.tap()
        XCTAssertTrue(app.staticTexts["Delete Morning brief?"].waitForNonExistence(timeout: 5))
        XCTAssertTrue(app.navigationBars["Morning brief"].exists, "Cancel kept the task")
    }

    func testCaptureSettingsAndScheduledInLight() { captureSettingsAndScheduled(.light) }
    func testCaptureSettingsAndScheduledInDark() { captureSettingsAndScheduled(.dark) }

    private func captureSettingsAndScheduled(_ appearance: AidenStateMatrix.Appearance) {
        let look = appearance.rawValue
        let app = AidenStateMatrix.launch(scenario: .full, appearance: appearance)
        let shoot = { (name: String) in
            Thread.sleep(forTimeInterval: 0.6)
            AidenStateMatrix.keepScreenshot("\(name)-\(look)", in: self)
        }
        let goBack = {
            let back = app.navigationBars.buttons["BackButton"].firstMatch
            if back.waitForExistence(timeout: 2) {
                back.tap()
            } else {
                app.navigationBars.buttons.firstMatch.tap()
            }
        }

        XCTAssertTrue(AidenStateMatrix.openDrawer(in: app), "The drawer did not open")
        app.buttons["Settings"].firstMatch.tap()
        XCTAssertTrue(app.navigationBars["Settings"].waitForExistence(timeout: 10), "Settings didn't open")
        shoot("settings")

        let computers = app.buttons.matching(NSPredicate(format: "label BEGINSWITH %@", "Computers")).firstMatch
        XCTAssertTrue(computers.waitForExistence(timeout: 5), "No Computers row in Settings")
        computers.tap()
        XCTAssertTrue(app.navigationBars["Computers"].waitForExistence(timeout: 10), "Computers didn't open")
        shoot("computers")
        goBack()
        XCTAssertTrue(app.navigationBars["Settings"].waitForExistence(timeout: 5))
        goBack()

        XCTAssertTrue(AidenStateMatrix.openDrawer(in: app), "The drawer did not reopen for Usage")
        app.buttons["Usage"].firstMatch.tap()
        XCTAssertTrue(app.navigationBars["Usage"].waitForExistence(timeout: 10), "Usage didn't open")
        XCTAssertTrue(app.descendants(matching: .any)["usage-hero-tokens"].waitForExistence(timeout: 10))
        shoot("usage")
        goBack()

        XCTAssertTrue(AidenStateMatrix.openDrawer(in: app), "The drawer did not reopen for Scheduled")
        app.buttons["Scheduled tasks"].firstMatch.tap()
        XCTAssertTrue(app.navigationBars["Scheduled"].waitForExistence(timeout: 10), "Scheduled didn't open")
        XCTAssertTrue(row("Morning brief", in: app).waitForExistence(timeout: 10))
        shoot("scheduled")
        app.terminate()
    }
}
