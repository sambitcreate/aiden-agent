import XCTest
@testable import AidenOnTheGo

/// A workspace's Git against the demo Mac: reading the review, one change at
/// a time, push, and comparing.
@MainActor
final class AidenWorkspaceGitModelTests: XCTestCase {
    private struct Git {
        let responder: AidenDemoResponder
        let coordinator: AidenRemoteCoordinator
        let instanceId: String
        let client: AidenRemoteClient
        let root = "/workspaces/\(AidenDemoFull.gitWorkspaceId)/git"
        let workspace = AidenDemoFull.gitWorkspaceId

        func count(_ request: String) -> Int { responder.requests(instanceId: instanceId).filter { $0 == request }.count }
    }

    private func git() throws -> Git {
        let responder = AidenDemoResponder()
        let coordinator = AidenDemoHosts.coordinator(.full, responder: responder)
        let installation = try XCTUnwrap(coordinator.installationStore.installations.first)
        let client = AidenRemoteClient(endpoint: installation.endpoint, credential: "demo-test-credential", session: responder.session)
        return Git(responder: responder, coordinator: coordinator, instanceId: installation.id, client: client)
    }

    private func waitUntil(_ what: String, _ condition: () -> Bool) async throws {
        let deadline = ContinuousClock.now + .seconds(10)
        while !condition() {
            guard ContinuousClock.now < deadline else { return XCTFail("Timed out: \(what)") }
            try await Task.sleep(for: .milliseconds(5))
        }
    }

    private func refresh(_ model: AidenWorkspaceGitModel, _ git: Git) async {
        await model.refresh(client: git.client, workspaceId: git.workspace, isCurrent: { true })
    }

    // MARK: Reading

    func testAFailedRefreshKeepsTheReviewAndSaysWhy() async throws {
        let git = try git()
        let model = AidenWorkspaceGitModel()
        await refresh(model, git)
        git.responder.fail(instanceId: git.instanceId, path: "\(git.root)/review", code: .timedOut)

        await refresh(model, git)

        XCTAssertEqual(model.review?.files.count, 2)
        XCTAssertNotNil(model.errorMessage)
        XCTAssertNotNil(model.loadFailure)
        XCTAssertFalse(model.isLoading)
    }

    /// The saved review shows while the Mac is away. Once the Mac answers and
    /// refuses, the saved one can't be vouched for.
    func testASavedReviewGoesOnceTheMacRefusesToReadIt() async throws {
        let git = try git()
        let scheduler = AidenHostConnectScheduler(
            registry: git.coordinator.hosts, pathChanges: AsyncStream { _ in }, maxConcurrentConnects: 2, probeTimeout: 30
        )
        await git.coordinator.start()
        await scheduler.foregrounded()
        let connection = try XCTUnwrap(git.coordinator.hosts.connection(for: git.instanceId))
        try await waitUntil("the Mac connects") { connection.connectionState == .connected }
        let target = AidenWorkspaceGitTarget(
            coordinator: git.coordinator, context: try git.coordinator.ownerContext(for: git.instanceId)
        )
        await AidenWorkspaceGitModel().refresh(on: target, workspaceId: git.workspace)
        for _ in 0..<500 {
            let saved = await git.coordinator.readSnapshotCache.load(
                AidenWorkspaceGitModel.CachedGitSummary.self, key: AidenReadSnapshotKey.gitSummary(workspaceId: git.workspace),
                instanceId: target.context.instanceId, deviceId: target.context.deviceId
            )
            if saved != nil { break }
            try await Task.sleep(for: .milliseconds(10))
        }

        let model = AidenWorkspaceGitModel()
        connection.adopt(connectionState: .offline(message: "Away"))
        await model.refresh(on: target, workspaceId: git.workspace)
        XCTAssertNotNil(model.review, "The saved review isn't shown while the Mac is away")
        XCTAssertFalse(model.canCommitReviewedChanges)

        connection.adopt(connectionState: .connected)
        git.responder.reply(
            instanceId: git.instanceId, path: "\(git.root)/review", status: 404,
            json: Data(#"{"error":{"code":"not_found","message":"Gone.","requestId":"r","retryable":false}}"#.utf8)
        )
        await model.refresh(on: target, workspaceId: git.workspace)

        XCTAssertNotNil(model.loadFailure)
        XCTAssertNil(model.review, "Files from an old visit show beside the refusal")
    }

    // MARK: Changing

    /// A switch made while a refresh is out must be followed by a read of its
    /// own: the one that was out may have been answered before the switch.
    func testAChangeDuringARefreshIsFollowedByItsOwnRead() async throws {
        let git = try git()
        let model = AidenWorkspaceGitModel()
        await refresh(model, git)
        let read = "GET \(git.root)/review"
        let before = git.count(read)
        let release = git.responder.hold(instanceId: git.instanceId, path: "\(git.root)/review")
        let refreshing = Task { await self.refresh(model, git) }
        try await waitUntil("the refresh asks") { git.count(read) == before + 1 }
        let switching = Task {
            await model.checkout(client: git.client, workspaceId: git.workspace, branch: "main", isCurrent: { true })
        }
        try await waitUntil("the switch is answered") { model.lastMessage != nil }
        release()
        await refreshing.value
        await switching.value

        XCTAssertEqual(git.count(read), before + 2, "The review still shows the branch from before the switch")
        XCTAssertFalse(model.isLoading)
    }

    func testARefreshEndingDoesNotFreeThePageWhileAChangeRuns() async throws {
        let git = try git()
        let model = AidenWorkspaceGitModel()
        await refresh(model, git)
        let read = "GET \(git.root)/review"
        let before = git.count(read)
        let releaseRead = git.responder.hold(instanceId: git.instanceId, path: "\(git.root)/review")
        let refreshing = Task { await self.refresh(model, git) }
        try await waitUntil("the refresh asks") { git.count(read) == before + 1 }
        let releaseSwitch = git.responder.hold(instanceId: git.instanceId, path: "\(git.root)/checkout")
        let switching = Task {
            await model.checkout(client: git.client, workspaceId: git.workspace, branch: "main", isCurrent: { true })
        }
        try await waitUntil("the switch goes out") { git.count("POST \(git.root)/checkout") == 1 }
        releaseRead()
        await refreshing.value

        XCTAssertTrue(model.isLoading, "Commit is offered while the branch is switching")
        XCTAssertFalse(model.canCommitReviewedChanges)
        releaseSwitch()
        await switching.value
        XCTAssertFalse(model.isLoading)
    }

    // MARK: Push

    func testAnEarlierAnswerCannotOpenThePushConfirmation() async throws {
        let git = try git()
        let model = AidenWorkspaceGitModel()
        await refresh(model, git)
        await model.preparePush(client: git.client, workspaceId: git.workspace, isCurrent: { true })
        XCTAssertEqual(model.pushCapability?.allowed, true)
        git.responder.fail(instanceId: git.instanceId, path: "\(git.root)/push-capability", code: .timedOut)

        await model.preparePush(client: git.client, workspaceId: git.workspace, isCurrent: { true })

        XCTAssertNotNil(model.errorMessage)
        XCTAssertNil(model.pushCapability, "Push would be confirmed on an answer from before the failure")
    }

}
