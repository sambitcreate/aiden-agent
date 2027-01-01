import XCTest

/// A Bot's profile, pushed from its chat on the `full` demo machine with
/// `-AidenDemoBotPause`: one tap to chat or pause, routines that switch where
/// they are, memory and what the Bot can use at a glance, and editing behind
/// ••• → Edit Bot.
final class AidenBotProfileUITests: XCTestCase {
    override func setUp() {
        continueAfterFailure = false
    }

    func testTheProfilePausesSwitchesRoutinesInPlaceAndEditsBehindMore() {
        let app = openScoutsProfile(.light)

        XCTAssertTrue(app.buttons["Chat"].firstMatch.exists, "No Chat tile")
        XCTAssertTrue(app.staticTexts["Memory"].firstMatch.exists, "No Memory row")
        XCTAssertTrue(revealed(app.staticTexts["Can use"].firstMatch, in: app), "No Can use card")

        // Pause shows at once, before the Mac's answer, and then stays.
        app.swipeDown()
        let pause = app.buttons["Pause"].firstMatch
        XCTAssertTrue(pause.waitForExistence(timeout: 10), "No Pause tile")
        pause.tap()
        XCTAssertTrue(app.buttons["Resume"].firstMatch.waitForExistence(timeout: 2), "Pause did not turn into Resume")
        XCTAssertTrue(paused(in: app).exists, "The header does not say Paused")
        Thread.sleep(forTimeInterval: 1.5)
        XCTAssertTrue(app.buttons["Resume"].firstMatch.exists, "The Mac's answer undid the pause")
        app.buttons["Resume"].firstMatch.tap()
        XCTAssertTrue(app.buttons["Pause"].firstMatch.waitForExistence(timeout: 2), "Resume did not turn back into Pause")

        // A routine switches where it is, and stays switched.
        let routine = app.switches.matching(NSPredicate(format: "label CONTAINS %@", "Weekly review")).firstMatch
        XCTAssertTrue(revealed(routine, in: app), "No Weekly review routine")
        XCTAssertEqual(routine.value as? String, "0", "Weekly review should start off")
        routine.tap()
        XCTAssertTrue(wait(for: "value == '1'", on: routine, timeout: 3), "The routine did not switch on")
        Thread.sleep(forTimeInterval: 1.5)
        XCTAssertEqual(routine.value as? String, "1", "The Mac's answer switched the routine back")

        // Editing the Bot is behind •••.
        app.swipeDown()
        app.buttons["More"].firstMatch.tap()
        let edit = app.buttons["Edit Bot"].firstMatch
        XCTAssertTrue(edit.waitForExistence(timeout: 5), "No Edit Bot in •••")
        edit.tap()
        XCTAssertTrue(app.textFields["Name"].firstMatch.waitForExistence(timeout: 5), "Edit Bot has no name field")
        goBack(in: app)

        // Chat goes back to the conversation the profile came from.
        let chat = app.buttons["Chat"].firstMatch
        XCTAssertTrue(chat.waitForExistence(timeout: 5), "The profile did not come back")
        chat.tap()
        XCTAssertTrue(wait(for: "exists == false", on: app.buttons["Chat"].firstMatch, timeout: 3), "Chat left the profile open")
        app.terminate()
    }

    func testARenameInEditBotReachesTheMacAndTheHeader() {
        let app = openScoutsProfile(.light)
        app.buttons["More"].firstMatch.tap()
        let edit = app.buttons["Edit Bot"].firstMatch
        XCTAssertTrue(edit.waitForExistence(timeout: 5), "No Edit Bot in •••")
        edit.tap()

        // Done on the keyboard saves the name.
        let name = app.textFields["Name"].firstMatch
        XCTAssertTrue(name.waitForExistence(timeout: 5), "Edit Bot has no name field")
        replaceText(in: name, with: "Ranger")
        name.typeText("\n")

        // Back with the keyboard still up saves the subtitle.
        let subtitle = app.textFields["Subtitle"].firstMatch
        replaceText(in: subtitle, with: "Keeps the trail notes")
        goBack(in: app)

        XCTAssertTrue(app.buttons["Chat"].firstMatch.waitForExistence(timeout: 5), "The profile did not come back")
        XCTAssertTrue(headerNamed("Ranger", in: app).waitForExistence(timeout: 5), "The header kept the old name")

        // A fresh read of the Mac keeps both, so they were saved there.
        app.swipeDown()
        Thread.sleep(forTimeInterval: 1.5)
        XCTAssertTrue(headerNamed("Ranger", in: app).exists, "The Mac did not keep the new name")
        app.buttons["More"].firstMatch.tap()
        app.buttons["Edit Bot"].firstMatch.tap()
        XCTAssertTrue(subtitle.waitForExistence(timeout: 5))
        XCTAssertEqual(subtitle.value as? String, "Keeps the trail notes", "The Mac did not keep the new subtitle")
        app.terminate()
    }

    /// Coming back from the list of models starts the page's task again, which
    /// must leave what was just picked alone.
    func testAPickedModelIsStillThereToSaveAfterItsListCloses() {
        let app = AidenStateMatrix.launch(scenario: .full, appearance: .light, extraArguments: ["-AidenDemoBotPause"])
        AidenStateMatrix.openArea("Bots", in: app)
        let scout = app.buttons.matching(NSPredicate(format: "label BEGINSWITH %@", "Scout")).firstMatch
        XCTAssertTrue(scout.waitForExistence(timeout: 15), "No Scout on the Bots tab")
        scout.press(forDuration: 1.0)
        let advanced = app.buttons["Advanced"].firstMatch
        XCTAssertTrue(advanced.waitForExistence(timeout: 5), "No Advanced in the Bot's menu")
        advanced.tap()

        let model = app.buttons["Model"].firstMatch
        XCTAssertTrue(model.waitForExistence(timeout: 15), "No Model row")
        model.tap()
        let fast = app.buttons.matching(NSPredicate(format: "label BEGINSWITH %@", "Demo model Fast")).firstMatch
        XCTAssertTrue(fast.waitForExistence(timeout: 5), "No second model")
        fast.tap()

        XCTAssertTrue(model.waitForExistence(timeout: 5), "The list did not close")
        Thread.sleep(forTimeInterval: 2)
        XCTAssertEqual(model.value as? String, "Demo model Fast", "The pick was lost when the list closed")
        XCTAssertTrue(app.buttons["Save"].firstMatch.isEnabled, "Nothing is left to save")
        app.terminate()
    }

    func testCaptureTheProfileLight() { capture(.light) }
    func testCaptureTheProfileDark() { capture(.dark) }

    /// Revision 71 (`bot:memory-text`): the line between messages names what
    /// the Bot saved, and a tap opens what the Bot remembers.
    func testTheChatNamesWhatTheBotSavedAndOpensItsMemory() {
        let app = AidenStateMatrix.launch(scenario: .full, appearance: .light)
        AidenStateMatrix.openArea("Bots", in: app)
        let relay = app.buttons.matching(NSPredicate(format: "label BEGINSWITH %@", "Relay")).firstMatch
        XCTAssertTrue(relay.waitForExistence(timeout: 15), "No Relay on the Bots tab")
        relay.tap()

        let saved = app.descendants(matching: .any)["bot-memory-updated"].firstMatch
        XCTAssertTrue(saved.waitForExistence(timeout: 15), "No memory line in Relay's chat")
        XCTAssertTrue(saved.label.contains("No deploys after 5 PM"), saved.label)
        let attachment = XCTAttachment(screenshot: XCUIScreen.main.screenshot())
        attachment.name = "04-bot-chat-memory"
        attachment.lifetime = .keepAlways
        add(attachment)

        saved.tap()
        XCTAssertTrue(app.staticTexts["Memory"].firstMatch.waitForExistence(timeout: 10), "The line didn't open Memory")
    }

    // MARK: Helpers

    private func capture(_ appearance: AidenStateMatrix.Appearance) {
        let app = openScoutsProfile(appearance)
        XCTAssertTrue(app.staticTexts["Memory"].firstMatch.waitForExistence(timeout: 10))
        // Revision 71: the list said when Scout was last active, and the
        // profile pushed from its chat still says so.
        let active = app.staticTexts.matching(NSPredicate(format: "label CONTAINS %@", "Runs on Studio Mac · active ")).firstMatch
        XCTAssertTrue(active.waitForExistence(timeout: 10), "The header doesn't say when Scout was last active")
        shoot("profile-\(appearance.rawValue)")
        app.swipeUp()
        shoot("profile-\(appearance.rawValue)-lower")
        app.swipeDown()
        app.buttons["More"].firstMatch.tap()
        let edit = app.buttons["Edit Bot"].firstMatch
        XCTAssertTrue(edit.waitForExistence(timeout: 5))
        shoot("more-menu-\(appearance.rawValue)")
        edit.tap()
        XCTAssertTrue(app.textFields["Name"].firstMatch.waitForExistence(timeout: 5))
        shoot("edit-bot-\(appearance.rawValue)")
        app.terminate()
    }

    private func openScoutsProfile(_ appearance: AidenStateMatrix.Appearance) -> XCUIApplication {
        let app = AidenStateMatrix.launch(scenario: .full, appearance: appearance, extraArguments: ["-AidenDemoBotPause"])
        AidenStateMatrix.openArea("Bots", in: app)
        let bot = app.buttons.matching(NSPredicate(format: "label CONTAINS %@", "Scout")).firstMatch
        XCTAssertTrue(bot.waitForExistence(timeout: 15), "No Bot on the Bots tab")
        bot.tap()
        let header = app.buttons["Scout"].firstMatch
        XCTAssertTrue(header.waitForExistence(timeout: 15), "The chat has no header")
        header.tap()
        XCTAssertTrue(app.buttons["Chat"].firstMatch.waitForExistence(timeout: 15), "The profile did not open")
        return app
    }

    private func headerNamed(_ name: String, in app: XCUIApplication) -> XCUIElement {
        app.descendants(matching: .any).matching(NSPredicate(format: "label BEGINSWITH %@", name)).firstMatch
    }

    /// Clears a text field and types `text` into it.
    private func replaceText(in field: XCUIElement, with text: String) {
        // The text is centred, so a tap at the far end puts the caret after it.
        field.coordinate(withNormalizedOffset: CGVector(dx: 0.97, dy: 0.5)).tap()
        let current = field.value as? String ?? ""
        if !current.isEmpty {
            field.typeText(String(repeating: XCUIKeyboardKey.delete.rawValue, count: current.count))
        }
        field.typeText(text)
    }

    private func paused(in app: XCUIApplication) -> XCUIElement {
        app.staticTexts.matching(NSPredicate(format: "label BEGINSWITH %@", "Paused")).firstMatch
    }

    /// Scrolls down until the element is on screen.
    private func revealed(_ element: XCUIElement, in app: XCUIApplication) -> Bool {
        for _ in 0..<6 {
            if element.exists, element.isHittable { return true }
            app.swipeUp()
        }
        return element.exists && element.isHittable
    }

    private func wait(for predicate: String, on element: XCUIElement, timeout: TimeInterval) -> Bool {
        let expectation = XCTNSPredicateExpectation(predicate: NSPredicate(format: predicate), object: element)
        return XCTWaiter.wait(for: [expectation], timeout: timeout) == .completed
    }

    /// Attaches the screen. With TEST_RUNNER_AIDEN_SCREENSHOT_DIR set, the
    /// test also waits for the simulator to be photographed from outside:
    /// it leaves `<name>.ready` there and goes on once `<name>.done` shows.
    private func shoot(_ name: String) {
        let attachment = XCTAttachment(screenshot: XCUIScreen.main.screenshot())
        attachment.name = "11-\(name)"
        attachment.lifetime = .keepAlways
        add(attachment)
        guard let folder = ProcessInfo.processInfo.environment["AIDEN_SCREENSHOT_DIR"], !folder.isEmpty else { return }
        Thread.sleep(forTimeInterval: 0.6)
        let base = URL(fileURLWithPath: folder).appendingPathComponent("11-\(name)")
        let done = base.appendingPathExtension("done")
        // A marker left by an earlier run would end the wait before the shot.
        try? FileManager.default.removeItem(at: done)
        try? Data().write(to: base.appendingPathExtension("ready"))
        let deadline = Date().addingTimeInterval(20)
        while !FileManager.default.fileExists(atPath: done.path), Date() < deadline {
            Thread.sleep(forTimeInterval: 0.25)
        }
    }

    private func goBack(in app: XCUIApplication) {
        let named = app.buttons["BackButton"].firstMatch
        let back = named.waitForExistence(timeout: 2) ? named : app.navigationBars.buttons.firstMatch
        if back.waitForExistence(timeout: 5) { back.tap() }
    }
}
