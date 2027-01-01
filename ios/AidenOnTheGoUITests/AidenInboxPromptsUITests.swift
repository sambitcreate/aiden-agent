import XCTest

/// Figma 07 on a phone (`-AidenDemoInboxPrompts`): the Inbox answers a run's
/// approval and question in place, its segments narrow the list, and an answer
/// the Mac refuses puts the prompt back.
final class AidenInboxPromptsUITests: XCTestCase {
    override func setUp() {
        continueAfterFailure = false
    }

    private func element(_ identifier: String, in app: XCUIApplication) -> XCUIElement {
        app.descendants(matching: .any)[identifier].firstMatch
    }

    private func launch(
        failing: Bool = false,
        appearance: AidenStateMatrix.Appearance = .light,
        contentSize: AidenStateMatrix.ContentSize = .large
    ) -> XCUIApplication {
        var arguments = ["-AidenDemoInboxPrompts"]
        if failing { arguments.append("-AidenDemoInboxPromptsFail") }
        let app = AidenStateMatrix.launch(
            scenario: .busy,
            appearance: appearance,
            contentSize: contentSize,
            extraArguments: arguments
        )
        AidenStateMatrix.openArea("Inbox", in: app)
        return app
    }

    /// One of the Inbox's own segments. The Chats filter above it has an All too.
    private func segment(_ prefix: String, in app: XCUIApplication) -> XCUIElement {
        element("aiden.inbox-segments", in: app).buttons.matching(NSPredicate(format: "label BEGINSWITH %@", prefix)).firstMatch
    }

    func testAnApprovalAndAQuestionAreAnsweredFromTheInbox() {
        let app = launch()
        let command = element("aiden.inbox-prompt.command", in: app)
        XCTAssertTrue(command.waitForExistence(timeout: 15), "No approval card shows its command")
        XCTAssertTrue(command.label.contains("npm run test:remote"), "The command read \(command.label)")
        XCTAssertTrue(element("aiden.inbox-prompt.choice.deny:once", in: app).exists, "The card can't deny")
        XCTAssertTrue(element("aiden.inbox-prompt.choice.allow:always", in: app).exists, "The card can't allow always")
        XCTAssertEqual(
            element("aiden.inbox-prompt.choice.allow:always", in: app).label, "Allow in this workspace",
            "VoiceOver didn't hear the Mac's own words for the shortened button"
        )
        AidenStateMatrix.capture("inbox-prompts", in: self)

        let allowOnce = element("aiden.inbox-prompt.choice.allow:once", in: app)
        XCTAssertTrue(allowOnce.exists, "The card can't allow once")
        allowOnce.tap()
        let answered = element("aiden.inbox-prompt.answered", in: app)
        XCTAssertTrue(answered.waitForExistence(timeout: 5), "The card didn't collapse to its answer")
        XCTAssertTrue(allowOnce.waitForNonExistence(timeout: 5), "The answered card still offers Allow once")

        let window = element("aiden.inbox-prompt.reply.Window", in: app)
        if !window.exists { app.swipeUp() }
        XCTAssertTrue(window.waitForExistence(timeout: 10), "The question has no quick replies")
        window.tap()
        XCTAssertTrue(window.waitForNonExistence(timeout: 5), "The answered question still offers its replies")
        let reply = app.staticTexts.matching(NSPredicate(format: "label CONTAINS %@", "Window")).firstMatch
        XCTAssertTrue(reply.exists, "The card doesn't say what was answered")
        AidenStateMatrix.capture("inbox-answered", in: self)
    }

    func testTheSegmentsNarrowTheInbox() throws {
        let app = launch()
        XCTAssertTrue(element("aiden.inbox-prompt.command", in: app).waitForExistence(timeout: 15))
        if AidenStateMatrix.dock(in: app).exists {
            // Compact width replaces the segment control with the Needs you page and Put away rows.
            let doneRow = app.buttons["aiden.inbox.done"].firstMatch
            for _ in 0..<4 where !doneRow.exists { app.swipeUp() }
            XCTAssertTrue(doneRow.waitForExistence(timeout: 5), "Compact Inbox has no Put away Done row")
            doneRow.tap()
            let done = app.buttons.matching(NSPredicate(format: "label BEGINSWITH %@", "Compare two caching strategies")).firstMatch
            XCTAssertTrue(done.waitForExistence(timeout: 5), "Put away Done page doesn't list the chat marked Done")
            AidenStateMatrix.capture("inbox-done", in: self)
            return
        }

        let needsYou = segment("Needs you", in: app)
        XCTAssertTrue(needsYou.waitForExistence(timeout: 15), "The Inbox has no Needs you segment")
        XCTAssertTrue(needsYou.label.contains("·"), "Needs you doesn't carry its count: \(needsYou.label)")

        needsYou.tap()
        let read = app.buttons.matching(NSPredicate(format: "label BEGINSWITH %@", "Draft release notes")).firstMatch
        XCTAssertTrue(read.waitForNonExistence(timeout: 5), "Needs you still lists a chat with news only")
        XCTAssertTrue(element("aiden.inbox-prompt.command", in: app).exists, "Needs you lost the approval")
        AidenStateMatrix.capture("inbox-needs-you", in: self)

        segment("Done", in: app).tap()
        XCTAssertTrue(element("aiden.inbox-prompt.command", in: app).waitForNonExistence(timeout: 5), "Done lists a chat that waits on the person")
        let done = app.buttons.matching(NSPredicate(format: "label BEGINSWITH %@", "Compare two caching strategies")).firstMatch
        XCTAssertTrue(done.waitForExistence(timeout: 5), "Done doesn't list the chat marked Done")
        AidenStateMatrix.capture("inbox-done", in: self)

        segment("All", in: app).tap()
        XCTAssertTrue(element("aiden.inbox-prompt.command", in: app).waitForExistence(timeout: 5), "All lost the approval")
    }

    /// The cards pass the system accessibility audit in both appearances, with
    /// their choices showing and once answered. Only issues on a card count:
    /// the rest of the Inbox is the shell audit's to judge.
    func testThePromptCardsPassTheAccessibilityAudit() throws {
        for appearance in AidenStateMatrix.Appearance.allCases {
            let app = launch(appearance: appearance, contentSize: .system)
            let allowOnce = element("aiden.inbox-prompt.choice.allow:once", in: app)
            XCTAssertTrue(allowOnce.waitForExistence(timeout: 15), "No approval card in \(appearance)")
            var issues = try cardIssues(in: app)

            allowOnce.tap()
            XCTAssertTrue(element("aiden.inbox-prompt.answered", in: app).waitForExistence(timeout: 5))
            issues += try cardIssues(in: app)
            XCTAssertTrue(issues.isEmpty, "Prompt cards fail the audit in \(appearance):\n" + issues.joined(separator: "\n"))
            app.terminate()
        }
    }

    /// Audit issues on an element inside an on-screen prompt card.
    private func cardIssues(in app: XCUIApplication) throws -> [String] {
        let cards = app.descendants(matching: .any)
            .matching(NSPredicate(format: "identifier BEGINSWITH %@", "aiden.inbox-prompt."))
            .allElementsBoundByIndex
            .map(\.frame)
            .filter { !$0.isEmpty }
        XCTAssertFalse(cards.isEmpty, "No prompt card on screen to audit")
        var issues: [String] = []
        try app.performAccessibilityAudit { issue in
            guard let element = issue.element else { return true }
            let frame = element.frame
            guard cards.contains(where: { $0.intersects(frame) }) else { return true }
            issues.append("\(issue.compactDescription) on \(element.elementType.rawValue) '\(element.label)' at \(frame)")
            return true
        }
        return issues
    }

    func testAnAnswerTheMacRefusesPutsThePromptBack() {
        let app = launch(failing: true)
        let allowOnce = element("aiden.inbox-prompt.choice.allow:once", in: app)
        XCTAssertTrue(allowOnce.waitForExistence(timeout: 15), "No approval card")
        allowOnce.tap()
        XCTAssertTrue(element("aiden.inbox-prompt.answered", in: app).waitForExistence(timeout: 2), "The answer didn't show at once")

        let failure = element("aiden.inbox-prompt.failure", in: app)
        XCTAssertTrue(failure.waitForExistence(timeout: 10), "The refused answer said nothing")
        XCTAssertTrue(allowOnce.waitForExistence(timeout: 5), "The refused answer didn't put the choices back")
        AidenStateMatrix.capture("inbox-rollback", in: self)
    }
}
