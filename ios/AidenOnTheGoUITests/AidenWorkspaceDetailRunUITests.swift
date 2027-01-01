import XCTest

/// A workspace's page (its tools, its settings and its chats) and a
/// settled run in one of those chats: the work folded into one line and the
/// run's changes offered for review.
final class AidenWorkspaceDetailRunUITests: XCTestCase {
    override func setUp() {
        continueAfterFailure = false
    }

    /// Opens the full demo's Aiden Agent workspace on the Studio Mac.
    private func openWorkspace(appearance: AidenStateMatrix.Appearance = .light) throws -> XCUIApplication {
        let app = AidenStateMatrix.launch(scenario: .full, appearance: appearance, startingTab: "workspaces")
        XCTAssertTrue(AidenStateMatrix.bottomTabs(in: app).waitForExistence(timeout: 10), "No tabs")
        try XCTSkipUnless(AidenStateMatrix.dock(in: app).exists, "The dock is for compact width")
        XCTAssertTrue(app.navigationBars["Workspaces"].waitForExistence(timeout: 10), "Workspaces didn't open")
        let row = app.buttons.matching(NSPredicate(format: "label BEGINSWITH %@", "Aiden Agent")).firstMatch
        XCTAssertTrue(row.waitForExistence(timeout: 10), "The list has no Aiden Agent workspace")
        row.tap()
        XCTAssertTrue(tile("Files", in: app).waitForExistence(timeout: 10), "The workspace page didn't open")
        return app
    }

    private func tile(_ title: String, in app: XCUIApplication) -> XCUIElement {
        app.buttons.matching(NSPredicate(format: "label == %@", title)).firstMatch
    }

    func testTheWorkspacePageOffersItsToolsAndOpensThem() throws {
        let app = try openWorkspace()
        XCTAssertTrue(tile("Git", in: app).exists, "No Git tile")
        XCTAssertTrue(tile("Artifacts", in: app).exists, "No Artifacts tile")
        XCTAssertFalse(tile("Terminal", in: app).exists, "The page still offers a terminal")
        XCTAssertEqual(tile("Git", in: app).value as? String, "2", "Git doesn't count the uncommitted files")

        tile("Git", in: app).tap()
        XCTAssertTrue(app.buttons["git-branch"].waitForExistence(timeout: 10), "Git didn't open")
        app.buttons["BackButton"].firstMatch.tap()

        XCTAssertTrue(tile("Artifacts", in: app).waitForExistence(timeout: 10))
        tile("Artifacts", in: app).tap()
        XCTAssertTrue(app.navigationBars["Artifacts"].waitForExistence(timeout: 10), "Artifacts didn't open")
    }

    /// The Artifacts tile lists the workspace's pages newest first, and a page
    /// opens in the sandboxed viewer.
    func testArtifactsListsThePagesAndOpensOne() throws {
        for appearance in [AidenStateMatrix.Appearance.light, .dark] {
            let app = try openWorkspace(appearance: appearance)
            tile("Artifacts", in: app).tap()
            XCTAssertTrue(app.navigationBars["Artifacts"].waitForExistence(timeout: 10), "Artifacts didn't open")

            let page = { (title: String) in
                app.buttons.matching(NSPredicate(format: "label == %@", title)).firstMatch
            }
            let newest = page("Release checklist")
            XCTAssertTrue(newest.waitForExistence(timeout: 10), "The workspace's pages didn't list")
            let older = page("Weekly metrics")
            XCTAssertTrue(older.exists)
            XCTAssertLessThan(newest.frame.minY, older.frame.minY, "The newest page isn't first")
            XCTAssertTrue((newest.value as? String)?.hasPrefix("Updated") == true, "A page doesn't say when it changed")
            AidenStateMatrix.capture("16-workspace-artifacts-\(appearance.rawValue)", in: self)

            newest.tap()
            let body = app.staticTexts["Saved by Aiden in this workspace."].firstMatch
            XCTAssertTrue(body.waitForExistence(timeout: 20), "The page didn't open in the viewer")
            // The page reads as present before it paints; the spinner leaves once it shows.
            let painting = app.activityIndicators.matching(NSPredicate(format: "label BEGINSWITH %@", "Loading")).firstMatch
            XCTAssertTrue(painting.waitForNonExistence(timeout: 10), "The page never finished drawing")
            AidenStateMatrix.capture("16-workspace-artifact-viewer-\(appearance.rawValue)", in: self)
            app.terminate()
        }
    }

    /// What Aiden may do is in Workspace Settings. Save asks about it, and a no
    /// keeps the sheet and the choice.
    func testChangingAccessAsksFirstAndKeepsTheChoice() throws {
        let app = try openWorkspace()
        XCTAssertFalse(app.buttons["workspace-access-full"].exists, "Access is on the page too")
        openSettings(in: app)
        let full = app.buttons["workspace-access-full"].firstMatch
        XCTAssertTrue(full.waitForExistence(timeout: 5), "No access choice")
        XCTAssertFalse(full.isSelected, "The demo workspace starts on Ask")

        full.tap()
        let save = app.navigationBars["Workspace Settings"].buttons["Save"]
        save.tap()
        let confirm = app.buttons["Change to Full access"]
        XCTAssertTrue(confirm.waitForExistence(timeout: 5), "Access changed without asking")
        // The bar's own Cancel is under the question.
        app.buttons.matching(NSPredicate(format: "label == %@", "Cancel")).allElementsBoundByIndex.last { $0.isHittable }?.tap()
        XCTAssertTrue(confirm.waitForNonExistence(timeout: 5), "The question didn't close")
        XCTAssertTrue(full.isSelected, "Cancel dropped the choice")

        save.tap()
        XCTAssertTrue(confirm.waitForExistence(timeout: 5))
        confirm.tap()
        XCTAssertTrue(app.navigationBars["Workspace Settings"].waitForNonExistence(timeout: 5), "Settings stayed open")
        openSettings(in: app)
        XCTAssertTrue(full.waitForSelection(timeout: 10), "The saved access didn't show")
    }

    private func openSettings(in app: XCUIApplication) {
        app.buttons["Workspace menu"].firstMatch.tap()
        let settings = app.buttons["Workspace Settings"].firstMatch
        XCTAssertTrue(settings.waitForExistence(timeout: 5), "No Workspace Settings in the menu")
        settings.tap()
        XCTAssertTrue(app.navigationBars["Workspace Settings"].waitForExistence(timeout: 10), "Workspace Settings didn't open")
    }

    func testASettledRunFoldsItsWorkAndOffersItsChanges() throws {
        for appearance in [AidenStateMatrix.Appearance.light, .dark] {
            let app = try openWorkspace(appearance: appearance)
            AidenStateMatrix.capture("16-workspace-detail-\(appearance.rawValue)", in: self)

            let chat = app.buttons.matching(NSPredicate(format: "label BEGINSWITH %@", "Draft release notes")).firstMatch
            XCTAssertTrue(chat.waitForExistence(timeout: 10), "The workspace doesn't list its chat")
            chat.tap()

            let fold = app.buttons["aiden.run.fold"].firstMatch
            XCTAssertTrue(fold.waitForExistence(timeout: 10), "The run's work isn't folded")
            XCTAssertTrue(fold.label.hasPrefix("Worked 2m 14s"), "The fold doesn't say how long the run worked: \(fold.label)")
            XCTAssertTrue(fold.label.hasSuffix("collapsed"))
            XCTAssertTrue(
                app.staticTexts.matching(NSPredicate(format: "label CONTAINS %@", "Uploads now retry")).firstMatch.exists,
                "The answer isn't in view"
            )
            let footers = app.staticTexts.matching(NSPredicate(format: "label BEGINSWITH %@", "Worked for"))
            XCTAssertEqual(footers.count, 0, "The reply still repeats how long it worked")

            let review = app.buttons["Review"].firstMatch
            XCTAssertTrue(review.waitForExistence(timeout: 5), "The run's changes aren't offered")
            AidenStateMatrix.capture("08-workspace-run-\(appearance.rawValue)", in: self)

            fold.tap()
            XCTAssertTrue(fold.label.hasSuffix("expanded"), "The fold didn't open")
            // The steps open between the line and the answer, which moves down
            // below the last of them once the opening settles.
            let lastStep = app.staticTexts.matching(NSPredicate(format: "label CONTAINS %@", "swift test")).firstMatch
            XCTAssertTrue(lastStep.waitForExistence(timeout: 5), "The steps didn't show")
            let answer = app.staticTexts.matching(NSPredicate(format: "label CONTAINS %@", "Uploads now retry")).firstMatch
            let below = XCTNSPredicateExpectation(
                predicate: NSPredicate { _, _ in answer.frame.minY >= lastStep.frame.maxY },
                object: nil
            )
            XCTAssertEqual(XCTWaiter.wait(for: [below], timeout: 5), .completed, "The answer overlaps the opened steps")
            AidenStateMatrix.capture("08-workspace-run-expanded-\(appearance.rawValue)", in: self)
            // Opened, the line has scrolled up under the header.
            app.swipeDown(velocity: .slow)
            fold.tap()
            XCTAssertTrue(fold.label.hasSuffix("collapsed"), "The fold didn't close")

            if !review.isHittable { app.swipeUp() }
            review.tap()
            XCTAssertTrue(app.buttons["git-branch"].waitForExistence(timeout: 10), "Review didn't open Git")
            app.terminate()
        }
    }

    /// While a run works, a status line above the composer names the task it
    /// is on and how far through the list it is, Details opens the task sheet,
    /// and Send has become Stop.
    func testAWorkingRunShowsItsTaskAndOffersStop() {
        let app = AidenStateMatrix.launch(scenario: .full)
        AidenStateMatrix.openArea("Chats", in: app)
        let field = app.descendants(matching: .any).matching(identifier: "home.composer").firstMatch
            .descendants(matching: .any).matching(NSPredicate(
                format: "elementType == %d OR elementType == %d",
                XCUIElement.ElementType.textField.rawValue,
                XCUIElement.ElementType.textView.rawValue
            )).firstMatch
        XCTAssertTrue(field.waitForExistence(timeout: 10), "No Home field")
        field.tap()
        field.typeText("Fix the upload retry")
        app.buttons["Start chat"].firstMatch.tap()

        // The demo holds the new chat's run open, so it stays working.
        let line = app.descendants(matching: .any)["aiden.run.statusLine"].firstMatch
        XCTAssertTrue(line.waitForExistence(timeout: 15), "A working run shows no status line")
        let title = app.staticTexts.matching(NSPredicate(format: "label CONTAINS %@", "Retrying a timed-out chunk · 1 of 3")).firstMatch
        XCTAssertTrue(title.exists, "The status line doesn't name the task and its place in the list")
        XCTAssertTrue(app.buttons["Stop response"].firstMatch.exists, "Send didn't turn into Stop")
        XCTAssertFalse(app.buttons["Send message"].firstMatch.exists, "Send still shows beside Stop")
        AidenStateMatrix.capture("08-workspace-run-working", in: self)

        let details = line.buttons.matching(NSPredicate(format: "label CONTAINS %@", "Details")).firstMatch
        XCTAssertTrue(details.exists, "The status line offers no Details")
        details.tap()
        let pending = app.staticTexts.matching(NSPredicate(format: "label CONTAINS %@", "Run the uploader tests")).firstMatch
        XCTAssertTrue(pending.waitForExistence(timeout: 5), "Details didn't open the task list")
        app.terminate()
    }
}

private extension XCUIElement {
    /// Waits for the element to be chosen, as a saved segment is once its save lands.
    func waitForSelection(timeout: TimeInterval) -> Bool {
        let expectation = XCTNSPredicateExpectation(predicate: NSPredicate(format: "selected == true"), object: self)
        return XCTWaiter.wait(for: [expectation], timeout: timeout) == .completed
    }
}
