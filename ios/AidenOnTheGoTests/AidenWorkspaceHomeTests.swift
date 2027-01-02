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
        let states = AidenWorkspaceChatRowStates.states(summaries: [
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

    func testARowSaysWhatItWaitsForAndNothingWhenIdle() {
        typealias States = AidenWorkspaceChatRowStates
        XCTAssertEqual(States.status(for: .working), AidenRowStatus("Working", tone: .working))
        XCTAssertEqual(States.status(for: .needsApproval), AidenRowStatus("Needs approval", tone: .warning))
        XCTAssertEqual(States.status(for: .needsInput), AidenRowStatus("Has a question", tone: .warning))
        XCTAssertNil(States.status(for: nil), "A chat the summaries don't mention is idle")
        XCTAssertNil(States.status(for: .idle))
    }

    // MARK: Where it is

    func testAWorkspaceSaysItsBranchAndItsComputer() {
        XCTAssertEqual(AidenWorkspacePlace.text(branch: "feature/mobile", computer: "Studio Mac"), "feature/mobile on Studio Mac")
        // With one computer paired there is nothing to tell apart.
        XCTAssertEqual(AidenWorkspacePlace.text(branch: "feature/mobile", computer: nil), "feature/mobile")
        XCTAssertEqual(AidenWorkspacePlace.text(branch: nil, computer: "Studio Mac"), "Studio Mac")
        XCTAssertEqual(AidenWorkspacePlace.text(branch: " ", computer: "Studio Mac"), "Studio Mac")
        XCTAssertNil(AidenWorkspacePlace.text(branch: nil, computer: nil))
    }

    // MARK: What Aiden may do here

    private func workspace(_ permission: AidenWorkspacePermission = .ask, name: String = "App", revision: String = "r1") -> AidenWorkspace {
        AidenWorkspace(
            id: "app", name: name, permission: permission, hasFolder: true, isManagedWorktree: false,
            branchName: nil, repositoryName: nil, git: nil, createdAt: .distantPast, updatedAt: .distantPast, revision: revision
        )
    }

    private func draft(_ workspace: AidenWorkspace) -> AidenWorkspaceSettingsDraft {
        AidenWorkspaceSettingsDraft(
            workspace: workspace,
            id: AidenHostObjectID(instanceId: "studio", deviceId: "phone", objectId: workspace.id),
            context: AidenRemoteRequestContext(instanceId: "studio", deviceId: "phone", generation: 1),
            confirmed: workspace
        )
    }

    func testSavingAnotherAccessAsksFirstAndANoKeepsEveryEdit() throws {
        let draft = draft(workspace())
        draft.name = "Mobile"
        draft.permission = .full

        XCTAssertTrue(draft.askAboutAccess())
        XCTAssertTrue(draft.isAskingAboutAccess)
        draft.cancelAccess()

        XCTAssertFalse(draft.isAskingAboutAccess)
        XCTAssertFalse(draft.confirmAccess(), "A question that was turned down can't be answered yes later")
        XCTAssertEqual(draft.permission, .full)
        XCTAssertEqual(draft.name, "Mobile")

        XCTAssertTrue(draft.askAboutAccess())
        XCTAssertTrue(draft.confirmAccess())
        XCTAssertFalse(draft.confirmAccess(), "One yes is one save")
    }

    func testSavingOnlyANameAsksNothing() throws {
        let draft = draft(workspace())
        draft.name = "Mobile"
        XCTAssertFalse(draft.askAboutAccess())
        XCTAssertFalse(draft.isAskingAboutAccess)
    }

    func testAnAccessChangeTheComputerAlreadyMadeClosesItsQuestion() throws {
        let draft = draft(workspace())
        draft.permission = .full
        XCTAssertTrue(draft.askAboutAccess())

        draft.follow(workspace(AidenWorkspacePermission.none, revision: "r2"))
        XCTAssertTrue(draft.isAskingAboutAccess, "A choice that still changes access keeps its question")

        draft.follow(workspace(.full, revision: "r3"))
        XCTAssertFalse(draft.isAskingAboutAccess)
        XCTAssertFalse(draft.confirmAccess())
    }
}
