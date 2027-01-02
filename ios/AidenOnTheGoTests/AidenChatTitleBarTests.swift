import XCTest
@testable import AidenOnTheGo

/// The chat title: what its status line says for Workspace and Bot chats.
final class AidenChatTitleBarTests: XCTestCase {
    func testAnIdleWorkspaceChatNamesItsWorkspace() {
        let status = AidenChatTitleStatus.workspace(
            isStreaming: false, streamState: .done, runningToolName: nil, hasLiveText: false,
            workspaceName: "  aiden-agent "
        )
        XCTAssertEqual(status, AidenChatTitleStatus("aiden-agent"))
        XCTAssertEqual(
            AidenChatTitleStatus.workspace(
                isStreaming: false, streamState: nil, runningToolName: nil, hasLiveText: false,
                workspaceName: "aiden-agent", branch: "main"
            ),
            AidenChatTitleStatus("aiden-agent · main")
        )
    }

    func testWithSeveralMachinesTheStatusLineNamesTheMachine() {
        XCTAssertEqual(
            AidenChatTitleStatus.workspace(
                isStreaming: false, streamState: nil, runningToolName: nil, hasLiveText: false,
                workspaceName: "aiden-agent", branch: "main", machine: "Studio Mac"
            ),
            AidenChatTitleStatus("aiden-agent · Studio Mac")
        )
        XCTAssertEqual(
            AidenChatTitleStatus.bot(state: .idle, statusWord: nil, waitsForYou: false, purpose: "Finds the signal", machine: "Studio Mac"),
            AidenChatTitleStatus("Studio Mac · Finds the signal")
        )
        // A working Bot says what it is doing, not where.
        XCTAssertEqual(
            AidenChatTitleStatus.bot(state: .running, statusWord: "Reading", waitsForYou: false, purpose: nil, machine: "Studio Mac"),
            AidenChatTitleStatus("Reading", tone: .accent, isActive: true)
        )
    }

    func testAChatWithNoWorkspaceAndNothingHappeningHasNoStatusLine() {
        XCTAssertNil(AidenChatTitleStatus.workspace(
            isStreaming: false, streamState: nil, runningToolName: nil, hasLiveText: false, workspaceName: " "
        ))
    }

    func testABusyWorkspaceChatUsesCalmWorkingWordBesidePlace() {
        let started = Date(timeIntervalSince1970: 1_793_000_000)
        for (state, tool, hasText) in [
            (AidenStreamState.running, nil as String?, false),
            (.running, nil, true),
            (.running, "grep", false),
            (.queued, nil, false),
        ] {
            let status = AidenChatTitleStatus.workspace(
                isStreaming: true,
                streamState: state,
                liveStart: started,
                runningToolName: tool,
                hasLiveText: hasText,
                workspaceName: "Aiden Agent"
            )
            XCTAssertEqual(
                status,
                AidenChatTitleStatus(word: "Working", place: "Aiden Agent", tone: .accent, isActive: true, startedAt: started)
            )
            XCTAssertEqual(status?.text, "Working · Aiden Agent")
        }
    }

    func testWorkspaceChatWaitingAndFailedStatusWords() {
        let approval = AidenChatTitleStatus.workspace(
            isStreaming: true,
            streamState: .waitingForApproval,
            runningToolName: "run_command",
            hasLiveText: false,
            workspaceName: "Aiden Agent"
        )
        XCTAssertEqual(approval, AidenChatTitleStatus(word: "Needs approval", place: "Aiden Agent", tone: .warning))
        XCTAssertEqual(approval?.text, "Needs approval · Aiden Agent")

        let question = AidenChatTitleStatus.workspace(
            isStreaming: true,
            streamState: .running,
            hasPendingQuestion: true,
            workspaceName: "Aiden Agent"
        )
        XCTAssertEqual(question, AidenChatTitleStatus(word: "Has a question", place: "Aiden Agent", tone: .warning))
        XCTAssertEqual(question?.text, "Has a question · Aiden Agent")

        let failed = AidenChatTitleStatus.workspace(
            isStreaming: false,
            streamState: .done,
            lastOutcomeFailed: true,
            workspaceName: "Aiden Agent"
        )
        XCTAssertEqual(failed, AidenChatTitleStatus(word: "Failed", place: "Aiden Agent", tone: .danger))
        XCTAssertEqual(failed?.text, "Failed · Aiden Agent")
    }

    func testAnIdleBotShowsWhatItIsForOrBot() {
        XCTAssertEqual(
            AidenChatTitleStatus.bot(state: .idle, statusWord: nil, waitsForYou: false, purpose: "Finds the signal"),
            AidenChatTitleStatus("Finds the signal")
        )
        XCTAssertEqual(
            AidenChatTitleStatus.bot(state: nil, statusWord: nil, waitsForYou: false, purpose: "  "),
            AidenChatTitleStatus("Bot")
        )
    }

    func testVoiceOverHearsAFinishedOrFailedTurnTheHiddenAvatarPlays() {
        // The header avatar is hidden from VoiceOver; the capsule speaks its ending.
        let idle = AidenChatTitleStatus.bot(state: .idle, statusWord: nil, waitsForYou: false, purpose: "Finds the signal")
        let working = AidenBotAvatarSignal(working: true, phase: "thinking")

        var finished = AidenBotAvatarStateSettler(signal: working, at: 0)
        finished.receive(.init(), at: 5)
        XCTAssertEqual(
            AidenChatTitleCapsule.accessibilityValue(status: idle, settledAvatar: finished.shown), "Done",
            "while the avatar plays done, the purpose line is not what VoiceOver hears"
        )
        finished.advance(to: 10)
        XCTAssertEqual(
            AidenChatTitleCapsule.accessibilityValue(status: idle, settledAvatar: finished.shown), "Finds the signal",
            "once the avatar rests, the status line is spoken again"
        )

        var failed = AidenBotAvatarStateSettler(signal: working, at: 0)
        failed.receive(.init(lastTurnFailed: true), at: 2)
        XCTAssertEqual(
            AidenChatTitleCapsule.accessibilityValue(status: idle, settledAvatar: failed.shown), "Something went wrong"
        )
    }

    func testAWorkingAvatarLeavesTheSpokenStatusToTheStatusLine() {
        let writing = AidenChatTitleStatus.bot(state: .running, statusWord: "Searching the web", waitsForYou: false, purpose: "x")
        XCTAssertEqual(AidenChatTitleCapsule.accessibilityValue(status: writing, settledAvatar: .tool), "Searching the web")
        XCTAssertEqual(AidenChatTitleCapsule.accessibilityValue(status: nil, settledAvatar: nil), "")
    }

    func testAWorkingBotSaysWhatItIsDoing() {
        XCTAssertEqual(
            AidenChatTitleStatus.bot(state: .running, statusWord: "Searching the web", waitsForYou: false, purpose: "x"),
            AidenChatTitleStatus("Searching the web", tone: .accent, isActive: true)
        )
        // The status line hides while the reply's words stream; the title says Writing.
        XCTAssertEqual(
            AidenChatTitleStatus.bot(state: .running, statusWord: nil, waitsForYou: false, purpose: "x"),
            AidenChatTitleStatus("Writing", tone: .accent, isActive: true)
        )
        // Just sent, before the Mac's state catches up.
        XCTAssertEqual(
            AidenChatTitleStatus.bot(state: .idle, statusWord: "Getting ready", waitsForYou: false, purpose: "x"),
            AidenChatTitleStatus("Getting ready", tone: .accent, isActive: true)
        )
    }

    func testABotThatCantAnswerOrWaitsOnThePersonWarns() {
        XCTAssertEqual(
            AidenChatTitleStatus.bot(state: .paused, statusWord: nil, waitsForYou: false, purpose: "x"),
            AidenChatTitleStatus("Paused", tone: .warning)
        )
        XCTAssertEqual(
            AidenChatTitleStatus.bot(state: .running, statusWord: "Thinking", waitsForYou: true, purpose: "x"),
            AidenChatTitleStatus("Waiting for you", tone: .warning)
        )
    }

    func testOnlyANewKindOfStatusAnimates() {
        let reading = AidenChatTitleStatus("Reading", tone: .accent, isActive: true)
        let searching = AidenChatTitleStatus("Searching the web", tone: .accent, isActive: true)
        XCTAssertEqual(reading.kind, searching.kind)
        XCTAssertNotEqual(reading.kind, AidenChatTitleStatus("Paused", tone: .warning).kind)
        XCTAssertNotEqual(reading.kind, AidenChatTitleStatus("Failed", tone: .danger).kind)
    }

    func testBotStatusCarriesOptionalStartedAtForElapsedTimer() {
        let started = Date(timeIntervalSince1970: 1_793_123_456)
        let running = AidenChatTitleStatus.bot(
            state: .running,
            statusWord: "Reading…",
            waitsForYou: false,
            purpose: "Helper",
            startedAt: started
        )
        XCTAssertEqual(
            running,
            AidenChatTitleStatus("Reading", tone: .accent, isActive: true, startedAt: started)
        )
        let preparing = AidenChatTitleStatus.bot(
            state: .idle,
            statusWord: "Getting ready",
            waitsForYou: false,
            purpose: "Helper",
            startedAt: started
        )
        XCTAssertEqual(
            preparing,
            AidenChatTitleStatus("Getting ready", tone: .accent, isActive: true, startedAt: started)
        )
    }
}
