import XCTest

/// The composer a chat starts from, open: on Home and in the New chat sheet.
/// Where the chat runs, what it may do there, its model and its files are
/// chosen before there is a chat.
final class AidenNewChatUITests: XCTestCase {
    override func setUp() {
        continueAfterFailure = false
    }

    private func openNewChat(in app: XCUIApplication) {
        AidenStateMatrix.newChatButton(in: app, testCase: self).tap()
        XCTAssertTrue(app.buttons["newchat.cancel"].waitForExistence(timeout: 5), "New chat did not open")
    }

    private func field(in app: XCUIApplication) -> XCUIElement {
        app.descendants(matching: .any).matching(identifier: "home.composer").firstMatch
            .descendants(matching: .any).matching(NSPredicate(
                format: "elementType == %d OR elementType == %d",
                XCUIElement.ElementType.textField.rawValue,
                XCUIElement.ElementType.textView.rawValue
            )).firstMatch
    }

    private func waitForValue(of element: XCUIElement, containing text: String, line: UInt = #line) {
        let reads = XCTNSPredicateExpectation(predicate: NSPredicate(format: "value CONTAINS %@", text), object: element)
        XCTAssertEqual(
            XCTWaiter.wait(for: [reads], timeout: 5), .completed,
            "\(element.identifier) read \(String(describing: element.value))", line: line
        )
    }

    private func shoot(_ name: String) {
        AidenStateMatrix.keepScreenshot("new-chat-\(name)", in: self)
    }

    /// Home's one line opens into the card with everything a first message
    /// needs, and goes back to one line with the keyboard.
    func testHomesLineOpensIntoACardAndBack() {
        let app = AidenStateMatrix.launch(scenario: .fleet, startingTab: "chats")
        let field = field(in: app)
        XCTAssertTrue(field.waitForExistence(timeout: 15), "No Home field")
        let computer = app.buttons["home.composer.computer"].firstMatch
        XCTAssertFalse(computer.exists, "The pills show before the composer is open")
        XCTAssertFalse(app.buttons["home.composer.add"].exists, "VoiceOver finds a + nobody can see")
        shoot("home-rest")

        field.tap()
        XCTAssertTrue(computer.waitForExistence(timeout: 5), "No computer pill")
        XCTAssertTrue(AidenStateMatrix.newChatFolder(in: app).exists, "No folder pill")
        let model = app.buttons["home.composer.model"].firstMatch
        XCTAssertTrue(model.waitForExistence(timeout: 10), "No model pill")
        XCTAssertTrue(app.buttons["home.composer.add"].firstMatch.isHittable, "No +")
        XCTAssertFalse(app.buttons["Start chat"].firstMatch.isEnabled, "There's nothing to send yet")
        shoot("home-open")

        computer.tap()
        XCTAssertTrue(AidenStateMatrix.menuItem("All computers", in: app).waitForExistence(timeout: 5), "No computer menu")
        shoot("home-computer-menu")
        AidenStateMatrix.menuItem("All computers", in: app).tap()
        let cancel = app.buttons["home.environment.cancel"]
        XCTAssertTrue(cancel.waitForExistence(timeout: 5), "All computers opened no list")
        shoot("home-computers")
        cancel.tap()
        XCTAssertTrue(cancel.waitForNonExistence(timeout: 5))
        let isBack = XCTNSPredicateExpectation(predicate: NSPredicate(format: "isHittable == true"), object: model)
        XCTAssertEqual(XCTWaiter.wait(for: [isBack], timeout: 5), .completed, "Closing the list closed the composer")
        XCTAssertTrue(app.keyboards.firstMatch.exists, "The keyboard didn't come back with it")

        // Dragging the list puts the keyboard away, and the card with it. Up,
        // because pulling down refreshes.
        app.staticTexts["home.greeting"].firstMatch.swipeUp()
        XCTAssertTrue(computer.waitForNonExistence(timeout: 5), "The pills stayed without the keyboard")
        XCTAssertTrue(app.buttons["aiden.dock.workspaces"].waitForExistence(timeout: 5), "The dock didn't come back")
        field.tap()
        XCTAssertTrue(model.waitForExistence(timeout: 5), "No model pill the second time")

        model.tap()
        XCTAssertTrue(model.waitForNonExistence(timeout: 5) || !model.isHittable, "The model pill opened nothing")
        shoot("home-model")
        app.terminate()
    }

    func testTheSheetStartsAChatInTheChosenFolderWithTheWordsTyped() {
        let app = AidenStateMatrix.launch(scenario: .full)
        openNewChat(in: app)
        let folder = AidenStateMatrix.newChatFolder(in: app)
        waitForValue(of: folder, containing: "Just chat")
        XCTAssertTrue(app.buttons["newchat.start"].isEnabled)
        shoot("sheet")

        AidenStateMatrix.chooseNewChatFolder("Aiden Agent", in: app)
        XCTAssertTrue(app.descendants(matching: .any)["newchat.permission"].firstMatch.exists, "What Aiden may do there isn't said")
        let field = field(in: app)
        field.tap()
        field.typeText("Tidy the release notes")
        XCTAssertFalse(app.buttons["newchat.start"].exists, "Start empty stays beside a typed message")
        shoot("sheet-typed")
        app.buttons["Start chat"].firstMatch.tap()

        let sent = app.staticTexts.matching(NSPredicate(format: "label CONTAINS %@", "Tidy the release notes")).firstMatch
        XCTAssertTrue(sent.waitForExistence(timeout: 15), "The new chat doesn't show the words")
        XCTAssertFalse(app.buttons["newchat.cancel"].exists, "Starting the chat left the sheet up")
        app.terminate()
    }

    func testANewWorkspaceIsNamedAndGivenItsPermissionBeforeTheChat() {
        let app = AidenStateMatrix.launch(scenario: .full)
        openNewChat(in: app)
        let folder = AidenStateMatrix.newChatFolder(in: app)
        folder.tap()
        AidenStateMatrix.menuItem("All folders", in: app).tap()
        let new = app.buttons["home.environment.newWorkspace"].firstMatch
        let bottom = AidenStateMatrix.window(of: app).frame.maxY - 60
        for _ in 0..<4 where !(new.exists && new.isHittable && new.frame.maxY < bottom) { app.collectionViews.firstMatch.swipeUp(velocity: .slow) }
        XCTAssertTrue(new.isHittable, "No New workspace choice")
        new.tap()
        let name = app.textFields["newchat.workspaceName"]
        XCTAssertTrue(name.waitForExistence(timeout: 5), "No name field for the new workspace")
        let done = app.buttons["newchat.workspaceDone"]
        XCTAssertFalse(done.isEnabled, "A workspace with no name can be made")
        name.tap()
        name.typeText("Launch plan")
        shoot("new-workspace")
        done.tap()

        waitForValue(of: folder, containing: "Launch plan")
        let permission = app.buttons["newchat.permission"].firstMatch
        XCTAssertTrue(permission.waitForExistence(timeout: 5), "No permission for the new workspace")
        permission.tap()
        let full = AidenStateMatrix.menuItem("Full access", in: app)
        XCTAssertTrue(full.waitForExistence(timeout: 5), "The permission has no choices")
        full.tap()
        waitForValue(of: permission, containing: "Full access")
        shoot("new-workspace-permission")
        AidenStateMatrix.cancelNewChat(in: app)
        app.terminate()
    }

    /// A phone on its side has little height over the keyboard: everything
    /// still shows, and the words survive the turn.
    func testTheOpenComposerFitsOverTheKeyboardOnItsSide() throws {
        for (name, size) in [("", AidenStateMatrix.ContentSize.large), ("-large", .accessibilityExtraExtraExtraLarge)] {
            try checkTheOpenComposerOnItsSide(name, size)
        }
    }

    private func checkTheOpenComposerOnItsSide(_ name: String, _ size: AidenStateMatrix.ContentSize) throws {
        let app = AidenStateMatrix.launch(scenario: .fleet, contentSize: size, startingTab: "chats")
        defer {
            XCUIDevice.shared.orientation = .portrait
            app.terminate()
        }
        let field = field(in: app)
        XCTAssertTrue(field.waitForExistence(timeout: 15), "No Home field")
        field.tap()
        field.typeText("Plan the launch")
        XCUIDevice.shared.orientation = .landscapeLeft
        let keyboard = app.keyboards.firstMatch
        let turned = XCTNSPredicateExpectation(
            predicate: NSPredicate { _, _ in AidenStateMatrix.window(of: app).frame.width > AidenStateMatrix.window(of: app).frame.height },
            object: nil
        )
        XCTAssertEqual(XCTWaiter.wait(for: [turned], timeout: 10), .completed, "The phone never turned")
        try XCTSkipUnless(keyboard.waitForExistence(timeout: 5), "The simulator hides the software keyboard")
        let send = app.buttons["Start chat"].firstMatch
        let fits = XCTNSPredicateExpectation(
            predicate: NSPredicate { _, _ in send.exists && send.frame.maxY <= keyboard.frame.minY }, object: nil
        )
        XCTAssertEqual(XCTWaiter.wait(for: [fits], timeout: 5), .completed, "The keyboard covers the composer\(name)")
        XCTAssertTrue(app.buttons["home.composer.computer"].firstMatch.isHittable, "No computer pill")
        waitForValue(of: field, containing: "Plan the launch")
        shoot("home-open-sideways\(name)")
    }

    /// The message has gone, so coming back finds Home as it was before it was
    /// written: no keyboard, and the line in sight.
    func testComingBackFromASentMessageFindsHomeAtRest() {
        let app = AidenStateMatrix.launch(scenario: .full, startingTab: "chats")
        let field = field(in: app)
        XCTAssertTrue(field.waitForExistence(timeout: 15), "No Home field")
        field.tap()
        field.typeText("Plan the launch")
        app.buttons["Start chat"].firstMatch.tap()
        XCTAssertTrue(app.staticTexts["Plan the launch"].firstMatch.waitForExistence(timeout: 15), "No chat")
        app.buttons["BackButton"].firstMatch.tap()
        XCTAssertTrue(field.waitForExistence(timeout: 5), "Not back on Home")
        XCTAssertFalse(app.keyboards.firstMatch.waitForExistence(timeout: 2), "The keyboard came back by itself")
        XCTAssertTrue(field.isHittable, "The line is out of sight")
    }

    func testTheOpenComposerInTheDarkAndAtTheLargestTextSize() {
        for (name, appearance, size) in [
            ("dark", AidenStateMatrix.Appearance.dark, AidenStateMatrix.ContentSize.large),
            ("large", .light, .accessibilityExtraExtraExtraLarge),
        ] {
            let app = AidenStateMatrix.launch(scenario: .fleet, appearance: appearance, contentSize: size, startingTab: "chats")
            let field = field(in: app)
            XCTAssertTrue(field.waitForExistence(timeout: 15), "No Home field")
            shoot("home-rest-\(name)")
            field.tap()
            let model = app.buttons["home.composer.model"].firstMatch
            XCTAssertTrue(model.waitForExistence(timeout: 10), "No model pill")
            let window = AidenStateMatrix.window(of: app).frame
            for control in [
                app.buttons["home.composer.computer"].firstMatch, AidenStateMatrix.newChatFolder(in: app),
                app.buttons["home.composer.add"].firstMatch, model, app.buttons["Dictate"].firstMatch,
                app.buttons["Start chat"].firstMatch,
            ] {
                XCTAssertTrue(control.exists, "\(name): \(control) is missing")
                XCTAssertGreaterThanOrEqual(control.frame.minX, window.minX, "\(name): \(control.identifier)")
                XCTAssertLessThanOrEqual(control.frame.maxX, window.maxX, "\(name): \(control.identifier)")
            }
            field.typeText("Plan the launch")
            shoot("home-open-\(name)")
            app.terminate()

            let sheet = AidenStateMatrix.launch(scenario: .full, appearance: appearance, contentSize: size)
            openNewChat(in: sheet)
            XCTAssertTrue(sheet.buttons["home.composer.model"].firstMatch.waitForExistence(timeout: 10), "No model pill")
            shoot("sheet-\(name)")
            sheet.terminate()
        }
    }
}
