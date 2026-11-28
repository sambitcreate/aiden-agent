import XCTest

/// Usage opens on All computers. The dropdown and the Computers list both
/// narrow it to one computer in place, and the dropdown brings it back, so
/// Back always leaves Usage itself.
final class AidenUsageUITests: XCTestCase {
    override func setUp() {
        continueAfterFailure = false
    }

    private func openUsage(appearance: AidenStateMatrix.Appearance = .light) -> XCUIApplication {
        let app = AidenStateMatrix.launch(scenario: .full, appearance: appearance)
        XCTAssertTrue(AidenStateMatrix.openDrawer(in: app), "The drawer did not open")
        let row = app.buttons["Usage"].firstMatch
        for _ in 0..<4 where !(row.exists && row.isHittable) {
            app.collectionViews.containing(.staticText, identifier: "Recents").firstMatch.swipeUp()
        }
        row.tap()
        XCTAssertTrue(app.navigationBars["Usage"].waitForExistence(timeout: 10), "Usage didn't open")
        return app
    }

    private func scopeButton(in app: XCUIApplication) -> XCUIElement {
        app.buttons["Computer"].firstMatch
    }

    /// Opens the dropdown and picks `name`.
    private func pick(_ name: String, in app: XCUIApplication) {
        scopeButton(in: app).tap()
        let item = app.buttons.matching(NSPredicate(format: "label == %@", name)).firstMatch
        XCTAssertTrue(item.waitForExistence(timeout: 5), "The dropdown has no \(name)")
        item.tap()
    }

    private func computersRow(_ name: String, in app: XCUIApplication) -> XCUIElement {
        app.buttons.matching(NSPredicate(format: "label BEGINSWITH %@", name)).firstMatch
    }

    private func assertScope(_ value: String, in app: XCUIApplication, file: StaticString = #filePath, line: UInt = #line) {
        let button = scopeButton(in: app)
        let shown = NSPredicate(format: "value == %@", value)
        expectation(for: shown, evaluatedWith: button)
        waitForExpectations(timeout: 5)
        XCTAssertTrue(app.navigationBars["Usage"].exists, "Picking a computer left Usage", file: file, line: line)
    }

    func testTheDropdownNarrowsToOneComputerAndReturnsToAll() throws {
        let app = openUsage()
        XCTAssertTrue(scopeButton(in: app).waitForExistence(timeout: 10), "No computer dropdown")
        assertScope("All computers", in: app)
        XCTAssertTrue(app.staticTexts["Computers"].waitForExistence(timeout: 10), "All computers lists each computer")

        pick("Laptop", in: app)
        assertScope("Laptop", in: app)
        XCTAssertTrue(app.staticTexts["Computers"].waitForNonExistence(timeout: 5), "One computer has no Computers list")

        pick("All computers", in: app)
        assertScope("All computers", in: app)
        XCTAssertTrue(app.staticTexts["Computers"].waitForExistence(timeout: 5), "Back on All computers, the list returns")
    }

    func testAComputersRowNarrowsInPlaceSoTheDropdownReturnsToAll() throws {
        let app = openUsage()
        let laptop = computersRow("Laptop", in: app)
        for _ in 0..<3 where !(laptop.exists && laptop.isHittable) {
            app.swipeUp()
        }
        XCTAssertTrue(laptop.isHittable, "No Laptop row under Computers")

        laptop.tap()

        assertScope("Laptop", in: app)
        XCTAssertTrue(scopeButton(in: app).isHittable, "Picking a row didn't go back to the dropdown")
        pick("All computers", in: app)
        assertScope("All computers", in: app)
    }
}
