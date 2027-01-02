import XCTest
@testable import AidenOnTheGo

@MainActor
final class AidenWorkspaceHomeTests: XCTestCase {
    private func summary(
        _ id: String,
        workspaceId: String = "workspace_app",
        activity: AidenChatSummaryActivity = .idle,
        rowState: AidenChatRowState? = nil
    ) -> AidenChatSummary {
        let date = Date(timeIntervalSince1970: 1_787_100_000)
        return AidenChatSummary(
            id: id, workspaceId: workspaceId, title: id, titlePending: false,
            createdAt: date, updatedAt: date, revision: "rev", activity: activity, rowState: rowState
        )
    }

    // MARK: Row states

    func testOnlyTheWorkspacesBusyChatsAreListed() {
        let states = AidenWorkspaceChatRowStates.states(
            summaries: [
                summary("running", activity: .active, rowState: .working),
                summary("waiting", activity: .active, rowState: .needsApproval),
                summary("quiet"),
                summary("elsewhere", workspaceId: "workspace_notes", activity: .active, rowState: .working),
            ], workspaceId: "workspace_app")

        XCTAssertEqual(states, ["running": .working, "waiting": .needsApproval])
    }

    func testAnActiveChatFromAnOlderMacReadsAsWorking() {
        // No server row state: the activity alone says it runs.
        let states = AidenWorkspaceChatRowStates.states(
            summaries: [summary("old", activity: .active)],
            workspaceId: "workspace_app"
        )
        XCTAssertEqual(states["old"], .working)
    }

    func testAStaleAttentionStateOnAnIdleChatIsNotShown() {
        let states = AidenWorkspaceChatRowStates.states(
            summaries: [summary("done", activity: .idle, rowState: .needsInput)],
            workspaceId: "workspace_app"
        )
        XCTAssertTrue(states.isEmpty)
    }

    func testRowMarks() {
        XCTAssertEqual(AidenWorkspaceChatRowStates.mark(for: .working), .working)
        XCTAssertEqual(AidenWorkspaceChatRowStates.mark(for: .needsApproval), .needsYou)
        XCTAssertEqual(AidenWorkspaceChatRowStates.mark(for: .needsInput), .needsYou)
        // A chat the summaries don't mention shows its time, like an idle one.
        XCTAssertEqual(AidenWorkspaceChatRowStates.mark(for: nil), .time)
        XCTAssertEqual(AidenWorkspaceChatRowStates.mark(for: .idle), .time)
    }

    // MARK: Access switch

    func testAChoiceWaitsForConfirmation() {
        let access = AidenWorkspaceAccessModel(saved: .ask)
        access.request(.full)
        XCTAssertEqual(access.pending, .full)
        XCTAssertEqual(access.displayed, .ask, "Nothing changes before the person confirms")

        access.cancel()
        XCTAssertNil(access.pending)
        XCTAssertEqual(access.displayed, .ask)
    }

    func testPickingTheShownChoiceAsksNothing() {
        let access = AidenWorkspaceAccessModel(saved: .ask)
        access.request(.ask)
        XCTAssertNil(access.pending)
    }

    func testAConfirmedChoiceShowsWhileItSavesAndStaysOnceTaken() async {
        let access = AidenWorkspaceAccessModel(saved: .ask)
        access.request(.full)
        var shownWhileSaving: AidenWorkspacePermission?
        var sent: AidenWorkspacePermission?
        let accepted = await access.confirm(.full) { permission in
            sent = permission
            shownWhileSaving = access.displayed
            XCTAssertTrue(access.isSaving)
            return true
        }
        XCTAssertEqual(accepted, true)
        XCTAssertEqual(sent, .full)
        XCTAssertEqual(shownWhileSaving, .full)
        XCTAssertEqual(access.saved, .full)
        XCTAssertEqual(access.displayed, .full)
        XCTAssertFalse(access.isSaving)
    }

    func testARefusedChoiceFallsBack() async {
        let access = AidenWorkspaceAccessModel(saved: .ask)
        access.request(.none)
        let accepted = await access.confirm(.none) { _ in false }
        XCTAssertEqual(accepted, false)
        XCTAssertEqual(access.displayed, .ask)
        XCTAssertEqual(access.saved, .ask)
    }

    func testAChoiceMadeWhileSavingIsIgnored() async {
        let access = AidenWorkspaceAccessModel(saved: .ask)
        access.request(.full)
        await access.confirm(.full) { _ in
            access.request(.none)
            XCTAssertNil(access.pending, "The switch never runs ahead of the Mac")
            return true
        }
        XCTAssertEqual(access.displayed, .full)
    }

    func testConfirmingTheSavedChoiceSavesNothing() async {
        let access = AidenWorkspaceAccessModel(saved: .ask)
        var calls = 0
        let result = await access.confirm(.ask) { _ in
            calls += 1
            return true
        }
        XCTAssertNil(result)
        XCTAssertEqual(calls, 0)
    }

    /// The dialog clears its pending choice as it closes, before its confirm
    /// button's action runs; the presented choice must still save.
    func testAChoiceConfirmedAsTheDialogClosesStillSaves() async {
        let access = AidenWorkspaceAccessModel(saved: .ask)
        access.request(.full)
        access.cancel()
        var sent: AidenWorkspacePermission?
        let accepted = await access.confirm(.full) { permission in
            sent = permission
            return true
        }
        XCTAssertEqual(accepted, true)
        XCTAssertEqual(sent, .full)
        XCTAssertEqual(access.displayed, .full)
        XCTAssertNil(access.pending)
    }

    func testAChangeFromTheMacMovesTheSwitchAndClosesAMootConfirmation() {
        let access = AidenWorkspaceAccessModel(saved: .ask)
        access.request(.full)
        access.adopt(.full)
        XCTAssertEqual(access.displayed, .full)
        XCTAssertNil(access.pending, "Confirming Full would now change nothing")

        access.request(.none)
        access.adopt(.ask)
        XCTAssertEqual(access.displayed, .ask)
        XCTAssertEqual(
            access.pending, AidenWorkspacePermission.none, "A choice that still changes access keeps its dialog")
    }

    func testAChangeFromTheMacWaitsForAChoiceThatIsSaving() async {
        let access = AidenWorkspaceAccessModel(saved: .ask)
        access.request(.full)
        await access.confirm(.full) { _ in
            access.adopt(.none)
            XCTAssertEqual(access.displayed, .full, "The saving choice holds the switch")
            return true
        }
        XCTAssertEqual(access.displayed, .full)
    }
}
