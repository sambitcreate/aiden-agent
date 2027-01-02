import XCTest

/// Contract revision 70 on a phone (`-AidenDemoAgentSlider`): the composer's
/// slider chip opens the Agent Slider, a stop moves the chat, and the turn
/// runs on that stop's model and level, and so does a plain follow-up. The
/// demo Mac's reply names the stop whose model and level the turn asked for.
/// A new chat stays on the stop it started on.
final class AidenAgentSliderUITests: XCTestCase {
    override func setUp() {
        continueAfterFailure = false
    }

    func testAStopChosenOnTheSliderIsTheModelTheTurnRunsOn() {
        // An earlier run's model picks are remembered on the phone; a string
        // reads as "nothing saved", so each run starts from the Mac's choice.
        let app = AidenStateMatrix.launch(
            scenario: .busy,
            extraArguments: ["-AidenDemoAgentSlider", "-aiden.model-preference.v1", "reset"]
        )
        openIdleChat(in: app)

        // The chat is on its own stop, here the home stop. A copy cached on an
        // earlier launch can show first, so wait for the Mac's chat.
        let chip = app.buttons["aiden.composer.agentSlider"].firstMatch
        XCTAssertTrue(chip.waitForExistence(timeout: 10), "The composer has no Agent Slider")
        let deadline = Date().addingTimeInterval(10)
        while !value(of: chip).contains("Balanced"), Date() < deadline {
            RunLoop.current.run(until: Date().addingTimeInterval(0.25))
        }
        XCTAssertTrue(value(of: chip).contains("Balanced"), "The chip read \(value(of: chip))")
        shoot("composer-home")

        chip.tap()
        let deep = app.buttons["aiden.agentSlider.stop.stop_deep"].firstMatch
        XCTAssertTrue(deep.waitForExistence(timeout: 5), "The sheet has no Deep stop")
        let research = app.buttons["aiden.agentSlider.stop.stop_research"].firstMatch
        XCTAssertFalse(research.isEnabled, "A stop on a provider the Mac isn't signed in to can be chosen")
        shoot("sheet-home")

        deep.tap()
        XCTAssertTrue(app.buttons["aiden.agentSlider.reset"].firstMatch.isEnabled, "Off home, Reset to home is off")
        shoot("sheet-deep")
        app.buttons["aiden.agentSlider.done"].firstMatch.tap()
        XCTAssertTrue(deep.waitForNonExistence(timeout: 5), "Done left the sheet up")
        XCTAssertTrue(value(of: chip).contains("Deep"), "The chip read \(value(of: chip))")

        let composer = app.descendants(matching: .any).matching(
            NSPredicate(
                format: "elementType == %d OR elementType == %d",
                XCUIElement.ElementType.textField.rawValue,
                XCUIElement.ElementType.textView.rawValue
            )
        ).firstMatch
        XCTAssertTrue(composer.waitForExistence(timeout: 5), "No composer")
        composer.tap()
        composer.typeText("Think harder about this.")
        app.buttons["Send message"].firstMatch.tap()

        let reply = app.staticTexts["Answered on the Deep stop."].firstMatch
        XCTAssertTrue(reply.waitForExistence(timeout: 15), "The turn didn't run on Deep's model and level")
        XCTAssertTrue(value(of: chip).contains("Deep"), "After the turn the chip read \(value(of: chip))")
        shoot("chat-answered-on-deep")

        // The pick asked the Mac to keep Deep's level as the chat's own, so a
        // plain follow-up still runs there.
        composer.tap()
        composer.typeText("And once more.")
        app.buttons["Send message"].firstMatch.tap()
        let replies = app.staticTexts.matching(NSPredicate(format: "label == %@", "Answered on the Deep stop."))
        let followUp = XCTNSPredicateExpectation(predicate: NSPredicate(format: "count >= 2"), object: replies)
        XCTAssertEqual(XCTWaiter.wait(for: [followUp], timeout: 15), .completed, "The follow-up left Deep's level")
        XCTAssertTrue(value(of: chip).contains("Deep"), "After the follow-up the chip read \(value(of: chip))")
        app.terminate()
    }

    /// A new chat's first send, with nothing picked: the Mac stores no level
    /// when it makes a chat, so the send asks it to keep the stop the chat
    /// started on, and a plain follow-up still runs there.
    func testANewChatStaysOnTheStopItStartedOn() {
        let app = AidenStateMatrix.launch(
            scenario: .busy,
            extraArguments: ["-AidenDemoAgentSlider", "-aiden.model-preference.v1", "reset"]
        )
        AidenStateMatrix.newChatButton(in: app, testCase: self).tap()
        // The sheet names the stop a new chat starts on.
        let agent = app.descendants(matching: .any)["newchat.agent"].firstMatch
        XCTAssertTrue(agent.waitForExistence(timeout: 10), "New chat doesn't show the agent")
        XCTAssertTrue(agent.label.contains("Balanced"), "The agent chip read \(agent.label)")
        AidenStateMatrix.startNewChat(inWorkspace: "Aiden Agent", in: app)
        // At a wide size the list column is the sidebar, so hide it only
        // once the chat is open.
        hideOverlaySidebar(in: app)

        // Nothing saved on the phone, so it starts on the Mac's model and level.
        let chip = app.buttons["aiden.composer.agentSlider"].firstMatch
        XCTAssertTrue(chip.waitForExistence(timeout: 10), "The new chat has no Agent Slider")
        XCTAssertTrue(value(of: chip).contains("Balanced"), "The chip read \(value(of: chip))")
        shoot("new-chat")

        let composer = app.descendants(matching: .any).matching(
            NSPredicate(
                format: "elementType == %d OR elementType == %d",
                XCUIElement.ElementType.textField.rawValue,
                XCUIElement.ElementType.textView.rawValue
            )
        ).firstMatch
        XCTAssertTrue(composer.waitForExistence(timeout: 5), "No composer")
        composer.tap()
        composer.typeText("Start here.")
        app.buttons["Send message"].firstMatch.tap()
        let replies = app.staticTexts.matching(NSPredicate(format: "label == %@", "Answered on the Balanced stop."))
        XCTAssertTrue(replies.firstMatch.waitForExistence(timeout: 15), "The first turn didn't run on Balanced")
        XCTAssertTrue(value(of: chip).contains("Balanced"), "After the first turn the chip read \(value(of: chip))")

        composer.tap()
        composer.typeText("And again.")
        app.buttons["Send message"].firstMatch.tap()
        let followUp = XCTNSPredicateExpectation(predicate: NSPredicate(format: "count >= 2"), object: replies)
        XCTAssertEqual(
            XCTWaiter.wait(for: [followUp], timeout: 15), .completed, "The follow-up left the new chat's stop")
        XCTAssertTrue(value(of: chip).contains("Balanced"), "After the follow-up the chip read \(value(of: chip))")
        shoot("new-chat-answered")
        app.terminate()
    }

    /// Other models lists every model the Mac offers. A model there opens its
    /// levels, a level puts the chat on both, and the turn runs on them.
    func testOtherModelsPutsTheChatOnAModelAndLevelOffTheSlider() {
        let app = AidenStateMatrix.launch(
            scenario: .busy,
            extraArguments: ["-AidenDemoAgentSlider", "-aiden.model-preference.v1", "reset"]
        )
        openIdleChat(in: app)
        let chip = app.buttons["aiden.composer.agentSlider"].firstMatch
        XCTAssertTrue(chip.waitForExistence(timeout: 10), "The composer has no Agent Slider")
        chip.tap()
        let other = app.buttons["aiden.agentSlider.otherModels"].firstMatch
        XCTAssertTrue(other.waitForExistence(timeout: 5), "The sheet has no Other models")
        other.tap()

        let large = app.buttons["aiden.modelPicker.model.demo-large"].firstMatch
        let small = app.buttons["aiden.modelPicker.model.demo-small"].firstMatch
        XCTAssertTrue(large.waitForExistence(timeout: 5), "Other models has no Demo Large")
        XCTAssertTrue(small.exists, "Other models has no Demo Small")
        shoot("other-models")
        let search = app.searchFields["Search models"].firstMatch
        // A folded iPhone Duo keeps search behind a button in its side rail.
        let searchButton = app.buttons["Search"].firstMatch
        // Wait for whichever this layout has, so a slow field isn't taken for a missing one.
        let deadline = Date().addingTimeInterval(10)
        while !search.isHittable, !searchButton.isHittable, Date() < deadline {
            RunLoop.current.run(until: Date().addingTimeInterval(0.1))
        }
        if !search.isHittable, searchButton.isHittable {
            searchButton.tap()
        }
        XCTAssertTrue(search.wait(for: \.isHittable, toEqual: true, timeout: 5), "Other models can't be searched")
        search.tap()
        search.typeText("large")
        XCTAssertTrue(small.waitForNonExistence(timeout: 5), "The search kept a model it doesn't match")

        large.tap()
        let low = app.buttons["aiden.modelPicker.level.low"].firstMatch
        XCTAssertTrue(low.waitForExistence(timeout: 5), "Demo Large has no levels")
        shoot("other-models-levels")
        low.tap()
        XCTAssertTrue(low.waitForNonExistence(timeout: 5), "Choosing a level left the models up")
        app.buttons["aiden.agentSlider.done"].firstMatch.tap()
        XCTAssertTrue(other.waitForNonExistence(timeout: 5), "Done left the sheet up")
        XCTAssertTrue(value(of: chip).contains("Demo Large"), "The chip read \(value(of: chip))")
        app.terminate()
    }

    /// Without a slider the composer's own chip opens the same models.
    func testTheComposersModelChipOpensTheModels() {
        let app = AidenStateMatrix.launch(scenario: .busy, extraArguments: ["-aiden.model-preference.v1", "reset"])
        openIdleChat(in: app)
        let chip = app.buttons["aiden.composer.model"].firstMatch
        XCTAssertTrue(chip.waitForExistence(timeout: 10), "The composer has no model chip")
        chip.tap()
        let sonnet = app.buttons["aiden.modelPicker.model.claude-sonnet-4-5"].firstMatch
        XCTAssertTrue(sonnet.waitForExistence(timeout: 5), "The chip didn't open the models")
        shoot("composer-models")
        sonnet.tap()
        let high = app.buttons["aiden.modelPicker.level.high"].firstMatch
        XCTAssertTrue(high.waitForExistence(timeout: 5), "The model has no levels")
        high.tap()
        XCTAssertTrue(high.waitForNonExistence(timeout: 5), "Choosing a level left the models up")
        XCTAssertTrue(value(of: chip).contains("High"), "The chip read \(value(of: chip))")
        app.terminate()
    }

    private func openIdleChat(in app: XCUIApplication) {
        AidenStateMatrix.openArea("Inbox", in: app)
        let chat = app.buttons.matching(NSPredicate(format: "label BEGINSWITH %@", "Draft release notes")).firstMatch
        XCTAssertTrue(chat.waitForExistence(timeout: 15), "No idle chat in the Inbox")
        hideOverlaySidebar(in: app)
        chat.tap()
    }

    private func value(of element: XCUIElement) -> String {
        element.value as? String ?? ""
    }

    /// Run with TEST_RUNNER_AIDEN_SCREENSHOT_DIR=<folder> to also get the PNGs on disk.
    private func shoot(_ name: String) {
        let full = "agent-slider-\(name)"
        AidenStateMatrix.capture(full, in: self)
        if let folder = ProcessInfo.processInfo.environment["AIDEN_SCREENSHOT_DIR"], !folder.isEmpty {
            let url = URL(fileURLWithPath: folder).appendingPathComponent("\(full).png")
            try? XCUIScreen.main.screenshot().pngRepresentation.write(to: url)
        }
    }

    /// The tab view's own sidebar, which sits over the page in a narrow window
    /// and takes the next touch.
    private func hideOverlaySidebar(in app: XCUIApplication) {
        let toggle = app.buttons["ToggleSidebar"].firstMatch
        guard toggle.exists, toggle.label == "Hide Sidebar" else { return }
        toggle.tap()
        let shown = XCTNSPredicateExpectation(
            predicate: NSPredicate(format: "label != %@", "Hide Sidebar"),
            object: toggle
        )
        XCTAssertEqual(XCTWaiter.wait(for: [shown], timeout: 5), .completed, "The sidebar stayed over the page")
    }
}
