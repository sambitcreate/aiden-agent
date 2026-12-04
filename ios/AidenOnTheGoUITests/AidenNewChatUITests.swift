import XCTest

/// The New chat sheet behind compose: where the chat runs as radio choices,
/// the agent and permission it starts with, and Start chat.
final class AidenNewChatUITests: XCTestCase {
    override func setUp() {
        continueAfterFailure = false
    }

    private func openNewChat(in app: XCUIApplication) {
        AidenStateMatrix.openArea("Workspaces", in: app)
        let compose = app.buttons["New chat"].firstMatch
        XCTAssertTrue(compose.waitForExistence(timeout: 15), "No New chat button")
        compose.tap()
        XCTAssertTrue(app.buttons["newchat.start"].waitForExistence(timeout: 5), "New chat did not open")
    }

    /// The sheet opens at half height, where the lower choices sit under
    /// Start chat until it's scrolled, as a person would.
    private func reveal(_ element: XCUIElement, in app: XCUIApplication) {
        let sheet = app.scrollViews.containing(.button, identifier: "newchat.choice.scratch").firstMatch
        // The chips sit on top of Start chat; the choices scroll behind both.
        let bar = app.descendants(matching: .any)["newchat.agent"].firstMatch
        func isClear() -> Bool {
            let barTop = bar.exists ? bar.frame.minY : app.buttons["newchat.start"].frame.minY
            return element.isHittable && element.frame.maxY <= barTop
        }
        // Drag the list itself: the scroll view's middle can sit under the keyboard.
        let list = sheet.coordinate(withNormalizedOffset: .zero).withOffset(CGVector(dx: sheet.frame.width / 2, dy: 200))
        for _ in 0..<3 where !isClear() {
            list.press(forDuration: 0.05, thenDragTo: list.withOffset(CGVector(dx: 0, dy: -160)))
        }
        XCTAssertTrue(isClear(), "\(element.identifier) stays under Start chat")
    }

    private func shoot(_ name: String) {
        AidenStateMatrix.capture("new-chat-\(name)", in: self)
    }

    func testTheSheetOffersWhereTheChatRunsAndStartsItThere() {
        let app = AidenStateMatrix.launch(scenario: .full, extraArguments: ["-AidenDemoAgentSlider"])
        openNewChat(in: app)

        // A machine with a Chats home starts on Just chat, with its own permission.
        let justChat = app.buttons["newchat.choice.justChat"]
        XCTAssertTrue(justChat.isSelected, "New chat didn't start on Just chat")
        XCTAssertTrue(AidenStateMatrix.newChatWorkspace("Aiden Agent", in: app).exists, "No recent workspace")
        XCTAssertTrue(app.buttons["newchat.choice.newWorkspace"].exists, "No New workspace choice")
        XCTAssertTrue(app.buttons["newchat.choice.scratch"].exists, "No Scratch choice")
        let agent = app.descendants(matching: .any)["newchat.agent"].firstMatch
        XCTAssertTrue(agent.waitForExistence(timeout: 10), "No agent chip")
        XCTAssertTrue(agent.label.contains("Balanced"), "The agent chip read \(agent.label)")
        XCTAssertTrue(app.buttons["newchat.start"].isEnabled)
        shoot("just-chat")

        // A new workspace needs its name before it can start.
        reveal(app.buttons["newchat.choice.newWorkspace"], in: app)
        app.buttons["newchat.choice.newWorkspace"].tap()
        XCTAssertTrue(app.buttons["newchat.choice.newWorkspace"].isSelected)
        XCTAssertFalse(justChat.isSelected, "Two choices read as picked")
        let name = app.textFields["newchat.workspaceName"]
        XCTAssertTrue(name.waitForExistence(timeout: 5), "No name field for the new workspace")
        XCTAssertFalse(app.buttons["newchat.start"].isEnabled, "Start chat runs with no workspace name")
        name.tap()
        name.typeText("Launch plan")
        // A fresh simulator's keyboard tip.
        let tip = app.buttons["Continue"].firstMatch
        if tip.exists { tip.tap() }
        XCTAssertTrue(app.buttons["newchat.start"].isEnabled, "A named workspace can't start")
        shoot("new-workspace")

        // Scratch: the permission chip chooses what the workspace gets.
        reveal(app.buttons["newchat.choice.scratch"], in: app)
        app.buttons["newchat.choice.scratch"].tap()
        XCTAssertFalse(name.exists, "The name field stayed for Scratch")
        let permission = app.buttons["newchat.permission"]
        XCTAssertTrue(permission.waitForExistence(timeout: 5), "No permission chip")
        permission.tap()
        let full = app.buttons["Full access"].firstMatch
        XCTAssertTrue(full.waitForExistence(timeout: 5), "The permission chip has no choices")
        full.tap()
        XCTAssertEqual(permission.value as? String, "Full access", "The chip kept its permission")

        // A picked workspace starts the chat there.
        AidenStateMatrix.startNewChat(inWorkspace: "Aiden Agent", in: app)
        XCTAssertTrue(app.buttons["newchat.start"].waitForNonExistence(timeout: 5), "Start chat left the sheet up")
        XCTAssertTrue(app.buttons["Send message"].firstMatch.waitForExistence(timeout: 10), "The new chat did not open")
        app.terminate()
    }

    func testTheSheetInTheDark() {
        let app = AidenStateMatrix.launch(scenario: .full, appearance: .dark, extraArguments: ["-AidenDemoAgentSlider"])
        openNewChat(in: app)
        XCTAssertTrue(app.descendants(matching: .any)["newchat.agent"].firstMatch.waitForExistence(timeout: 10), "No agent chip")
        shoot("dark")
        AidenStateMatrix.cancelNewChat(in: app)
        app.terminate()
    }
}
