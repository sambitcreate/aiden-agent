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

    /// True when `element` sits clear of the bottom bar, where a tap reaches it.
    private func isClearOfTheBottom(_ element: XCUIElement, in app: XCUIApplication) -> Bool {
        element.exists && element.isHittable
            && element.frame.maxY < app.windows.firstMatch.frame.maxY - 160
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
        let computers = app.staticTexts["Computers"]
        for _ in 0..<5 where !computers.exists { app.swipeUp() }
        XCTAssertTrue(computers.waitForExistence(timeout: 10), "All computers lists each computer")
        AidenStateMatrix.capture("24-usage", in: self)
        for _ in 0..<5 where !scopeButton(in: app).isHittable { app.swipeDown() }

        pick("Laptop", in: app)
        assertScope("Laptop", in: app)
        XCTAssertTrue(computers.waitForNonExistence(timeout: 5), "One computer has no Computers list")
        AidenStateMatrix.capture("24-usage-machine", in: self)

        pick("All computers", in: app)
        assertScope("All computers", in: app)
        for _ in 0..<5 where !computers.exists { app.swipeUp() }
        XCTAssertTrue(computers.waitForExistence(timeout: 5), "Back on All computers, the list returns")
    }

    func testAComputersRowNarrowsInPlaceSoTheDropdownReturnsToAll() throws {
        let app = openUsage(appearance: .dark)
        XCTAssertTrue(scopeButton(in: app).waitForExistence(timeout: 10), "No computer dropdown")
        assertScope("All computers", in: app)
        AidenStateMatrix.capture("24-usage-dark", in: self)
        let laptop = computersRow("Laptop", in: app)
        for _ in 0..<4 where !isClearOfTheBottom(laptop, in: app) {
            app.swipeUp()
        }
        XCTAssertTrue(isClearOfTheBottom(laptop, in: app), "No Laptop row under Computers")
        AidenStateMatrix.capture("24-usage-computers", in: self)

        laptop.tap()

        assertScope("Laptop", in: app)
        XCTAssertTrue(scopeButton(in: app).isHittable, "Picking a row didn't go back to the dropdown")
        pick("All computers", in: app)
        assertScope("All computers", in: app)
    }

    private func botRows(in app: XCUIApplication) -> XCUIElementQuery {
        app.descendants(matching: .any).matching(NSPredicate(format: "identifier BEGINSWITH %@", "usage-bot-"))
    }

    /// The month leads with its tokens, as the desktop and server do, with
    /// the hosted cost as a row under them, and By Bot lists each Bot's
    /// spend most spent first, naming its computer while two have spend;
    /// narrowing to one computer keeps only its Bots and drops the names.
    func testTheMonthLeadsWithTokensAndByBotFollowsTheDropdown() throws {
        let app = openUsage()
        XCTAssertTrue(app.descendants(matching: .any)["usage-hero-tokens"].waitForExistence(timeout: 10), "The month's tokens aren't the large figure")
        XCTAssertTrue(app.descendants(matching: .any)["usage-cost-row"].waitForExistence(timeout: 10), "The month's hosted cost isn't on a row under the tokens")

        let relay = botRows(in: app).matching(NSPredicate(format: "identifier ENDSWITH %@", "/bot_relay")).firstMatch
        for _ in 0..<4 where !(relay.exists && isClearOfTheBottom(relay, in: app)) {
            app.swipeUp()
        }
        XCTAssertTrue(relay.waitForExistence(timeout: 10), "No By Bot row for Relay")
        XCTAssertEqual(botRows(in: app).firstMatch.identifier, relay.identifier, "The Bot that spent most leads")
        XCTAssertTrue(relay.label.contains("Studio"), "Two computers have spend, so the row names its own: \(relay.label)")
        XCTAssertTrue(relay.label.contains("limit"), "The running Bot has a limit, so its row says it: \(relay.label)")
        AidenStateMatrix.capture("24-usage-by-bot", in: self)

        for _ in 0..<4 where !scopeButton(in: app).isHittable {
            app.swipeDown()
        }
        pick("Laptop", in: app)
        assertScope("Laptop", in: app)
        let courier = botRows(in: app).matching(NSPredicate(format: "identifier ENDSWITH %@", "/bot_courier")).firstMatch
        for _ in 0..<4 where !(courier.exists && isClearOfTheBottom(courier, in: app)) {
            app.swipeUp()
        }
        XCTAssertTrue(courier.waitForExistence(timeout: 10), "No By Bot row for the laptop's Courier")
        XCTAssertFalse(relay.exists, "The studio's Bot left with the studio")
        XCTAssertFalse(courier.label.contains("Laptop"), "One computer's rows don't name it: \(courier.label)")
    }
}
