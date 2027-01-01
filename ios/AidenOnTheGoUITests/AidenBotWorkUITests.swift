import XCTest

/// What a Bot does by itself, on the `full` demo machine with
/// `-AidenDemoBotWork`: its routines, watches, open work and files, each
/// opened, changed and read back. And the first Bot on a machine without one.
final class AidenBotWorkUITests: XCTestCase {
    /// How the pages look in pictures: `light`, `dark`, `large` (the largest
    /// text) or a theme's name.
    private static let look = ProcessInfo.processInfo.environment["AIDEN_SCREENSHOT_LOOK"] ?? "light"

    override func setUp() {
        continueAfterFailure = false
    }

    func testARoutineIsMadeChangedAndDeleted() {
        let app = openScoutsPage("Routines")
        shoot("routines")

        app.buttons["Add routine"].firstMatch.tap()
        let name = app.textFields["Name"].firstMatch
        XCTAssertTrue(name.waitForExistence(timeout: 5), "No routine editor")
        XCTAssertFalse(app.buttons["Save"].firstMatch.isEnabled, "Save with nothing written")
        name.tap()
        name.typeText("Evening wrap-up")
        let words = app.textFields["What should it do?"].firstMatch
        words.tap()
        words.typeText("Tell me what is still open.")
        app.buttons["Save"].firstMatch.tap()

        let added = app.switches.matching(NSPredicate(format: "label CONTAINS %@", "Evening wrap-up")).firstMatch
        XCTAssertTrue(added.waitForExistence(timeout: 10), "The new routine isn't in the list")

        app.buttons.matching(NSPredicate(format: "label BEGINSWITH %@", "Morning brief")).firstMatch.tap()
        XCTAssertTrue(name.waitForExistence(timeout: 5), "Morning brief didn't open")
        Thread.sleep(forTimeInterval: 1)
        shoot("routine-edit")
        app.buttons.matching(NSPredicate(format: "label BEGINSWITH %@", "How often")).firstMatch.tap()
        app.buttons["Weekly"].firstMatch.tap()
        XCTAssertTrue(app.descendants(matching: .any)["Monday"].firstMatch.waitForExistence(timeout: 3), "Weekly offers no days")
        Thread.sleep(forTimeInterval: 0.6)
        shoot("routine-edit-weekly")
        XCTAssertTrue(app.buttons["Cancel"].firstMatch.exists, "A changed routine has no Cancel")
        app.buttons["Cancel"].firstMatch.tap()
        app.buttons["Discard Changes"].firstMatch.tap()

        XCTAssertTrue(added.waitForExistence(timeout: 5), "The list didn't come back")
        app.buttons.matching(NSPredicate(format: "label BEGINSWITH %@", "Evening wrap-up")).firstMatch.tap()
        let delete = app.buttons["Delete routine"].firstMatch
        XCTAssertTrue(revealed(delete, in: app), "No Delete routine")
        delete.tap()
        let confirm = app.buttons.matching(identifier: "Delete routine").element(boundBy: 1)
        XCTAssertTrue(confirm.waitForExistence(timeout: 3) || app.buttons["Delete routine"].firstMatch.exists)
        Thread.sleep(forTimeInterval: 0.6)
        shoot("routine-delete")
        (confirm.exists ? confirm : app.buttons["Delete routine"].firstMatch).tap()
        XCTAssertTrue(wait(for: "exists == false", on: added, timeout: 10), "The deleted routine is still listed")
        app.terminate()
    }

    func testARoutineTakesItsOwnModel() {
        let app = openScoutsPage("Routines")
        app.buttons.matching(NSPredicate(format: "label BEGINSWITH %@", "Morning brief")).firstMatch.tap()
        let model = app.buttons.matching(NSPredicate(format: "label BEGINSWITH %@", "Model")).firstMatch
        XCTAssertTrue(model.waitForExistence(timeout: 10), "No Model row")
        XCTAssertTrue(wait(for: "label CONTAINS 'Same as Scout'", on: model, timeout: 5), model.label)
        model.tap()
        let own = app.buttons.matching(NSPredicate(format: "label BEGINSWITH %@", "Its own model")).firstMatch
        XCTAssertTrue(own.waitForExistence(timeout: 5), "No choice of its own model")
        Thread.sleep(forTimeInterval: 0.6)
        shoot("routine-model")
        own.tap()
        let pick = app.buttons.matching(NSPredicate(format: "label BEGINSWITH %@", "Demo model")).firstMatch
        XCTAssertTrue(pick.waitForExistence(timeout: 5), "No models to choose")
        pick.tap()
        let level = app.buttons["Thinking: High"].firstMatch
        XCTAssertTrue(level.waitForExistence(timeout: 5), "The model offers no thinking levels")
        Thread.sleep(forTimeInterval: 0.6)
        shoot("routine-model-picker")
        level.tap()
        let save = app.buttons["routine-model.save"].firstMatch
        XCTAssertTrue(save.waitForExistence(timeout: 5))
        Thread.sleep(forTimeInterval: 0.8)
        shoot("routine-model-own")
        save.tap()
        XCTAssertTrue(wait(for: "enabled == false", on: save, timeout: 5), "The choice wasn't saved")
        goBack(in: app)
        XCTAssertTrue(wait(for: "label CONTAINS 'Demo model'", on: model, timeout: 5), "The editor kept the old model")
        app.terminate()
    }

    func testAWatchIsAddedPausedAndDeleted() {
        let app = openScoutsPage("Watches")
        XCTAssertTrue(app.buttons.matching(NSPredicate(format: "label BEGINSWITH %@", "Check-in emails")).firstMatch.waitForExistence(timeout: 10))
        shoot("watches")

        app.buttons["Add watch"].firstMatch.tap()
        let name = app.textFields["watch.name"].firstMatch
        XCTAssertTrue(name.waitForExistence(timeout: 5), "No watch editor")
        name.tap()
        name.typeText("Invoices")
        let prompt = app.descendants(matching: .any)["watch.prompt"].firstMatch
        prompt.tap()
        prompt.typeText("Tell me what is due.")
        let find = app.buttons["Find sources"].firstMatch
        shoot("watch-typing")
        XCTAssertTrue(revealed(find, in: app), "No way to find sources")
        find.tap()
        let inbox = app.buttons.matching(NSPredicate(format: "label BEGINSWITH %@", "Inbox")).firstMatch
        XCTAssertTrue(inbox.waitForExistence(timeout: 5), "No sources found")
        inbox.tap()
        shoot("watch-new")
        app.buttons["watch.save"].firstMatch.tap()
        let invoices = app.buttons.matching(NSPredicate(format: "label BEGINSWITH %@", "Invoices")).firstMatch
        XCTAssertTrue(invoices.waitForExistence(timeout: 10), "The new watch isn't listed")

        app.buttons.matching(NSPredicate(format: "label BEGINSWITH %@", "Check-in emails")).firstMatch.tap()
        XCTAssertTrue(name.waitForExistence(timeout: 5))
        Thread.sleep(forTimeInterval: 0.6)
        shoot("watch-edit")
        let on = app.switches.matching(NSPredicate(format: "label BEGINSWITH %@", "On")).firstMatch
        XCTAssertTrue(revealed(on, in: app), "No switch to pause the watch")
        on.tap()
        XCTAssertTrue(wait(for: "value == '0'", on: on, timeout: 5), "The watch didn't pause")
        shoot("watch-edit-saved")
        goBack(in: app)
        let paused = app.buttons.matching(NSPredicate(format: "label BEGINSWITH %@ AND label CONTAINS %@", "Check-in emails", "Paused")).firstMatch
        XCTAssertTrue(paused.waitForExistence(timeout: 5), "The list doesn't say Paused")
        XCTAssertTrue(app.buttons["Add watch"].firstMatch.exists, "Looking at a watch left a draft behind")

        invoices.tap()
        let delete = app.buttons["Delete watch"].firstMatch
        XCTAssertTrue(revealed(delete, in: app), "No Delete watch")
        delete.tap()
        Thread.sleep(forTimeInterval: 0.6)
        app.buttons.matching(identifier: "Delete watch").allElementsBoundByIndex.last?.tap()
        XCTAssertTrue(wait(for: "exists == false", on: invoices, timeout: 10), "The deleted watch is still listed")
        app.terminate()
    }

    func testOpenWorkIsAddedAndMarkedDone() {
        let app = openScoutsPage("Open work")
        let receipts = app.buttons.matching(NSPredicate(format: "label BEGINSWITH %@", "Add up the Lisbon")).firstMatch
        XCTAssertTrue(receipts.waitForExistence(timeout: 10), "No open work")
        shoot("open-work")

        app.buttons["Add item"].firstMatch.tap()
        let title = app.descendants(matching: .any)["open-work.title"].firstMatch
        XCTAssertTrue(title.waitForExistence(timeout: 5), "No editor")
        title.tap()
        title.typeText("Renew the passport")
        shoot("open-work-new")
        app.buttons["open-work.save"].firstMatch.tap()
        let passport = app.buttons.matching(NSPredicate(format: "label BEGINSWITH %@", "Renew the passport")).firstMatch
        XCTAssertTrue(passport.waitForExistence(timeout: 10), "The new item isn't listed")

        receipts.tap()
        let done = app.buttons["Mark done"].firstMatch
        XCTAssertTrue(done.waitForExistence(timeout: 5), "No Mark done")
        Thread.sleep(forTimeInterval: 0.6)
        shoot("open-work-item")
        done.tap()
        XCTAssertTrue(app.buttons["Reopen"].firstMatch.waitForExistence(timeout: 5), "The item isn't done")
        XCTAssertTrue(app.buttons["Undo last change"].firstMatch.exists, "No undo")
        shoot("open-work-item-done")
        app.buttons["Undo last change"].firstMatch.tap()
        XCTAssertTrue(done.waitForExistence(timeout: 5), "Undo didn't put it back")
        goBack(in: app)
        XCTAssertTrue(receipts.waitForExistence(timeout: 5))
        app.terminate()
    }

    func testAFileIsOpenedChangedAndSaved() {
        let app = openScoutsChat()
        let more = app.buttons["More for Scout"].firstMatch
        XCTAssertTrue(more.waitForExistence(timeout: 15), "The chat has no menu")
        more.tap()
        let files = app.buttons["Files"].firstMatch
        XCTAssertTrue(files.waitForExistence(timeout: 5), "No Files")
        files.tap()
        let packing = app.buttons["Packing list.txt"].firstMatch
        XCTAssertTrue(packing.waitForExistence(timeout: 10), "No files listed")
        Thread.sleep(forTimeInterval: 0.6)
        shoot("files")

        packing.tap()
        let words = app.textViews["Contents of Packing list.txt"].firstMatch
        XCTAssertTrue(words.waitForExistence(timeout: 10), "The file didn't open")
        let save = app.buttons["Save"].firstMatch
        XCTAssertFalse(save.isEnabled, "Save with nothing changed")
        Thread.sleep(forTimeInterval: 0.6)
        shoot("file-edit")
        // XCUITest's own tap point for a full-page text view misses it; a finger anywhere on it doesn't.
        words.coordinate(withNormalizedOffset: CGVector(dx: 0.5, dy: 0.5)).tap()
        XCTAssertTrue(app.keyboards.firstMatch.waitForExistence(timeout: 5), "A tap doesn't start writing")
        words.typeText("Umbrella ")
        XCTAssertTrue(app.buttons["Cancel"].firstMatch.waitForExistence(timeout: 3), "A changed file has no Cancel")
        shoot("file-edit-changed")
        save.tap()
        XCTAssertTrue(wait(for: "exists == false", on: app.buttons["Cancel"].firstMatch, timeout: 5), "The change wasn't saved")
        goBack(in: app)

        XCTAssertTrue(packing.waitForExistence(timeout: 5))
        packing.tap()
        XCTAssertTrue(words.waitForExistence(timeout: 10))
        XCTAssertTrue((words.value as? String ?? "").contains("Umbrella"), "The file lost what was saved")
        app.terminate()
    }

    func testTheFirstBotStartsFromATemplateOrFromItsLook() {
        let app = launch(.one, arguments: ["-AidenDemoBotUX", "-AidenDemoNoBots"])
        XCTAssertTrue(app.staticTexts["Make your first Bot"].firstMatch.waitForExistence(timeout: 15), "No first-Bot page")
        Thread.sleep(forTimeInterval: 0.6)
        shoot("bots-first")

        let template = app.buttons["bot-template-meal-planner"].firstMatch
        XCTAssertTrue(revealed(template, in: app), "No template to start from")
        template.tap()
        let use = app.buttons["Use Template"].firstMatch
        XCTAssertTrue(use.waitForExistence(timeout: 5), "The template doesn't say how to use it")
        XCTAssertTrue(use.isHittable && use.isEnabled)
        Thread.sleep(forTimeInterval: 0.6)
        shoot("template")
        app.buttons["Close"].firstMatch.tap()

        let start = app.buttons.matching(NSPredicate(format: "label == %@", "New Bot")).firstMatch
        XCTAssertTrue(start.waitForExistence(timeout: 5))
        start.tap()
        let next = app.buttons["Continue"].firstMatch
        XCTAssertTrue(next.waitForExistence(timeout: 10), "New Bot didn't open")
        let drop = app.buttons["Drop, Mint"].firstMatch
        XCTAssertTrue(revealed(drop, above: next, in: app), "The looks can't be reached")
        drop.tap()
        XCTAssertTrue(drop.isSelected, "The tapped look isn't the chosen one")
        Thread.sleep(forTimeInterval: 0.6)
        shoot("newbot-look")
        next.tap()
        let name = app.textFields["Name your Bot"].firstMatch
        XCTAssertTrue(name.waitForExistence(timeout: 5))
        name.typeText("Meal Planner")
        Thread.sleep(forTimeInterval: 0.6)
        shoot("newbot-name")
        next.tap()
        let create = app.buttons["Create Bot"].firstMatch
        XCTAssertTrue(create.waitForExistence(timeout: 5), "One machine asks which machine")
        Thread.sleep(forTimeInterval: 0.6)
        shoot("newbot-can-use")
        app.buttons["Back"].firstMatch.tap()
        XCTAssertTrue(name.waitForExistence(timeout: 5))
        XCTAssertEqual(name.value as? String, "Meal Planner", "Going back lost the name")
        app.terminate()
    }

    func testTemplatesListOpensEachOne() {
        let app = launch(.one, arguments: ["-AidenDemoBotUX"])
        let templates = app.buttons["bots-templates"].firstMatch
        XCTAssertTrue(templates.waitForExistence(timeout: 15) && revealed(templates, in: app), "No way to the templates")
        templates.tap()
        let template = app.buttons["bot-template-meal-planner"].firstMatch
        XCTAssertTrue(template.waitForExistence(timeout: 5), "No templates listed")
        Thread.sleep(forTimeInterval: 0.6)
        shoot("templates")
        XCTAssertTrue(revealed(template, in: app))
        template.tap()
        XCTAssertTrue(app.buttons["Use Template"].firstMatch.waitForExistence(timeout: 5), "The template didn't open")
        goBack(in: app)
        XCTAssertTrue(template.waitForExistence(timeout: 5), "Back didn't return to the list")
        app.terminate()
    }

    // MARK: Helpers

    private func launch(_ scenario: AidenStateMatrix.Scenario, arguments: [String]) -> XCUIApplication {
        let app = AidenStateMatrix.launch(
            scenario: scenario,
            appearance: Self.look == "dark" ? .dark : .light,
            contentSize: Self.look == "large" ? .accessibilityExtraExtraExtraLarge : .large,
            theme: ["light", "dark", "large"].contains(Self.look) ? nil : Self.look,
            extraArguments: arguments
        )
        AidenStateMatrix.openArea("Bots", in: app)
        return app
    }

    private func openScoutsChat() -> XCUIApplication {
        let app = launch(.full, arguments: ["-AidenDemoBotWork", "-AidenDemoBotPause"])
        let bot = app.buttons.matching(NSPredicate(format: "label CONTAINS %@", "Scout")).firstMatch
        XCTAssertTrue(bot.waitForExistence(timeout: 15), "No Bot on the Bots tab")
        bot.tap()
        return app
    }

    private func openScoutsPage(_ page: String) -> XCUIApplication {
        let app = openScoutsChat()
        let header = app.buttons["Scout"].firstMatch
        XCTAssertTrue(header.waitForExistence(timeout: 15), "The chat has no header")
        header.tap()
        let row = app.buttons.matching(NSPredicate(format: "label BEGINSWITH %@", page)).firstMatch
        XCTAssertTrue(row.waitForExistence(timeout: 15), "No \(page) row")
        XCTAssertTrue(revealed(row, in: app), "\(page) can't be reached")
        row.tap()
        Thread.sleep(forTimeInterval: 1.2)
        return app
    }

    /// Scrolls until `element` can be tapped. `bar` is a button pinned over the page,
    /// which an element behind it still counts as hittable through.
    private func revealed(_ element: XCUIElement, above bar: XCUIElement? = nil, in app: XCUIApplication) -> Bool {
        let isClear: () -> Bool = {
            element.exists && element.isHittable && (bar.map { element.frame.midY < $0.frame.minY - 44 } ?? true)
        }
        for _ in 0..<14 {
            if isClear() { return true }
            // From above the keyboard, which takes a swipe that starts on it.
            let window = AidenStateMatrix.window(of: app)
            window.coordinate(withNormalizedOffset: CGVector(dx: 0.03, dy: 0.55))
                .press(forDuration: 0.05, thenDragTo: window.coordinate(withNormalizedOffset: CGVector(dx: 0.03, dy: 0.2)))
        }
        return isClear()
    }

    private func wait(for predicate: String, on element: XCUIElement, timeout: TimeInterval) -> Bool {
        let expectation = XCTNSPredicateExpectation(predicate: NSPredicate(format: predicate), object: element)
        return XCTWaiter.wait(for: [expectation], timeout: timeout) == .completed
    }

    private func goBack(in app: XCUIApplication) {
        let named = app.buttons["BackButton"].firstMatch
        let back = named.waitForExistence(timeout: 2) ? named : app.navigationBars.buttons.firstMatch
        if back.waitForExistence(timeout: 5) { back.tap() }
    }

    private func shoot(_ name: String) {
        let shot = XCUIScreen.main.screenshot()
        let attachment = XCTAttachment(screenshot: shot)
        attachment.name = name
        attachment.lifetime = .keepAlways
        add(attachment)
        if let folder = ProcessInfo.processInfo.environment["AIDEN_SCREENSHOT_DIR"], !folder.isEmpty {
            try? shot.pngRepresentation.write(to: URL(fileURLWithPath: folder).appendingPathComponent("\(name)-\(Self.look).png"))
        }
    }
}
