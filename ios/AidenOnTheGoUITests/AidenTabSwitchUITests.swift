import XCTest

/// Switching tabs from the dock, and the Chats tab's All / Inbox filter:
/// every one is there on the tap, with its rows, and the switch is timed.
final class AidenTabSwitchUITests: XCTestCase {
    private static let order = ["Bots", "Workspaces", "Inbox", "Chats"]

    override func setUp() {
        continueAfterFailure = false
    }

    private func launch() throws -> XCUIApplication {
        let app = AidenStateMatrix.launch(
            scenario: .full,
            startingTab: "chats",
            extraArguments: ["-AidenTabSwitchProbe", "YES"]
        )
        XCTAssertTrue(AidenStateMatrix.bottomTabs(in: app).waitForExistence(timeout: 10), "No tabs")
        try XCTSkipUnless(AidenStateMatrix.dock(in: app).exists, "The dock is for compact width")
        XCTAssertTrue(AidenStateMatrix.homeRoot(in: app).waitForExistence(timeout: 10), "Chats didn't open")
        return app
    }

    /// The deck keeps the other tabs built under the one showing, so both
    /// checks ask what can be touched: only the showing tab's can.
    private func loadingPlaceholdersOnScreen(in app: XCUIApplication) -> [String] {
        app.descendants(matching: .any)
            .matching(NSPredicate(format: "label BEGINSWITH %@", "Loading"))
            .allElementsBoundByIndex
            .filter(\.isHittable)
            .map(\.label)
    }

    private func showsRows(_ app: XCUIApplication) -> Bool {
        let dock = AidenStateMatrix.dock(in: app).frame
        let rows = app.cells.allElementsBoundByIndex + app.scrollViews.buttons.allElementsBoundByIndex
        return rows.contains { $0.isHittable && $0.frame.maxY <= dock.minY }
    }

    /// Chooses a tab from the dock. The Inbox opens from Home's Needs you, and
    /// Back leads to Home again.
    private func choose(_ title: String, in app: XCUIApplication) {
        guard AidenStateMatrix.chatsFilterIdentifier(title) != nil else {
            return AidenStateMatrix.dockTab(title, in: app).tap()
        }
        let chats = AidenStateMatrix.dockTab("Chats", in: app)
        if !chats.isSelected { chats.tap() }
        let back = AidenStateMatrix.inboxBack(in: app)
        if title == "Inbox" {
            if !back.exists { app.buttons["home.needsYou"].firstMatch.tap() }
        } else if back.exists {
            back.tap()
        }
    }

    /// Each tab shows its own screen and rows as soon as it's chosen, the
    /// first time and every time after, with nothing still loading.
    func testEachTabShowsItsRowsAsSoonAsItIsChosen() throws {
        let app = try launch()
        // Twice round: the first visit builds each tab, the second returns to it.
        for _ in 0..<2 {
            for title in Self.order {
                choose(title, in: app)
                XCTAssertTrue(AidenStateMatrix.tabRoot(title, in: app).waitForExistence(timeout: 2), "\(title) didn't open")
                // iOS 27 lists a button's own glyph inside it, which isn't a stray.
                let dockButtons = AidenStateMatrix.dock(in: app).children(matching: .button).allElementsBoundByIndex
                XCTAssertEqual(
                    dockButtons.count,
                    3,
                    "The dock exposed stray accessibility buttons outside its three tabs: \(dockButtons.map { "\($0.identifier):\($0.label)" })"
                )
                let barTitle = title == "Inbox" ? "Chats" : title
                let barTab = AidenStateMatrix.dockTab(barTitle, in: app)
                XCTAssertTrue(barTab.isSelected, "The dock didn't choose \(barTitle)")
                XCTAssertTrue(
                    barTab.label == barTitle || barTab.label.hasPrefix("\(barTitle), "),
                    "The icon-only \(barTitle) tab lost its accessible name: '\(barTab.label)'"
                )
                XCTAssertTrue(showsRows(app), "\(title) opened without its rows")
                XCTAssertEqual(loadingPlaceholdersOnScreen(in: app), [], "\(title) opened still loading")
            }
        }
    }

    /// The wait between the tap and the frame that shows the new tab, once
    /// every tab has been visited. Reported, not asserted: a simulator's
    /// timing is the Mac's.
    func testSwitchingBetweenVisitedTabsPerformance() throws {
        let app = try launch()
        for title in Self.order {
            choose(title, in: app)
            XCTAssertTrue(AidenStateMatrix.tabRoot(title, in: app).waitForExistence(timeout: 5), "\(title) didn't open")
        }
        let metric = XCTOSSignpostMetric(subsystem: "sbtbiswas.AidenOnTheGo", category: "TabSwitch", name: "TabSwitch")
        let options = XCTMeasureOptions()
        options.iterationCount = 5
        measure(metrics: [metric], options: options) {
            for title in Self.order {
                choose(title, in: app)
            }
        }
    }
}
