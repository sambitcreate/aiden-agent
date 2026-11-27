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
        let agent = app.buttons["newchat.agent"]
        XCTAssertTrue(agent.waitForExistence(timeout: 10), "No agent chip")
        XCTAssertTrue(agent.label.contains("Balanced"), "The agent chip read \(agent.label)")
        XCTAssertTrue(app.buttons["newchat.start"].isEnabled)
        shoot("just-chat")

        // A new workspace needs its name before it can start.
        app.buttons["newchat.choice.newWorkspace"].tap()
        XCTAssertTrue(app.buttons["newchat.choice.newWorkspace"].isSelected)
        XCTAssertFalse(justChat.isSelected, "Two choices read as picked")
        let name = app.textFields["newchat.workspaceName"]
        XCTAssertTrue(name.waitForExistence(timeout: 5), "No name field for the new workspace")
        XCTAssertFalse(app.buttons["newchat.start"].isEnabled, "Start chat runs with no workspace name")
        name.tap()
        name.typeText("Launch plan")
        XCTAssertTrue(app.buttons["newchat.start"].isEnabled, "A named workspace can't start")
        shoot("new-workspace")

        // Scratch: the permission chip chooses what the workspace gets.
        app.buttons["newchat.choice.scratch"].tap()
        XCTAssertFalse(name.exists, "The name field stayed for Scratch")
        let permission = app.buttons["newchat.permission"]
        XCTAssertTrue(permission.waitForExistence(timeout: 5), "No permission chip")
        permission.tap()
        let full = app.buttons["Full access"].firstMatch
        XCTAssertTrue(full.waitForExistence(timeout: 5), "The permission chip has no choices")
        full.tap()
        XCTAssertTrue(permission.label.contains("Full access"), "The chip read \(permission.label)")

        // A picked workspace starts the chat there.
        AidenStateMatrix.startNewChat(inWorkspace: "Aiden Agent", in: app)
        XCTAssertTrue(app.buttons["newchat.start"].waitForNonExistence(timeout: 5), "Start chat left the sheet up")
        XCTAssertTrue(app.buttons["Send message"].firstMatch.waitForExistence(timeout: 10), "The new chat did not open")
        app.terminate()
    }

    func testTheSheetInTheDark() {
        let app = AidenStateMatrix.launch(scenario: .full, appearance: .dark, extraArguments: ["-AidenDemoAgentSlider"])
        openNewChat(in: app)
        XCTAssertTrue(app.buttons["newchat.agent"].waitForExistence(timeout: 10), "No agent chip")
        shoot("dark")
        AidenStateMatrix.cancelNewChat(in: app)
        app.terminate()
    }
}
