#if DEBUG
import XCTest
@testable import AidenOnTheGo

@MainActor
final class AidenDemoHostsTests: XCTestCase {
    private func client(
        for installation: AidenInstallation,
        responder: AidenDemoResponder
    ) -> AidenRemoteClient {
        AidenRemoteClient(
            endpoint: installation.endpoint,
            credential: "demo-test-credential",
            session: responder.session
        )
    }

    private func status(
        of path: String,
        instanceId: String,
        responder: AidenDemoResponder
    ) async throws -> Int {
        let url = try XCTUnwrap(URL(string: "https://\(instanceId).demo.invalid/api/aiden/v1\(path)"))
        let (_, response) = try await responder.session.data(for: URLRequest(url: url))
        return try XCTUnwrap(response as? HTTPURLResponse).statusCode
    }

    func testEveryScenarioServesRowsThatDecodeWithTheRealModels() async throws {
        for scenario in AidenDemoScenario.allCases {
            let responder = AidenDemoResponder()
            let coordinator = AidenDemoHosts.coordinator(scenario, responder: responder)
            let installations = coordinator.installationStore.installations
            XCTAssertFalse(installations.isEmpty, "\(scenario) has no machines")

            var servedMachines = 0
            for installation in installations {
                do {
                    let page = try await client(for: installation, responder: responder).chatSummaries()
                    servedMachines += 1
                    if scenario == .empty {
                        XCTAssertTrue(page.summaries.isEmpty, "\(scenario) must have no rows")
                    } else {
                        XCTAssertFalse(page.summaries.isEmpty, "\(scenario)/\(installation.instanceId) has no rows")
                    }
                } catch let error as URLError {
                    // An offline machine is the only acceptable failure.
                    XCTAssertEqual(error.code, .notConnectedToInternet, "\(scenario)/\(installation.instanceId)")
                }
            }
            XCTAssertGreaterThan(servedMachines, 0, "\(scenario) has no reachable machine")
        }
    }

    func testBusyScenarioCoversEveryRowStateTheInboxRenders() async throws {
        let responder = AidenDemoResponder()
        let coordinator = AidenDemoHosts.coordinator(.busy, responder: responder)
        let installation = try XCTUnwrap(coordinator.installationStore.activeInstallation)
        let page = try await client(for: installation, responder: responder).chatSummaries()

        XCTAssertGreaterThanOrEqual(page.summaries.count, 12)
        let states = Set(page.summaries.compactMap(\.rowState))
        XCTAssertEqual(states, [.needsApproval, .needsInput, .working, .idle])
        XCTAssertTrue(page.summaries.contains { $0.lastRunFailed })
        XCTAssertTrue(page.summaries.contains { $0.unread })
    }

    func testUnknownPathsAreRefusedSoNoEndpointGetsInvented() async throws {
        let responder = AidenDemoResponder()
        _ = AidenDemoHosts.coordinator(.one, responder: responder)

        let known = try await status(of: "/server", instanceId: "studio", responder: responder)
        XCTAssertEqual(known, 200)
        let unknown = try await status(of: "/no-such-endpoint", instanceId: "studio", responder: responder)
        XCTAssertEqual(unknown, 404)
        let unknownMachine = try await status(of: "/server", instanceId: "nobody", responder: responder)
        XCTAssertEqual(unknownMachine, 404)
    }

    func testFourScenarioHasOneOfflineMachine() async throws {
        let responder = AidenDemoResponder()
        let coordinator = AidenDemoHosts.coordinator(.four, responder: responder)
        let installations = coordinator.installationStore.installations
        XCTAssertEqual(Set(installations.map(\.instanceId)), ["studio", "laptop", "mini", "build"])
        XCTAssertEqual(
            Dictionary(uniqueKeysWithValues: installations.map { ($0.instanceId, $0.name) }),
            ["studio": "Studio Mac", "laptop": "Laptop", "mini": "Home Mini", "build": "Build Box"]
        )

        for installation in installations {
            let machine = client(for: installation, responder: responder)
            if installation.instanceId == "build" {
                do {
                    _ = try await machine.server()
                    XCTFail("The build machine must be offline")
                } catch let error as URLError {
                    XCTAssertEqual(error.code, .notConnectedToInternet)
                }
            } else {
                let server = try await machine.server()
                XCTAssertEqual(server.instanceId, installation.instanceId)
                XCTAssertEqual(server.name, installation.name)
            }
        }
    }

    func testOfflineMixHasTwoReachableAndTwoOfflineMachines() async throws {
        let responder = AidenDemoResponder()
        let coordinator = AidenDemoHosts.coordinator(.offlineMix, responder: responder)
        var reachable = Set<String>()
        for installation in coordinator.installationStore.installations {
            if (try? await client(for: installation, responder: responder).server()) != nil {
                reachable.insert(installation.instanceId)
            }
        }
        XCTAssertEqual(reachable, ["studio", "mini"])
    }

    func testOldHostAdvertisesNoFeaturesAndServesChatsThroughTheLegacyList() async throws {
        let responder = AidenDemoResponder()
        let coordinator = AidenDemoHosts.coordinator(.oldHost, responder: responder)
        let installation = try XCTUnwrap(coordinator.installationStore.activeInstallation)
        let machine = client(for: installation, responder: responder)

        let server = try await machine.server()
        XCTAssertNil(server.serverCapabilities)
        XCTAssertTrue(server.features.isEmpty)
        XCTAssertFalse(installation.isBotsEligible)

        let page = try await machine.preferredChatSummaries(advertised: false)
        XCTAssertFalse(page.summaries.isEmpty)
    }

    func testCoordinatorConnectsToTheFirstMachineThroughTheRealLaunchPath() async throws {
        let responder = AidenDemoResponder()
        let coordinator = AidenDemoHosts.coordinator(.four, responder: responder)
        XCTAssertEqual(coordinator.defaultInstanceId, "studio")

        await coordinator.start()

        XCTAssertEqual(coordinator.connectionState, .connected)
        XCTAssertEqual(coordinator.server?.name, "Studio Mac")
        XCTAssertFalse(coordinator.workspaces.isEmpty)
        let asked = responder.requests(instanceId: "studio")
        XCTAssertTrue(asked.contains("GET /server"))
        XCTAssertTrue(asked.contains("GET /workspaces"))
        // Only the selected machine is contacted on launch.
        XCTAssertTrue(responder.requests(instanceId: "build").isEmpty)
    }

    func testOfflineActiveMachineLandsOnAConnectionIssueNotPairing() async throws {
        let responder = AidenDemoResponder()
        let coordinator = AidenDemoHosts.coordinator(
            installations: [AidenDemoHosts.installation(instanceId: "build", name: "Build Box")],
            responder: responder
        )
        responder.fail(instanceId: "build", path: "/server", code: .notConnectedToInternet)

        await coordinator.start()

        guard case .offline = coordinator.connectionState else {
            return XCTFail("Expected offline, got \(coordinator.connectionState)")
        }
        XCTAssertEqual(coordinator.defaultInstanceId, "build", "An offline machine stays paired")
    }

    func testReplyOverridesTheDefaultAndRecordsTheRequest() async throws {
        let responder = AidenDemoResponder()
        let coordinator = AidenDemoHosts.coordinator(.one, responder: responder)
        let installation = try XCTUnwrap(coordinator.installationStore.activeInstallation)
        responder.reply(
            instanceId: "studio",
            method: "GET",
            path: "/chat-summaries",
            status: 200,
            json: Data(#"{"summaries":[]}"#.utf8)
        )

        let page = try await client(for: installation, responder: responder).chatSummaries()

        XCTAssertTrue(page.summaries.isEmpty)
        XCTAssertEqual(responder.requests(instanceId: "studio"), ["GET /chat-summaries"])
    }

    func testReplyKeepsAnswersForOtherMethodsOnTheSamePath() async throws {
        let responder = AidenDemoResponder()
        responder.reply(instanceId: "studio", method: "POST", path: "/widgets", status: 201, json: Data("{}".utf8))
        responder.reply(instanceId: "studio", method: "GET", path: "/widgets", status: 200, json: Data("{}".utf8))

        let url = try XCTUnwrap(URL(string: "https://studio.demo.invalid/api/aiden/v1/widgets"))
        var post = URLRequest(url: url)
        post.httpMethod = "POST"
        let (_, postResponse) = try await responder.session.data(for: post)
        XCTAssertEqual((postResponse as? HTTPURLResponse)?.statusCode, 201, "A later GET answer must not erase the POST answer")
        let (_, getResponse) = try await responder.session.data(for: URLRequest(url: url))
        XCTAssertEqual((getResponse as? HTTPURLResponse)?.statusCode, 200)

        // A second answer for the same method still replaces the first.
        responder.reply(instanceId: "studio", method: "POST", path: "/widgets", status: 409, json: Data("{}".utf8))
        let (_, replaced) = try await responder.session.data(for: post)
        XCTAssertEqual((replaced as? HTTPURLResponse)?.statusCode, 409)
        let (_, untouched) = try await responder.session.data(for: URLRequest(url: url))
        XCTAssertEqual((untouched as? HTTPURLResponse)?.statusCode, 200)
    }

    func testFailStillReplacesEveryMethodOnThePath() async throws {
        let responder = AidenDemoResponder()
        responder.reply(instanceId: "studio", method: "POST", path: "/widgets", status: 201, json: Data("{}".utf8))
        responder.reply(instanceId: "studio", method: "GET", path: "/widgets", status: 200, json: Data("{}".utf8))
        responder.fail(instanceId: "studio", path: "/widgets", code: .timedOut)

        let url = try XCTUnwrap(URL(string: "https://studio.demo.invalid/api/aiden/v1/widgets"))
        var post = URLRequest(url: url)
        post.httpMethod = "POST"
        for request in [post, URLRequest(url: url)] {
            do {
                _ = try await responder.session.data(for: request)
                XCTFail("\(request.httpMethod ?? "GET") should have failed")
            } catch let error as URLError {
                XCTAssertEqual(error.code, .timedOut)
            }
        }
    }

    func testTwoDemoCoordinatorsDoNotShareArchiveState() throws {
        let first = AidenDemoHosts.coordinator(.one, responder: AidenDemoResponder())
        first.workspaceArchiveStore.archive(workspaceID: "workspace_notes", instanceID: "studio")
        XCTAssertTrue(first.workspaceArchiveStore.isArchived(workspaceID: "workspace_notes", instanceID: "studio"))

        // Building another coordinator must not wipe, or inherit, the first one's state.
        let second = AidenDemoHosts.coordinator(.one, responder: AidenDemoResponder())
        XCTAssertFalse(second.workspaceArchiveStore.isArchived(workspaceID: "workspace_notes", instanceID: "studio"))
        XCTAssertTrue(
            first.workspaceArchiveStore.isArchived(workspaceID: "workspace_notes", instanceID: "studio"),
            "A second coordinator must not clear the first one's archive"
        )

        second.workspaceArchiveStore.archive(workspaceID: "workspace_app", instanceID: "studio")
        XCTAssertFalse(first.workspaceArchiveStore.isArchived(workspaceID: "workspace_app", instanceID: "studio"))
    }

    func testTwoDemoCoordinatorsDoNotShareDefaultsOnDisk() {
        // The archive store keeps its snapshot in the defaults it is given. What
        // the first coordinator saved must survive building a second one.
        let first = AidenDemoHosts.isolatedDefaults()
        first.set("kept", forKey: "demo.marker")
        let second = AidenDemoHosts.isolatedDefaults()

        XCTAssertEqual(first.string(forKey: "demo.marker"), "kept", "Building a second coordinator wiped the first")
        XCTAssertNil(second.string(forKey: "demo.marker"), "The second coordinator inherited the first one's state")
        second.set("other", forKey: "demo.marker")
        XCTAssertEqual(first.string(forKey: "demo.marker"), "kept")
    }

    func testEveryChatRowOpensWithAConversationThatDecodes() async throws {
        for scenario in [AidenDemoScenario.one, .busy, .oldHost] {
            let responder = AidenDemoResponder()
            let coordinator = AidenDemoHosts.coordinator(scenario, responder: responder)
            let installation = try XCTUnwrap(coordinator.installationStore.activeInstallation)
            let machine = client(for: installation, responder: responder)
            let rows = try await machine.preferredChatSummaries(advertised: installation.serverCapabilities != nil).summaries
            XCTAssertFalse(rows.isEmpty, "\(scenario)")

            for row in rows {
                let chat = try await machine.chat(id: row.id)
                XCTAssertEqual(chat.title, row.title, "\(scenario)/\(row.id)")
                XCTAssertGreaterThanOrEqual(chat.messages.count, 2, "\(scenario)/\(row.id) needs a user and an assistant message")
            }
        }
    }

    func testDemoBotOpensWithASessionThatDecodes() async throws {
        let responder = AidenDemoResponder()
        let coordinator = AidenDemoHosts.coordinator(.one, responder: responder)
        let installation = try XCTUnwrap(coordinator.installationStore.activeInstallation)
        let machine = client(for: installation, responder: responder)

        let bots = try await machine.bots().bots
        let bot = try XCTUnwrap(bots.first)
        XCTAssertEqual(bots.count, 1)
        let detail = try await machine.bot(id: bot.id)
        XCTAssertEqual(detail.name, bot.name)
        let session = try await machine.botSession(botId: bot.id)
        XCTAssertFalse(session.entries.isEmpty)
    }

    func testDemoBotMemoryPageLoadsBothGroupsAndForgetAllEmptiesIt() async throws {
        let responder = AidenDemoResponder()
        let coordinator = AidenDemoHosts.coordinator(.one, responder: responder)
        let installation = try XCTUnwrap(coordinator.installationStore.activeInstallation)
        let machine = client(for: installation, responder: responder)
        let bots = try await machine.bots().bots
        let bot = try XCTUnwrap(bots.first)
        let model = AidenBotMemoryModel(botID: bot.id, botName: bot.name, transport: machine)

        await model.load()

        XCTAssertNil(model.loadError, "The demo Bot's memory did not decode")
        let memory = try XCTUnwrap(model.memory)
        XCTAssertTrue(memory.readable)
        XCTAssertFalse(memory.user.entries.isEmpty)
        XCTAssertFalse(memory.memory.entries.isEmpty)
        let longest = memory.memory.entries.map(\.text.count).max() ?? 0
        XCTAssertGreaterThan(longest, AidenBotMemoryWire.maxEntryLength * 4 / 5, "No entry near the length limit")

        let forgot = await model.erase()

        XCTAssertTrue(forgot)
        XCTAssertNil(model.errorMessage)
        XCTAssertEqual(model.memory?.entryCount, 0)
    }

    func testDemoBotMemoryEditsChangeOnlyTheEntryTheyName() async throws {
        let responder = AidenDemoResponder()
        let coordinator = AidenDemoHosts.coordinator(.one, responder: responder)
        let installation = try XCTUnwrap(coordinator.installationStore.activeInstallation)
        let machine = client(for: installation, responder: responder)
        let bots = try await machine.bots().bots
        let bot = try XCTUnwrap(bots.first)
        let model = AidenBotMemoryModel(botID: bot.id, botName: bot.name, transport: machine)
        _ = await model.load()
        let start = try XCTUnwrap(model.memory)
        let removed = try XCTUnwrap(start.user.entries.first)
        let rewritten = try XCTUnwrap(start.memory.entries.first)

        await model.delete(target: .user, entryId: removed.id)
        let failure = await model.save(target: .memory, entryId: rewritten.id, text: "Meal plan is vegan on weekdays.")

        XCTAssertNil(model.errorMessage)
        XCTAssertNil(failure)
        // A second reader sees the Mac's view, not this page's optimistic one.
        let reread = try await machine.botMemory(botId: bot.id)
        XCTAssertEqual(reread.user.entries.map(\.id), start.user.entries.dropFirst().map(\.id))
        XCTAssertEqual(reread.memory.entries.count, start.memory.entries.count)
        XCTAssertEqual(reread.memory.entries.first?.text, "Meal plan is vegan on weekdays.")
        XCTAssertNotEqual(reread.memory.entries.first?.id, rewritten.id, "A rewritten entry gets a new id, as on a Mac")
        XCTAssertEqual(Array(reread.memory.entries.dropFirst()), Array(start.memory.entries.dropFirst()))
        XCTAssertNotEqual(reread.revision, start.revision)
        XCTAssertEqual(model.memory, reread, "The page shows the Mac's answer, new id included")

        await model.delete(target: .user, entryId: removed.id)

        XCTAssertEqual(model.errorMessage, AidenBotMemoryCopy.entryChanged, "A deleted entry can't be deleted twice")
        XCTAssertEqual(model.memory, reread)

        let stale = await model.save(target: .memory, entryId: rewritten.id, text: "Meal plan is vegan every day.")

        XCTAssertEqual(stale, AidenBotMemoryCopy.entryChanged, "The old id no longer names an entry")
        XCTAssertEqual(model.memory, reread)

        // A retried request (same key) gets its first answer back and isn't applied again.
        let second = try XCTUnwrap(reread.memory.entries.dropFirst().first)
        let key = UUID()
        let removal = AidenBotMemoryEditRequest(edit: try .removing(target: .memory, entryId: second.id))
        let first = try await machine.editBotMemory(botId: bot.id, request: removal, idempotencyKey: key)
        let retried = try await machine.editBotMemory(botId: bot.id, request: removal, idempotencyKey: key)
        XCTAssertEqual(retried, first)
        XCTAssertEqual(first.memory.entries.count, reread.memory.entries.count - 1)
        do {
            _ = try await machine.editBotMemory(botId: bot.id, request: removal, idempotencyKey: UUID())
            XCTFail("A new key applies the edit again, and the entry is gone")
        } catch {
            XCTAssertEqual(AidenBotMemoryEditFailure(error), .entryNotFound)
        }
        _ = await model.load()

        let forgot = await model.erase()

        XCTAssertTrue(forgot)
        let cleared = try await machine.botMemory(botId: bot.id)
        XCTAssertEqual(cleared.entryCount, 0)
        XCTAssertEqual(cleared.user.usedChars + cleared.memory.usedChars, 0)
    }

    func testSettingsScreenCanReadMemorySettings() async throws {
        let responder = AidenDemoResponder()
        let coordinator = AidenDemoHosts.coordinator(.one, responder: responder)
        let installation = try XCTUnwrap(coordinator.installationStore.activeInstallation)

        let settings = try await client(for: installation, responder: responder).memorySettings()

        XCTAssertTrue(settings.enabled)
    }

    func testEmptyScenarioHasNoBotSoTheEmptyStateCanBeCaptured() async throws {
        let responder = AidenDemoResponder()
        let coordinator = AidenDemoHosts.coordinator(.empty, responder: responder)
        let installation = try XCTUnwrap(coordinator.installationStore.activeInstallation)

        let bots = try await client(for: installation, responder: responder).bots().bots
        XCTAssertTrue(bots.isEmpty)
    }

    func testHeldRequestStaysPendingUntilReleased() async throws {
        let responder = AidenDemoResponder()
        let coordinator = AidenDemoHosts.coordinator(.one, responder: responder)
        let installation = try XCTUnwrap(coordinator.installationStore.activeInstallation)
        let release = responder.hold(instanceId: "studio", path: "/server")
        let machine = client(for: installation, responder: responder)

        let finished = LockedFlag()
        let task = Task {
            let server = try await machine.server()
            finished.set()
            return server
        }
        let deadline = Date().addingTimeInterval(30)
        while responder.requests(instanceId: "studio").isEmpty, Date() < deadline {
            try await Task.sleep(nanoseconds: 10_000_000)
        }
        XCTAssertEqual(responder.requests(instanceId: "studio"), ["GET /server"])
        // Logged is not held: give a broken hold time to finish the request.
        try await Task.sleep(nanoseconds: 200_000_000)
        XCTAssertFalse(finished.value, "A held request must not complete")

        release()
        let server = try await task.value
        XCTAssertEqual(server.instanceId, "studio")
        XCTAssertTrue(finished.value)
    }

    func testScenarioArgumentIsParsedFromLaunchArguments() {
        XCTAssertEqual(
            AidenDemoScenario.requested(in: ["Aiden", "-AidenDemoScenario", "offline-mix"]),
            .offlineMix
        )
        XCTAssertEqual(
            AidenDemoScenario.requested(in: ["-AidenDemoScenario", "old-host", "-other", "x"]),
            .oldHost
        )
        XCTAssertNil(AidenDemoScenario.requested(in: ["Aiden", "-AidenInboxFixture"]))
    }

    // MARK: Full scenario

    /// Every screen the full scenario feeds decodes through the real client
    /// and its validators, on both machines, and the answers agree with each
    /// other the way one Mac's would: a routine the feed reports opens in its
    /// Bot's routines, a run alert is the same run as in the task's history,
    /// a task's script and MCP servers are offered, a diff opens from the
    /// review's own snapshot, and every worktree is a listed workspace.
    func testFullScenarioFeedsEveryScreenThroughTheRealClient() async throws {
        let responder = AidenDemoResponder()
        let coordinator = AidenDemoHosts.coordinator(.full, responder: responder)
        let installations = coordinator.installationStore.installations
        XCTAssertEqual(installations.count, 2)
        var runningBotNames: Set<String> = []

        for installation in installations {
            let label = installation.instanceId
            let client = client(for: installation, responder: responder)

            let bots = try await client.bots().bots
            XCTAssertEqual(bots.count, 2, label)
            let running = try XCTUnwrap(bots.first { $0.sessionState == .running }, "\(label): no running Bot")
            runningBotNames.insert(running.name)
            for bot in bots {
                let detail = try await client.bot(id: bot.id)
                XCTAssertEqual(detail.id, bot.id, label)
                let memory = try await client.botMemory(botId: bot.id)
                XCTAssertTrue(memory.readable, label)
                XCTAssertFalse(memory.memory.entries.isEmpty, "\(label)/\(bot.id)")
                XCTAssertFalse(memory.memory.overBudget || memory.user.overBudget, "\(label)/\(bot.id)")
            }
            let session = try await client.botSession(botId: running.id)
            XCTAssertEqual(session.stateView.state, .running, label)
            XCTAssertNotNil(session.partial, label)
            let conversations = try await client.botConversations().conversations
            XCTAssertTrue(Set(bots.map(\.id)).isSubset(of: Set(conversations.map(\.botId))), "\(label): every Bot has a chat")

            // The running Bot's stream opens with a snapshot and stays open.
            let events = EventLog()
            let watch = Task {
                for try await event in client.botSessionEvents(botId: running.id) { await events.append(event.kind) }
            }
            let deadline = Date().addingTimeInterval(30)
            while await events.kinds.isEmpty, Date() < deadline { try await Task.sleep(nanoseconds: 10_000_000) }
            try await Task.sleep(nanoseconds: 300_000_000)
            let kinds = await events.kinds
            watch.cancel()
            XCTAssertEqual(kinds.count, 1, "\(label): one snapshot, then the stream stays open with no reconnect")
            guard case .snapshot(let snapshot)? = kinds.first else { return XCTFail("\(label): first frame is not a snapshot") }
            XCTAssertEqual(snapshot.stateView.state, .running, label)

            // A routine the feed reports opens in its Bot's routines.
            let feed = try await client.botRoutineNotifications(since: nil).notifications
            XCTAssertEqual(Set(feed.map(\.botId)), Set(bots.map(\.id)), label)
            XCTAssertTrue(feed.allSatisfy { !$0.preview.isEmpty }, "\(label): every routine result has a preview")
            for item in feed {
                let routines = try await client.botRoutines(botId: item.botId)
                XCTAssertTrue(routines.contains { $0.id == item.routineId }, "\(label)/\(item.id)")
            }
            let oldest = try XCTUnwrap(feed.min { $0.finishedAt.date < $1.finishedAt.date })
            let newer = try await client.botRoutineNotifications(since: oldest.finishedAt.rawValue).notifications
            XCTAssertEqual(Set(newer.map(\.id)), Set(feed.filter { $0.finishedAt.date > oldest.finishedAt.date }.map(\.id)), label)

            let workspaces = try await client.workspaces()
            XCTAssertTrue(workspaces.contains { $0.id == AidenDemoFull.archivedWorkspaceId }, label)

            let tasks = try await client.scheduledTasks()
            XCTAssertEqual(Set(tasks.map(\.mode)), [.llm, .script], label)
            let scripts = Set(try await client.scheduledScripts(workspaceId: nil).map(\.id))
            let servers = Set(try await client.scheduledMcpServers().map(\.id))
            var runsById: [String: AidenScheduledRun] = [:]
            for task in tasks {
                let fetched = try await client.scheduledTask(id: task.id)
                XCTAssertEqual(fetched, task)
                let runs = try await client.scheduledRuns(taskId: task.id)
                XCTAssertFalse(runs.isEmpty, "\(label)/\(task.id)")
                XCTAssertTrue(runs.allSatisfy { $0.finishedAt != nil }, "\(label)/\(task.id): the history lists finished runs only")
                XCTAssertEqual(task.lastRunAt, runs.compactMap(\.finishedAt).max(), "\(label)/\(task.id): the last run is in the history")
                for run in runs { runsById[run.id] = run }
                if let scriptId = task.scriptId { XCTAssertTrue(scripts.contains(scriptId), task.id) }
                XCTAssertTrue(Set(task.mcpServerIds ?? []).isSubset(of: servers), task.id)
            }
            let alerts = try await client.scheduledRunNotifications().notifications
            XCTAssertFalse(alerts.isEmpty, label)
            for alert in alerts {
                let run = try XCTUnwrap(runsById[alert.id], "\(label)/\(alert.id): an alert is a run in its task's history")
                XCTAssertEqual(run.taskId, alert.taskId, alert.id)
                XCTAssertEqual(run.finishedAt, alert.finishedAt, alert.id)
                XCTAssertEqual(run.summary, alert.summary, alert.id)
                XCTAssertEqual(alert.taskName, tasks.first { $0.id == alert.taskId }?.name, alert.id)
            }
            let middle = alerts[alerts.count / 2].finishedAt
            let sinceMiddle = try await client.scheduledRunNotifications(since: middle).notifications
            XCTAssertEqual(Set(sinceMiddle.map(\.id)), Set(alerts.filter { $0.finishedAt >= middle }.map(\.id)), label)
            let settings = try await client.scheduledSettings()
            XCTAssertNotNil(TimeZone(identifier: settings.defaultTimezone), label)

            let workspace = AidenDemoFull.gitWorkspaceId
            let review = try await client.gitReview(workspaceId: workspace)
            XCTAssertEqual(review.capability?.allowed, true, "\(label): the review's changes can be committed")
            guard case .review(let changes) = review.result else { return XCTFail("\(label): no review") }
            XCTAssertEqual(changes.files.count, changes.uncommitted, label)
            let first = try XCTUnwrap(changes.files.first)
            let diff = try await client.gitDiff(
                workspaceId: workspace,
                snapshotId: try XCTUnwrap(review.snapshotId),
                fileId: first.id
            )
            guard case .diff(let shown) = diff.result else { return XCTFail("\(label): no diff") }
            XCTAssertEqual(shown.displayPath, first.displayPath, label)
            let branchResult = try await client.gitBranches(workspaceId: workspace)
            XCTAssertEqual(branchResult.capability?.allowed, true, label)
            guard case .branches(let branches) = branchResult.result else { return XCTFail("\(label): no branches") }
            XCTAssertTrue(branches.branches.contains(branches.current), label)
            XCTAssertEqual(branches.current, changes.branch, label)
            guard case .pushCapability(let push) = try await client.gitPushCapability(workspaceId: workspace).result else {
                return XCTFail("\(label): no push capability")
            }
            XCTAssertTrue(push.allowed, label)
            guard case .worktrees(let worktrees) = try await client.gitWorktrees(workspaceId: workspace).result else {
                return XCTFail("\(label): no worktrees")
            }
            XCTAssertTrue(worktrees.worktrees.contains { $0.branch == changes.branch }, label)
            for worktree in worktrees.worktrees {
                XCTAssertTrue(workspaces.contains { $0.id == worktree.id }, "\(label)/\(worktree.id): a worktree opens as a workspace")
            }
        }
        XCTAssertEqual(runningBotNames.count, installations.count, "Each machine runs its own Bot, so a wrong-host answer shows")
    }

    /// Usage reads like a real Mac's summary in every range: totals are the
    /// sum of the listed days and of the models, days are sparse, in order and
    /// inside the range, and streaks agree with the active days.
    func testBotWorkAnswersWithTheRealShapes() async throws {
        let responder = AidenDemoResponder()
        let coordinator = AidenDemoHosts.coordinator(.full, responder: responder)
        let installation = try XCTUnwrap(coordinator.installationStore.installations.first { $0.instanceId == "studio" })
        let routine: [String: Any] = [
            "id": "routine_brief", "botId": "bot_scout", "name": "Brief", "message": "Brief me.",
            "schedule": ["kind": "daily", "time": "08:00"], "timezone": "UTC", "label": "Every day at 8:00 AM",
            "enabled": true, "updatedAt": "2026-12-01T08:00:00.000Z", "revision": "routine_revision_1",
        ]
        AidenDemoBotWork.register(
            instanceId: "studio", botIds: ["bot_scout"], routines: ["bot_scout": [routine]], responder: responder
        )
        let client = client(for: installation, responder: responder)

        let created = try await client.createBotRoutine(
            botId: "bot_scout",
            request: AidenBotRoutineCreateRequest(name: "Wrap-up", schedule: .weekly(days: [1, 5], time: "18:00"), message: "Wrap up."),
            idempotencyKey: UUID()
        )
        let renamed = try await client.updateBotRoutine(
            botId: "bot_scout", routineId: created.id, revision: created.revision,
            request: AidenBotRoutineUpdateRequest(name: "Evening")
        )
        XCTAssertEqual(renamed.name, "Evening")
        XCTAssertEqual(renamed.message, "Wrap up.", "A change keeps what it doesn't name")
        try await client.deleteBotRoutine(botId: "bot_scout", routineId: created.id, revision: renamed.revision)
        let routines = try await client.botRoutines(botId: "bot_scout")
        XCTAssertEqual(routines.map(\.id), ["routine_brief"])

        let directory = try await client.routineModelDirectory(botId: "bot_scout")
        XCTAssertEqual(directory.routines.count, 3)
        let settings = try await client.routineModelSettings(botId: "bot_scout", routineId: "routine_brief")
        let catalog = try await client.routineModelCatalog(botId: "bot_scout", routineId: "routine_brief")
        let runs = try await client.routineModelRuns(botId: "bot_scout", routineId: "routine_brief")
        XCTAssertEqual(settings.selection, .inherit)
        XCTAssertEqual(catalog.providers.count, 3)
        XCTAssertEqual(runs.count, 3)

        let choices = try await client.discoverBotWatchSources(botId: "bot_scout").choices
        let mutationId = UUID()
        let watch = try await client.saveBotWatch(botId: "bot_scout", id: nil, request: AidenBotWatchSaveRequest(
            name: "Invoices", prompt: "Tell me what is due.", condition: .email(sender: nil, subject: "invoice", unreadOnly: true),
            everyMinutes: 30, sourceChoiceId: choices.first?.id, expectedRevision: nil, mutationId: mutationId
        ))
        let paused = try await client.setBotWatchEnabled(botId: "bot_scout", id: watch.id, request: .init(
            expectedRevision: watch.revision, mutationId: UUID(), enabled: false
        ))
        XCTAssertEqual(paused.state, .paused)
        let removal = try await client.removeBotWatch(botId: "bot_scout", id: watch.id, request: .init(
            expectedRevision: paused.revision, mutationId: UUID()
        ))
        XCTAssertTrue(removal.removed)
        let watches = try await client.botWatches(botId: "bot_scout").watches
        XCTAssertEqual(watches.count, 2)

        let work = try await client.botOpenWork(botId: "bot_scout")
        let item = try XCTUnwrap(work.items.first)
        let done = try AidenOpenWorkMutation(action: .edit, expectedRevision: item.revision, id: item.id, patch: .init(state: .done))
        guard case .accepted(let receipt) = try await client.mutateBotOpenWork(botId: "bot_scout", mutation: done) else {
            return XCTFail("The change was refused")
        }
        XCTAssertEqual(receipt.snapshot.items.first?.state, .done)
        XCTAssertEqual(receipt.snapshot.undo.count, 1)

        let files = try await client.botConversationFiles(chatId: "chat_bot_scout").entries.filter { $0.kind == .file }
        let document = try await client.botConversationFile(chatId: "chat_bot_scout", fileId: try XCTUnwrap(files.first).id)
        let saved = try await client.writeBotConversationFile(
            chatId: "chat_bot_scout", fileId: document.id, content: "New words", expectedVersion: document.version
        )
        XCTAssertEqual(saved.content, "New words")
    }

    func testFullScenarioUsageTotalsAgreeWithItsDaysInEveryRange() async throws {
        let responder = AidenDemoResponder()
        let coordinator = AidenDemoHosts.coordinator(.full, responder: responder)
        var requestsByMachine: [String: Int] = [:]
        for installation in coordinator.installationStore.installations {
            let client = client(for: installation, responder: responder)
            var previousDays = 0
            for range in ["7d", "30d", "90d", "1y", "all"] {
                let label = "\(installation.instanceId)/\(range)"
                let usage = try await client.usage(range: range)
                XCTAssertEqual(usage.range, range, label)
                let totals = usage.totals
                XCTAssertEqual(totals.requests, usage.days.reduce(0) { $0 + $1.requests }, label)
                XCTAssertEqual(totals.tokens.total, usage.days.reduce(0) { $0 + $1.tokens.total }, label)
                XCTAssertEqual(totals.hostedCostUsd, usage.days.reduce(0) { $0 + $1.hostedCostUsd }, accuracy: 0.0001, label)
                XCTAssertEqual(totals.requests, usage.models.reduce(0) { $0 + $1.requests }, label)
                XCTAssertEqual(totals.localRequests, usage.models.filter(\.local).reduce(0) { $0 + $1.requests }, label)
                XCTAssertEqual(
                    totals.requests,
                    totals.completedRequests + totals.failedRequests + totals.cancelledRequests,
                    label
                )
                XCTAssertEqual(totals.activeDays, usage.days.filter { $0.requests > 0 }.count, label)
                XCTAssertEqual(usage.days.map(\.date), usage.days.map(\.date).sorted(), label)
                XCTAssertEqual(Set(usage.days.map(\.date)).count, usage.days.count, label)
                XCTAssertTrue(usage.days.allSatisfy { $0.date >= usage.startDate && $0.date <= usage.endDate }, label)
                XCTAssertEqual(usage.models.map(\.requests), usage.models.map(\.requests).sorted(by: >), label)
                XCTAssertGreaterThan(totals.currentStreak, 0, label)
                XCTAssertGreaterThanOrEqual(totals.longestStreak, totals.currentStreak, label)
                XCTAssertLessThanOrEqual(totals.longestStreak, totals.activeDays, label)
                XCTAssertGreaterThanOrEqual(usage.days.count, previousDays, "\(label): a longer range lists fewer days")
                previousDays = usage.days.count
                if range == "7d" { XCTAssertLessThanOrEqual(usage.days.count, 7, label) }
                if range == "all" {
                    XCTAssertEqual(usage.startDate, usage.days.first?.date, label)
                    XCTAssertLessThan(usage.days.count, 120, "\(label): the history has gaps")
                    requestsByMachine[installation.instanceId] = totals.requests
                }
            }
        }
        XCTAssertEqual(Set(requestsByMachine.values).count, 2, "two machines must not show the same usage")
    }

}

private actor EventLog {
    private(set) var kinds: [AidenBotSessionEvent.Kind] = []

    func append(_ kind: AidenBotSessionEvent.Kind) { kinds.append(kind) }
}

private final class LockedFlag: @unchecked Sendable {
    private let lock = NSLock()
    private var flag = false

    var value: Bool {
        lock.lock()
        defer { lock.unlock() }
        return flag
    }

    func set() {
        lock.lock()
        flag = true
        lock.unlock()
    }
}
#endif
