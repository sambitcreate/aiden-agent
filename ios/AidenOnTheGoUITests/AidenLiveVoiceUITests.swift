import XCTest

/// Contract revision 72 on a phone (`-AidenDemoLiveVoice`): the Live button in
/// Send's place in Home's empty composer opens a call with the demo Mac, the captions run, Mute holds, and
/// End closes it. Without the flag the Mac offers no Live calls and Home has
/// no button. The demo call opens no microphone and reaches no network.
final class AidenLiveVoiceUITests: XCTestCase {
    override func setUp() {
        continueAfterFailure = false
    }

    func testALiveCallOpensFromHomeShowsCaptionsMutesAndEnds() {
        let app = AidenStateMatrix.launch(
            scenario: .full, startingTab: "chats", extraArguments: ["-AidenDemoLiveVoice"])
        let live = app.buttons["home.live"].firstMatch
        XCTAssertTrue(live.waitForExistence(timeout: 15), "Home has no Live button while the Mac offers calls")
        live.tap()

        let answer = app.staticTexts.matching(NSPredicate(format: "label CONTAINS %@", "Want me to raise it to 30?"))
            .firstMatch
        XCTAssertTrue(answer.waitForExistence(timeout: 10), "The reply's caption never showed")
        XCTAssertTrue(
            app.staticTexts["Why are phones timing out?"].firstMatch.exists, "The question's caption is missing")
        XCTAssertTrue(app.descendants(matching: .any)["live.machine"].firstMatch.label.contains("Studio Mac"))
        let status = app.descendants(matching: .any)["live.status"].firstMatch
        XCTAssertTrue(waitForLabel(of: status, containing: "Listening"), "The call read \(status.label)")
        shoot("listening")

        let mute = app.buttons["live.mute"].firstMatch
        mute.tap()
        XCTAssertEqual(mute.label, "Unmute")
        XCTAssertTrue(mute.isSelected)
        XCTAssertTrue(waitForLabel(of: status, containing: "Muted"), "The call read \(status.label)")
        shoot("muted")
        mute.tap()
        XCTAssertTrue(waitForLabel(of: status, containing: "Listening"), "Unmuting left the call at \(status.label)")

        app.buttons["live.end"].firstMatch.tap()
        XCTAssertTrue(answer.waitForNonExistence(timeout: 5), "Ending the call left the screen up")
        XCTAssertTrue(live.waitForExistence(timeout: 5), "Home lost its Live button after a call")
    }

    func testACallTheComputerEndsSaysWhyAndCanBeMadeAgain() {
        let app = AidenStateMatrix.launch(
            scenario: .full,
            startingTab: "chats",
            extraArguments: ["-AidenDemoLiveVoice", "-AidenDemoLiveVoiceEnded"]
        )
        let live = app.buttons["home.live"].firstMatch
        XCTAssertTrue(live.waitForExistence(timeout: 15), "Home has no Live button")
        live.tap()

        let why = app.staticTexts["live.endedMessage"].firstMatch
        XCTAssertTrue(why.waitForExistence(timeout: 10), "The ended call didn't say why")
        XCTAssertEqual(why.label, "The call reached its time limit.")
        shoot("ended")

        app.buttons["live.again"].firstMatch.tap()
        XCTAssertTrue(why.waitForNonExistence(timeout: 5), "Call again didn't start a new call")
        XCTAssertTrue(why.waitForExistence(timeout: 10), "The second call didn't end at its limit")
        app.buttons["live.ended.close"].firstMatch.tap()
        XCTAssertTrue(live.waitForExistence(timeout: 5), "Close didn't return to Home")
    }

    func testTypingInHomesComposerTurnsLiveBackIntoSend() {
        let app = AidenStateMatrix.launch(
            scenario: .full, startingTab: "chats", extraArguments: ["-AidenDemoLiveVoice"])
        let live = app.buttons["home.live"].firstMatch
        XCTAssertTrue(live.waitForExistence(timeout: 15), "Home has no Live button")
        let field = app.descendants(matching: .any).matching(
            NSPredicate(
                format: "elementType == %d OR elementType == %d",
                XCUIElement.ElementType.textField.rawValue,
                XCUIElement.ElementType.textView.rawValue
            )
        ).firstMatch
        XCTAssertTrue(field.waitForExistence(timeout: 5), "Home's composer has no field")
        field.tap()
        field.typeText("Hi")
        XCTAssertTrue(live.waitForNonExistence(timeout: 5), "Live stayed in Send's place with text in the field")
    }

    func testALongReplyAtTheLargestTextSizeKeepsTheCallControlsOnScreen() {
        let app = AidenStateMatrix.launch(
            scenario: .full,
            appearance: .dark,
            contentSize: .accessibilityExtraExtraExtraLarge,
            startingTab: "chats",
            extraArguments: ["-AidenDemoLiveVoice", "-AidenDemoLiveVoiceLongReply"]
        )
        let live = app.buttons["home.live"].firstMatch
        XCTAssertTrue(live.waitForExistence(timeout: 15), "Home has no Live button")
        live.tap()

        let status = app.descendants(matching: .any)["live.status"].firstMatch
        XCTAssertTrue(waitForLabel(of: status, containing: "Listening"), "The call read \(status.label)")
        let captions = app.descendants(matching: .any)["live.captions"].firstMatch
        XCTAssertTrue(captions.waitForExistence(timeout: 5), "No caption card")
        let end = app.buttons["live.end"].firstMatch
        let mute = app.buttons["live.mute"].firstMatch
        XCTAssertTrue(end.isHittable, "End was pushed off screen by a long caption")
        XCTAssertTrue(mute.isHittable, "Mute was pushed off screen by a long caption")
        XCTAssertLessThanOrEqual(end.frame.maxY, app.windows.firstMatch.frame.maxY)
        shoot("long-reply-ax")
        end.tap()
        XCTAssertTrue(live.waitForExistence(timeout: 5), "End didn't return to Home")
    }

    func testHomeHasNoLiveButtonWhenTheComputerOffersNoCalls() {
        let app = AidenStateMatrix.launch(scenario: .full, startingTab: "chats")
        XCTAssertTrue(app.staticTexts["home.greeting"].firstMatch.waitForExistence(timeout: 15), "Home never showed")
        XCTAssertFalse(app.buttons["home.live"].firstMatch.exists)
    }

    private func waitForLabel(of element: XCUIElement, containing text: String) -> Bool {
        let expectation = XCTNSPredicateExpectation(
            predicate: NSPredicate(format: "label CONTAINS %@", text), object: element)
        return XCTWaiter.wait(for: [expectation], timeout: 5) == .completed
    }

    private func shoot(_ name: String) {
        let full = "live-voice-\(name)"
        AidenStateMatrix.capture(full, in: self)
        if let folder = ProcessInfo.processInfo.environment["AIDEN_SCREENSHOT_DIR"], !folder.isEmpty {
            let url = URL(fileURLWithPath: folder).appendingPathComponent("\(full).png")
            try? XCUIScreen.main.screenshot().pngRepresentation.write(to: url)
        }
    }
}
