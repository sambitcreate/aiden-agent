import XCTest

/// Meet your Bot (06), Bot memory (25) and Delete Bot (26) on the full demo:
/// two Macs, so the hatch asks where the Bot lives, Bots with memory, and
/// deletes the demo Mac accepts, from the Bots list and from a Bot's chat.
final class AidenBotLifecycleUITests: XCTestCase {
    override func setUp() {
        continueAfterFailure = false
    }

    func testMeetYourBotMemoryAndDeleteLight() { walk(.light) }
    func testMeetYourBotMemoryAndDeleteDark() { walk(.dark) }

    private func walk(_ appearance: AidenStateMatrix.Appearance) {
        func shoot(_ name: String) {
            let full = "\(name)-\(appearance.rawValue)"
            AidenStateMatrix.capture(full, in: self)
            // Run with TEST_RUNNER_AIDEN_SCREENSHOT_DIR=<folder> to also get the PNGs on disk.
            if let folder = ProcessInfo.processInfo.environment["AIDEN_SCREENSHOT_DIR"], !folder.isEmpty {
                let url = URL(fileURLWithPath: folder).appendingPathComponent("\(full).png")
                try? XCUIScreen.main.screenshot().pngRepresentation.write(to: url)
            }
        }

        // Both Macs offer Bot templates, so New Bot opens on the hatch.
        let app = AidenStateMatrix.launch(scenario: .full, appearance: appearance, extraArguments: ["-AidenDemoBotUX"])
        AidenStateMatrix.openArea("Bots", in: app)

        // 06: the look, then the name, the computer and what it can use.
        let newBot = app.navigationBars.buttons["New Bot"].firstMatch
        XCTAssertTrue(newBot.waitForExistence(timeout: 15), "No New Bot")
        newBot.tap()
        let create = app.buttons["New Bot"].firstMatch
        if create.waitForExistence(timeout: 3), !app.staticTexts["Meet your Bot"].exists { create.tap() }
        XCTAssertTrue(
            app.staticTexts["Meet your Bot"].firstMatch.waitForExistence(timeout: 10),
            "New Bot does not open on Meet your Bot")
        shoot("06-meet-your-bot")
        let next = app.buttons["Continue"].firstMatch
        XCTAssertFalse(app.buttons["Back"].exists, "the first card has nothing to go back to")
        next.tap()
        let field = app.textFields["Name your Bot"].firstMatch
        XCTAssertTrue(field.waitForExistence(timeout: 10), "The name card did not follow the look")
        XCTAssertFalse(next.isEnabled, "Continue waits for a name")
        field.typeText("Meal Planner")
        XCTAssertTrue(next.isEnabled)
        shoot("06-meet-your-bot-name")
        next.tap()
        XCTAssertTrue(
            app.staticTexts["Where it lives"].firstMatch.waitForExistence(timeout: 10), "Two Macs, but no computer card"
        )
        shoot("06-meet-your-bot-computer")
        next.tap()
        XCTAssertTrue(
            app.staticTexts["What it can use"].firstMatch.waitForExistence(timeout: 10), "No card for what it can use")
        XCTAssertTrue(
            app.buttons["Create Bot"].firstMatch.waitForExistence(timeout: 10), "The last card does not create")
        shoot("06-meet-your-bot-can-use")
        app.buttons["Back"].firstMatch.tap()
        XCTAssertTrue(
            app.staticTexts["Where it lives"].firstMatch.waitForExistence(timeout: 5),
            "Back did not return to the computer")
        app.buttons["Close"].firstMatch.tap()
        XCTAssertTrue(newBot.waitForExistence(timeout: 10), "Close did not return to the Bots list")

        // 25: what the Bot knows, from its row's menu.
        let scout = app.buttons.matching(NSPredicate(format: "label CONTAINS %@", "Scout")).firstMatch
        XCTAssertTrue(scout.waitForExistence(timeout: 15), "No Scout on the Bots tab")
        scout.press(forDuration: 1.0)
        let memory = app.buttons["Memory"].firstMatch
        XCTAssertTrue(memory.waitForExistence(timeout: 5), "No Memory in the Bot's menu")
        memory.tap()
        XCTAssertTrue(app.buttons["Forget all"].firstMatch.waitForExistence(timeout: 15), "Memory did not load")
        shoot("25-bot-memory")
        app.buttons["Forget all"].firstMatch.tap()
        XCTAssertTrue(app.buttons["Cancel"].firstMatch.waitForExistence(timeout: 5), "Forget all does not ask first")
        shoot("25-bot-memory-erase")
        let cancel = app.buttons["Cancel"].firstMatch
        cancel.tap()
        expectation(for: NSPredicate(format: "exists == false"), evaluatedWith: cancel)
        waitForExpectations(timeout: 5)
        // Pull the sheet down by its title, once the card's cover has gone.
        let title = app.staticTexts["Memory"].firstMatch
        title.coordinate(withNormalizedOffset: CGVector(dx: 0.5, dy: 0.5))
            .press(forDuration: 0.05, thenDragTo: app.coordinate(withNormalizedOffset: CGVector(dx: 0.5, dy: 0.98)))
        expectation(for: NSPredicate(format: "hittable == true"), evaluatedWith: newBot)
        waitForExpectations(timeout: 10)

        // 26: the confirm card, then the row goes at once.
        let relay = app.buttons.matching(NSPredicate(format: "label CONTAINS %@", "Relay")).firstMatch
        XCTAssertTrue(relay.waitForExistence(timeout: 10), "No Relay on the Bots tab")
        relay.press(forDuration: 1.0)
        let delete = app.buttons["Delete"].firstMatch
        XCTAssertTrue(delete.waitForExistence(timeout: 5), "No Delete in the Bot's menu")
        delete.tap()
        let confirm = app.buttons["Delete Bot"].firstMatch
        XCTAssertTrue(confirm.waitForExistence(timeout: 5), "No confirm card")
        XCTAssertTrue(app.staticTexts["Delete Relay?"].firstMatch.exists, "The card does not name the Bot")
        XCTAssertFalse(newBot.isHittable, "The bars stay tappable under the card")
        shoot("26-delete-bot")
        confirm.tap()
        let gone = NSPredicate(format: "exists == false")
        expectation(for: gone, evaluatedWith: relay)
        waitForExpectations(timeout: 5)
        XCTAssertTrue(scout.exists, "Only the deleted Bot leaves")
        XCTAssertTrue(newBot.isHittable, "The card's cover stayed up after the delete")
        shoot("26-delete-bot-after")

        // 26 from the Bot's own chat: the chat closes at once onto a list without it.
        // The Laptop has a Scout too, so the list should keep one Scout, not none.
        let scouts = app.buttons.matching(NSPredicate(format: "label CONTAINS %@", "Scout"))
        let scoutsBefore = scouts.count
        scout.tap()
        let more = app.buttons["More for Scout"].firstMatch
        XCTAssertTrue(more.waitForExistence(timeout: 15), "Scout's chat did not open")
        more.tap()
        let deleteFromChat = app.buttons["Delete"].firstMatch
        XCTAssertTrue(deleteFromChat.waitForExistence(timeout: 5), "No Delete in the chat's sheet")
        deleteFromChat.tap()
        XCTAssertTrue(confirm.waitForExistence(timeout: 5), "No confirm card in the chat")
        XCTAssertTrue(app.staticTexts["Delete Scout?"].firstMatch.exists, "The chat's card does not name the Bot")
        XCTAssertFalse(more.isHittable, "The chat's bar stays tappable under the card")
        shoot("26-delete-bot-chat")
        confirm.tap()
        XCTAssertTrue(newBot.waitForExistence(timeout: 10), "The chat did not close onto the Bots list")
        expectation(for: NSPredicate(format: "count == %d", scoutsBefore - 1), evaluatedWith: scouts)
        waitForExpectations(timeout: 5)
        let hittable = NSPredicate(format: "hittable == true")
        expectation(for: hittable, evaluatedWith: newBot)
        waitForExpectations(timeout: 5)
    }
}
