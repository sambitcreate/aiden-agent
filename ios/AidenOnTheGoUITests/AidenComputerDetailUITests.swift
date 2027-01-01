import XCTest

/// What a computer says about itself on contract revision 71: Run on names
/// a Linux `aiden serve`, and a computer's page offers keep-awake only where
/// the computer can keep itself awake.
final class AidenComputerDetailUITests: XCTestCase {
    override func setUp() {
        continueAfterFailure = false
    }

    /// The full demo, with the Laptop as `aiden serve` on Linux.
    private func launch(appearance: AidenStateMatrix.Appearance = .light) -> XCUIApplication {
        let app = AidenStateMatrix.launch(
            scenario: .full,
            appearance: appearance,
            extraArguments: ["-AidenDemoLaptopLinuxServer"]
        )
        XCTAssertTrue(AidenStateMatrix.firstScreen(in: app).waitForExistence(timeout: 10), "The app didn't open")
        return app
    }

    /// The Run on sheet, from the Inbox's status item beside the list, else
    /// from the drawer's Computers row.
    private func openRunOn(in app: XCUIApplication) {
        let item = app.buttons["aiden.machine-status"].firstMatch
        if item.waitForExistence(timeout: 5), item.isHittable {
            item.tap()
        } else {
            XCTAssertTrue(AidenStateMatrix.openDrawer(in: app), "The drawer did not open")
            let row = app.buttons["Computers"].firstMatch
            let list = app.collectionViews["aiden.drawer.list"].firstMatch
            for _ in 0..<4 where !(row.exists && row.isHittable) {
                if list.exists { list.swipeUp() } else { app.collectionViews.firstMatch.swipeUp() }
            }
            row.tap()
        }
        XCTAssertTrue(app.staticTexts["Run on"].waitForExistence(timeout: 10), "Run on did not open")
    }

    private func openComputer(_ name: String, in app: XCUIApplication) {
        openRunOn(in: app)
        let manage = app.buttons["aiden.runOn.manage"].firstMatch
        XCTAssertTrue(manage.waitForExistence(timeout: 10), "Run on has no Manage computers")
        manage.tap()
        XCTAssertTrue(app.staticTexts["Run on"].waitForNonExistence(timeout: 5), "Manage computers left Run on up")
        let row = app.buttons.matching(NSPredicate(format: "label BEGINSWITH %@", "\(name),")).firstMatch
        XCTAssertTrue(row.waitForExistence(timeout: 10), "Computers doesn't list \(name)")
        row.tap()
        XCTAssertTrue(app.buttons["Forget this computer"].firstMatch.waitForExistence(timeout: 10), "\(name)'s page didn't open")
    }

    private func keepAwake(in app: XCUIApplication) -> XCUIElement {
        app.switches.matching(NSPredicate(format: "label BEGINSWITH %@", "Keep awake while Aiden works")).firstMatch
    }

    func testRunOnNamesALinuxServer() {
        let app = launch()
        openRunOn(in: app)

        let laptop = app.buttons["aiden.runOn.laptop"].firstMatch
        let studio = app.buttons["aiden.runOn.studio"].firstMatch
        XCTAssertTrue(laptop.waitForExistence(timeout: 10), "Run on doesn't list the Laptop")
        let named = XCTNSPredicateExpectation(
            predicate: NSPredicate(format: "label BEGINSWITH %@", "Laptop, Aiden Server, Linux · Online"),
            object: laptop
        )
        XCTAssertEqual(XCTWaiter.wait(for: [named], timeout: 10), .completed, laptop.label)
        XCTAssertTrue(studio.label.hasPrefix("Studio Mac, Online"), "A Mac running the app gets a label: \(studio.label)")
        AidenStateMatrix.capture("12-run-on-linux-server", in: self)
    }

    /// The switch moves at once and holds what the computer saved; a Linux
    /// `aiden serve` has no keep-awake, so its page leaves the row out.
    func testKeepAwakeFlipsAtOnceAndIsOnlyOfferedWhereItWorks() {
        for appearance in [AidenStateMatrix.Appearance.light, .dark] {
            let app = launch(appearance: appearance)
            openComputer("Studio Mac", in: app)

            let toggle = keepAwake(in: app)
            if !toggle.waitForExistence(timeout: 10) { app.swipeUp() }
            XCTAssertTrue(toggle.waitForExistence(timeout: 10), "The Studio Mac offers no keep-awake")
            if !toggle.isHittable { app.swipeUp() }
            let before = toggle.value as? String
            AidenStateMatrix.capture("22-computer-keep-awake-\(appearance.rawValue)", in: self)

            // The row is one switch element; the knob sits at its trailing edge.
            toggle.coordinate(withNormalizedOffset: CGVector(dx: 0.92, dy: 0.5)).tap()
            let flipped = XCTNSPredicateExpectation(
                predicate: NSPredicate(format: "value != %@", before ?? ""),
                object: toggle
            )
            XCTAssertEqual(XCTWaiter.wait(for: [flipped], timeout: 2), .completed, "A tap on the knob didn't move the switch")
            let holding = app.staticTexts.matching(NSPredicate(format: "label CONTAINS %@", "Holding this computer awake now"))
                .firstMatch
            if before == "0" {
                XCTAssertTrue(holding.waitForExistence(timeout: 10), "The page doesn't say the computer is held awake")
            }
            AidenStateMatrix.capture("22-computer-keep-awake-flipped-\(appearance.rawValue)", in: self)

            if appearance == .light {
                let back = app.buttons["BackButton"].firstMatch
                (back.waitForExistence(timeout: 2) ? back : app.navigationBars.buttons.firstMatch).tap()
                let laptop = app.buttons.matching(NSPredicate(format: "label BEGINSWITH %@", "Laptop,")).firstMatch
                XCTAssertTrue(laptop.waitForExistence(timeout: 10))
                laptop.tap()
                XCTAssertTrue(app.buttons["Forget this computer"].firstMatch.waitForExistence(timeout: 10))
                XCTAssertFalse(keepAwake(in: app).waitForExistence(timeout: 3), "aiden serve offers keep-awake")
                AidenStateMatrix.capture("22-computer-linux-server", in: self)
            }
            app.terminate()
        }
    }
}
