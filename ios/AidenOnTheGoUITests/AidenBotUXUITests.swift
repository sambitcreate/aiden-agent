import XCTest

/// Contract revision 61 on a phone (`-AidenDemoBotUX`): the screens the Bot UX
/// simplification adds or changes, walked and captured in light and dark.
final class AidenBotUXUITests: XCTestCase {
    override func setUp() {
        continueAfterFailure = true
    }

    func testCaptureBotUXScreensLight() { walk(.light) }
    func testCaptureBotUXScreensDark() { walk(.dark) }

    /// Several machines under All: the active machine's templates show once,
    /// after every machine's Bots, on a row that names that machine.
    func testTemplatesShowOnceUnderAllOnTheBotsHome() {
        let app = AidenStateMatrix.launch(scenario: .four, appearance: .light, extraArguments: ["-AidenDemoBotUX"])
        AidenStateMatrix.openArea("Bots", in: app)
        XCTAssertTrue(app.buttons["All computers"].firstMatch.waitForExistence(timeout: 15), "No machine strip on the Bots tab")
        let templates = app.buttons.matching(identifier: "bots-templates")
        for _ in 0..<6 where !(templates.firstMatch.exists && templates.firstMatch.isHittable) { app.swipeUp() }
        XCTAssertTrue(templates.firstMatch.waitForExistence(timeout: 10), "No templates under All")
        XCTAssertEqual(templates.count, 1, "The templates show once, not under each machine")
        XCTAssertTrue(
            templates.firstMatch.label.hasPrefix("Start from a template on "), "It names the machine the templates come from"
        )
        AidenStateMatrix.capture("bots-all-templates", in: self)
        if let folder = ProcessInfo.processInfo.environment["AIDEN_SCREENSHOT_DIR"], !folder.isEmpty {
            let url = URL(fileURLWithPath: folder).appendingPathComponent("bots-all-templates.png")
            try? XCUIScreen.main.screenshot().pngRepresentation.write(to: url)
        }
        app.terminate()
    }

    /// The demo Mac can't make a Bot from a template. With several computers
    /// listed that has to be said too, not only on a list of one.
    func testATemplateThatFailsSaysSoWithSeveralComputersListed() {
        let app = AidenStateMatrix.launch(scenario: .four, appearance: .light, extraArguments: ["-AidenDemoBotUX"])
        AidenStateMatrix.openArea("Bots", in: app)
        XCTAssertTrue(app.buttons["All computers"].firstMatch.waitForExistence(timeout: 15), "No machine strip on the Bots tab")
        let templates = app.buttons["bots-templates"].firstMatch
        for _ in 0..<8 where !(templates.exists && templates.isHittable) { app.swipeUp() }
        XCTAssertTrue(templates.isHittable, "No templates under All")
        templates.tap()
        let template = app.buttons["bot-template-meal-planner"].firstMatch
        XCTAssertTrue(app.navigationBars["Templates"].waitForExistence(timeout: 5), "Templates did not open")
        for _ in 0..<4 where !(template.exists && template.isHittable) { app.swipeUp() }
        XCTAssertTrue(template.isHittable, "No template to use")
        template.tap()
        let use = app.buttons["Use Template"].firstMatch
        XCTAssertTrue(use.waitForExistence(timeout: 5), "The template doesn't say how to use it")
        AidenStateMatrix.keepScreenshot("template-light", in: self)
        use.tap()
        let said = app.descendants(matching: .any)
            .matching(NSPredicate(format: "label CONTAINS %@", "Meal Planner couldn’t be created")).firstMatch
        XCTAssertTrue(said.waitForExistence(timeout: 15), "Nothing says the Bot wasn’t made")
        app.terminate()
    }

    private func walk(_ appearance: AidenStateMatrix.Appearance) {
        func shoot(_ name: String) {
            AidenStateMatrix.keepScreenshot("phase6b-\(appearance.rawValue)-\(name)", in: self)
        }

        // The Bot's chat: the new cards and the typed approval card.
        var app = AidenStateMatrix.launch(scenario: .one, appearance: appearance, extraArguments: ["-AidenDemoBotUX"])
        AidenStateMatrix.openArea("Bots", in: app)
        let bot = app.buttons.matching(NSPredicate(format: "label CONTAINS %@", "Scout")).firstMatch
        XCTAssertTrue(bot.waitForExistence(timeout: 15), "No Bot on the Bots tab")
        bot.tap()
        let card = app.staticTexts["Review before Fetch web page → example.com"].firstMatch
        XCTAssertTrue(card.waitForExistence(timeout: 15), "The typed approval card did not show")
        // The transcript opens at its end: the typed card under the learning lines.
        shoot("bot-approval-card")
        // A slow drag that holds at its end, so the list moves by one card's height.
        let top = app.coordinate(withNormalizedOffset: CGVector(dx: 0.5, dy: 0.3))
        top.press(forDuration: 0.05, thenDragTo: app.coordinate(withNormalizedOffset: CGVector(dx: 0.5, dy: 0.75)),
                  withVelocity: .slow, thenHoldForDuration: 0.3)
        shoot("bot-cards-learning")
        app.swipeDown()
        app.swipeDown()
        shoot("bot-cards-settings-change")
        app.swipeUp()
        app.swipeUp()
        app.swipeUp()
        app.swipeUp()
        let allowOnce = app.buttons["Allow once"].firstMatch
        if allowOnce.waitForExistence(timeout: 5) {
            allowOnce.tap()
            XCTAssertTrue(app.staticTexts["Allowed once"].firstMatch.waitForExistence(timeout: 5), "No answered line")
            shoot("bot-approval-answered")
        }
        goBack(in: app)

        // Templates, and one-field New Bot.
        let templates = app.buttons["bots-templates"].firstMatch
        XCTAssertTrue(templates.waitForExistence(timeout: 10), "No templates after the Bots")
        templates.tap()
        XCTAssertTrue(app.navigationBars["Templates"].waitForExistence(timeout: 5), "Templates did not open")
        shoot("templates")
        app.navigationBars.buttons["Close"].firstMatch.tap()
        let newBot = app.navigationBars.buttons["New Bot"].firstMatch
        XCTAssertTrue(newBot.waitForExistence(timeout: 10), "No New Bot")
        newBot.tap()
        // Meet your Bot: the look first, then its name on the next card.
        XCTAssertTrue(app.staticTexts["Meet your Bot"].firstMatch.waitForExistence(timeout: 10), "New Bot does not open on Meet your Bot")
        shoot("meet-your-bot")
        app.buttons["Continue"].firstMatch.tap()
        XCTAssertTrue(app.textFields["Name your Bot"].firstMatch.waitForExistence(timeout: 10), "The name card did not follow the look")
        shoot("new-bot-one-field")
        app.buttons["Close"].firstMatch.tap()

        // Edit: what it can use, one tool turned off, one messaging switch,
        // and no per-Bot chat activity page.
        bot.press(forDuration: 1.0)
        let edit = app.buttons["Edit"].firstMatch
        XCTAssertTrue(edit.waitForExistence(timeout: 5), "No Edit in the Bot's menu")
        edit.tap()
        let canUse = app.buttons.matching(NSPredicate(format: "label BEGINSWITH %@", "What it can use")).firstMatch
        XCTAssertTrue(canUse.waitForExistence(timeout: 15), "Edit did not open")
        shoot("bot-edit")
        XCTAssertFalse(
            app.buttons.matching(NSPredicate(format: "label BEGINSWITH %@", "Status line")).firstMatch.exists,
            "The phone's own setting replaced the Bot's status line"
        )
        canUse.tap()
        let turnOff = app.buttons["Turn off a tool"].firstMatch
        XCTAssertTrue(turnOff.waitForExistence(timeout: 15), "No Turn off a tool")
        XCTAssertTrue(app.switches["Can message other Bots"].firstMatch.exists, "No messaging switch")
        shoot("bot-can-use")
        turnOff.tap()
        let mail = app.buttons["Mail"].firstMatch
        XCTAssertTrue(mail.waitForExistence(timeout: 5), "No tools to turn off")
        shoot("bot-turn-off-a-tool")
        mail.tap()
        // Everything else stays on, now picked one by one.
        let mailSwitch = app.switches["Mail"].firstMatch
        XCTAssertTrue(mailSwitch.waitForExistence(timeout: 5), "It did not come back to what was picked")
        XCTAssertEqual(mailSwitch.value as? String, "0", "Mail is still on")
        XCTAssertEqual(app.switches["Calendar"].firstMatch.value as? String, "1", "Another tool went off with it")
        XCTAssertTrue(app.buttons["Save"].firstMatch.isEnabled, "Nothing to save")
        shoot("bot-can-use-picked")
        app.terminate()

        // Settings: Approvals and Show tool activity.
        app = AidenStateMatrix.launch(scenario: .one, appearance: appearance, extraArguments: ["-AidenDemoBotUX"])
        AidenStateMatrix.openArea("Inbox", in: app)
        XCTAssertTrue(AidenStateMatrix.openDrawer(in: app), "The drawer did not open")
        app.buttons["Settings"].firstMatch.tap()
        XCTAssertTrue(app.navigationBars["Settings"].waitForExistence(timeout: 10))
        let approvals = app.buttons["Approvals"].firstMatch
        XCTAssertTrue(approvals.waitForExistence(timeout: 10), "No Approvals in Settings")
        app.swipeUp()
        shoot("app-settings")
        app.swipeDown()
        if !approvals.isHittable { app.swipeUp() }
        approvals.tap()
        XCTAssertTrue(app.staticTexts["When Aiden asks"].firstMatch.waitForExistence(timeout: 10), "Approvals did not open")
        XCTAssertTrue(app.buttons["Send email"].firstMatch.waitForExistence(timeout: 10), "No rules")
        shoot("approvals-mode")
        app.swipeUp()
        shoot("approvals-rules")
        let add = app.buttons["Add a rule"].firstMatch
        for _ in 0..<4 where !(add.exists && add.isHittable) { app.swipeUp() }
        add.tap()
        let calendar = app.buttons.matching(NSPredicate(format: "label BEGINSWITH %@", "Calendar")).firstMatch
        XCTAssertTrue(calendar.waitForExistence(timeout: 10), "No picker")
        calendar.tap()
        XCTAssertTrue(calendar.isSelected, "The picked app isn't marked as picked")
        XCTAssertTrue(app.buttons["Block"].firstMatch.waitForExistence(timeout: 5), "Picking an app doesn't ask what happens")
        shoot("approvals-add-rule")
        app.terminate()

        // A chat's run approval as the Mac's card.
        app = AidenStateMatrix.launch(
            scenario: .one, appearance: appearance,
            extraArguments: ["-AidenDemoBotUX", "-AidenDemoLateChatApproval"]
        )
        AidenStateMatrix.openArea("Inbox", in: app)
        let chat = app.buttons.matching(NSPredicate(format: "label BEGINSWITH %@", "Fix the flaky upload test")).firstMatch
        if chat.waitForExistence(timeout: 10) {
            chat.tap()
            if app.staticTexts["Run on your Mac?"].firstMatch.waitForExistence(timeout: 20) {
                shoot("chat-approval-card")
                // Revision 69: the card opens on plain words and flips to the command.
                let flip = app.buttons["aiden.approval-flip"].firstMatch
                if flip.waitForExistence(timeout: 5) {
                    XCTAssertTrue(app.staticTexts["What it will do"].firstMatch.exists, "The card did not open on its words")
                    flip.tap()
                    XCTAssertTrue(app.staticTexts["Command"].firstMatch.waitForExistence(timeout: 5), "No command side")
                    shoot("chat-approval-command")
                }
                let deny = app.buttons["Deny"].firstMatch
                if deny.waitForExistence(timeout: 5) {
                    deny.tap()
                    XCTAssertTrue(app.staticTexts["Denied"].firstMatch.waitForExistence(timeout: 10), "No denied line")
                    shoot("chat-approval-denied")
                }
            } else {
                XCTFail("The chat's typed approval card did not show")
            }
        }
        app.terminate()

        // The two-step Needs-you card.
        app = AidenStateMatrix.launch(
            scenario: .one, appearance: appearance,
            extraArguments: ["-AidenDemoBotUX", "-AidenDemoBotUXHandoff"]
        )
        AidenStateMatrix.openArea("Bots", in: app)
        let scout = app.buttons.matching(NSPredicate(format: "label CONTAINS %@", "Scout")).firstMatch
        if scout.waitForExistence(timeout: 15) {
            scout.tap()
            let take = app.buttons["Take Control"].firstMatch
            XCTAssertTrue(take.waitForExistence(timeout: 15), "No Take Control")
            shoot("handoff-take-control")
            take.tap()
            // Take Control opens the page in Safari; come back for the answers.
            Thread.sleep(forTimeInterval: 2)
            app.activate()
            XCTAssertTrue(app.buttons["I’m Done"].firstMatch.waitForExistence(timeout: 10), "No second step")
            shoot("handoff-answers")
        }
        app.terminate()
    }

    private func goBack(in app: XCUIApplication) {
        let named = app.buttons["BackButton"].firstMatch
        let back = named.waitForExistence(timeout: 2) ? named : app.navigationBars.buttons.firstMatch
        if back.waitForExistence(timeout: 5) { back.tap() }
    }
}
