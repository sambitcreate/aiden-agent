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
        let track = track(in: app)
        let usual = app.buttons["aiden.agentSlider.reset"].firstMatch
        XCTAssertTrue(usual.waitForExistence(timeout: 5), "The sheet has no way back to the usual stop")
        XCTAssertFalse(usual.isEnabled, "On the usual stop there is nothing to go back to")
        shoot("sheet-home")

        // A stop on a provider the Mac isn't signed in to says why and moves nothing.
        place(of: .research, on: track).tap()
        heading(in: app, reads: "Balanced", "Sign in to Other Provider on your computer")
        XCTAssertTrue(value(of: track).contains("Balanced"), "The track read \(value(of: track))")
        shoot("sheet-refused")

        place(of: .deep, on: track).tap()
        heading(in: app, reads: "Deep", "Demo Large")
        XCTAssertTrue(usual.wait(for: \.isEnabled, toEqual: true, timeout: 5), "Off the usual stop, the way back is off")
        shoot("sheet-deep")
        app.buttons["aiden.agentSlider.done"].firstMatch.tap()
        XCTAssertTrue(track.waitForNonExistence(timeout: 5), "Done left the sheet up")
        XCTAssertTrue(value(of: chip).contains("Deep"), "The chip read \(value(of: chip))")

        let composer = app.descendants(matching: .any).matching(NSPredicate(
            format: "elementType == %d OR elementType == %d",
            XCUIElement.ElementType.textField.rawValue,
            XCUIElement.ElementType.textView.rawValue
        )).firstMatch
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

    /// One drag moves the thumb and lands once. Nothing else on the sheet
    /// moves, whatever the words above the track say.
    func testDraggingTheThumbMovesTheChatAndNothingElseOnTheSheet() {
        let app = AidenStateMatrix.launch(
            scenario: .busy,
            extraArguments: ["-AidenDemoAgentSlider", "-aiden.model-preference.v1", "reset"]
        )
        openSlider(in: app)
        let track = track(in: app)
        let other = app.buttons["aiden.agentSlider.otherModels"].firstMatch
        let places = [track.frame, other.frame]

        drag(from: .balanced, to: .deep, on: track)
        heading(in: app, reads: "Deep", "Demo Large")
        XCTAssertTrue(value(of: track).contains("Deep"), "The track read \(value(of: track))")
        XCTAssertEqual([track.frame, other.frame], places, "The sheet moved with the thumb")

        // Research can't run, and nothing after it can, so the thumb comes back.
        drag(from: .deep, to: .research, on: track)
        heading(in: app, reads: "Deep", "Research: Sign in to Other Provider on your computer")
        XCTAssertTrue(value(of: track).contains("Deep"), "The track read \(value(of: track))")
        XCTAssertEqual([track.frame, other.frame], places, "The reason moved the sheet")
        // Then the line is the chat's model again.
        heading(in: app, reads: "Deep", "Demo Large")

        drag(from: .deep, to: .quick, on: track)
        heading(in: app, reads: "Quick", "Demo Small")

        let usual = app.buttons["aiden.agentSlider.reset"].firstMatch
        XCTAssertTrue(usual.label.contains("Balanced"), "The way back doesn't say where: \(usual.label)")
        usual.tap()
        heading(in: app, reads: "Balanced", "Demo Medium")
        XCTAssertTrue(usual.wait(for: \.isEnabled, toEqual: false, timeout: 5), "Back on the usual stop, the way back stayed on")
        XCTAssertTrue(track.exists, "Going back closed the sheet")
        XCTAssertEqual([track.frame, other.frame], places)
        app.terminate()
    }

    /// At the largest text the page scrolls, and nothing is wider than the phone.
    func testTheSheetFitsInTheDarkAndAtTheLargestText() {
        for (appearance, size) in [(.dark, .large), (.light, .accessibilityExtraExtraExtraLarge)] as [(AidenStateMatrix.Appearance, AidenStateMatrix.ContentSize)] {
            let app = AidenStateMatrix.launch(
                scenario: .busy,
                appearance: appearance,
                contentSize: size,
                extraArguments: ["-AidenDemoAgentSlider", "-aiden.model-preference.v1", "reset"]
            )
            openSlider(in: app)
            let window = app.windows.firstMatch.frame
            let usual = app.buttons["aiden.agentSlider.reset"].firstMatch
            XCTAssertTrue(track(in: app).isHittable)
            shoot("sheet-\(appearance.rawValue)-\(size == .large ? "default" : "largest")")
            for element in [track(in: app), app.buttons["aiden.agentSlider.otherModels"].firstMatch, usual] {
                XCTAssertGreaterThanOrEqual(element.frame.minX, window.minX)
                XCTAssertLessThanOrEqual(element.frame.maxX, window.maxX)
            }
            for _ in 0..<4 where !usual.isHittable { app.swipeUp() }
            XCTAssertTrue(usual.isHittable, "The last row can't be reached")
            shoot("sheet-\(appearance.rawValue)-\(size == .large ? "default" : "largest")-end")
            app.terminate()
        }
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
        // The sheet names the model a new chat starts on.
        let agent = app.buttons["home.composer.model"].firstMatch
        XCTAssertTrue(agent.waitForExistence(timeout: 10), "New chat doesn't show its model")
        AidenStateMatrix.startNewChat(inWorkspace: "Aiden Agent", in: app)
        // At a wide size the list column is the sidebar, so hide it only
        // once the chat is open.
        hideOverlaySidebar(in: app)

        // Nothing saved on the phone, so it starts on the Mac's model and level.
        let chip = app.buttons["aiden.composer.agentSlider"].firstMatch
        XCTAssertTrue(chip.waitForExistence(timeout: 10), "The new chat has no Agent Slider")
        XCTAssertTrue(value(of: chip).contains("Balanced"), "The chip read \(value(of: chip))")
        shoot("new-chat")

        let composer = app.descendants(matching: .any).matching(NSPredicate(
            format: "elementType == %d OR elementType == %d",
            XCUIElement.ElementType.textField.rawValue,
            XCUIElement.ElementType.textView.rawValue
        )).firstMatch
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
        XCTAssertEqual(XCTWaiter.wait(for: [followUp], timeout: 15), .completed, "The follow-up left the new chat's stop")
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

        let effort = app.buttons["aiden.modelPicker.effort.demo-large"].firstMatch
        XCTAssertTrue(effort.waitForExistence(timeout: 5), "Demo Large has no levels")
        effort.tap()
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
        let effort = app.buttons["aiden.modelPicker.effort.claude-sonnet-4-5"].firstMatch
        XCTAssertTrue(effort.waitForExistence(timeout: 5), "The model has no levels")
        effort.tap()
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
        // At the largest text the chat can start below the screen.
        for _ in 0..<5 where !chat.waitForExistence(timeout: 3) { app.swipeUp() }
        XCTAssertTrue(chat.waitForExistence(timeout: 3), "No idle chat in the Inbox")
        hideOverlaySidebar(in: app)
        chat.tap()
    }

    private func openSlider(in app: XCUIApplication) {
        openIdleChat(in: app)
        let chip = app.buttons["aiden.composer.agentSlider"].firstMatch
        XCTAssertTrue(chip.waitForExistence(timeout: 10), "The composer has no Agent Slider")
        let onUsual = XCTNSPredicateExpectation(predicate: NSPredicate(format: "value CONTAINS %@", "Balanced"), object: chip)
        XCTAssertEqual(XCTWaiter.wait(for: [onUsual], timeout: 10), .completed, "The chip read \(value(of: chip))")
        chip.tap()
        XCTAssertTrue(track(in: app).wait(for: \.isHittable, toEqual: true, timeout: 5), "The chip didn't open the slider")
        // Let the sheet come to rest, so a drag starts on the thumb.
        var last = CGRect.null
        let deadline = Date().addingTimeInterval(5)
        while track(in: app).frame != last, Date() < deadline {
            last = track(in: app).frame
            RunLoop.current.run(until: Date().addingTimeInterval(0.3))
        }
    }

    /// The demo slider's stops, in order.
    private enum Stop: Int { case quick, balanced, deep, research, spare }

    private func track(in app: XCUIApplication) -> XCUIElement {
        app.descendants(matching: .any)["aiden.agentSlider.track"].firstMatch
    }

    /// The middle of a stop: the first and last sit half a thumb from the ends.
    private func place(of stop: Stop, on track: XCUIElement) -> XCUICoordinate {
        let width = track.frame.width
        let x = 22 + (width - 44) * CGFloat(stop.rawValue) / 4
        return track.coordinate(withNormalizedOffset: CGVector(dx: x / width, dy: 0.5))
    }

    private func drag(from: Stop, to: Stop, on track: XCUIElement) {
        place(of: from, on: track).press(
            forDuration: 0.05, thenDragTo: place(of: to, on: track), withVelocity: .slow, thenHoldForDuration: 0.3
        )
    }

    private func heading(in app: XCUIApplication, reads name: String, _ line: String, file: StaticString = #filePath, at sourceLine: UInt = #line) {
        let heading = app.descendants(matching: .any)["aiden.agentSlider.heading"].firstMatch
        let reads = XCTNSPredicateExpectation(
            predicate: NSPredicate(format: "label CONTAINS %@ AND label CONTAINS %@", name, line), object: heading
        )
        XCTAssertEqual(
            XCTWaiter.wait(for: [reads], timeout: 6), .completed,
            "The sheet read \(heading.exists ? heading.label : "nothing")", file: file, line: sourceLine
        )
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
