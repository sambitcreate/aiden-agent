#if DEBUG
    import XCTest
    @testable import AidenOnTheGo

    /// The New chat sheet: what it offers on a machine, and what Start chat
    /// makes there. The flow runs over the demo machines, so every request is
    /// one the contract has.
    @MainActor
    final class AidenNewChatSheetTests: XCTestCase {
        private var responder = AidenDemoResponder()
        private var preferences: AidenMachinePreferencesStore!
        private var coordinator: AidenRemoteCoordinator!

        override func setUp() async throws {
            responder = AidenDemoResponder()
            preferences = AidenMachinePreferencesStore(defaults: AidenDemoHosts.isolatedDefaults())
            coordinator = makeCoordinator([
                AidenDemoHosts.installation(instanceId: "studio", name: "Studio"),
                AidenDemoHosts.installation(instanceId: "laptop", name: "Laptop"),
            ])
        }

        private func makeCoordinator(_ installations: [AidenInstallation]) -> AidenRemoteCoordinator {
            AidenDemoHosts.coordinator(
                installations: installations, responder: responder, machinePreferences: preferences)
        }

        private func connectAll() async {
            for connection in coordinator.hosts.ordered { await connection.connect() }
        }

        private func flow(
            modelPreferences: AidenModelPreferenceStore = AidenModelPreferenceStore(
                defaults: AidenDemoHosts.isolatedDefaults()),
            onCreated: @escaping @MainActor (AidenHostObjectID) -> Void = { _ in }
        ) -> AidenNewWorkChatFlow {
            AidenNewWorkChatFlow(
                coordinator: coordinator,
                preferences: preferences,
                readinessWait: .seconds(30),
                draftStore: .shared,
                modelPreferences: modelPreferences,
                onCreated: { _, id, _ in onCreated(id) }
            )
        }

        private func workspace(
            _ id: String,
            updated: String = "2026-08-19T19:00:00.000Z",
            permission: String = "ask",
            home: Bool = false
        ) throws -> AidenWorkspace {
            try AidenRemoteJSONDecoder.decode(
                AidenWorkspace.self,
                from: Data(
                    workspaceJSON(
                        id, updated: updated, permission: permission, home: home
                    ).utf8))
        }

        private func workspaceJSON(
            _ id: String,
            updated: String = "2026-08-19T19:00:00.000Z",
            permission: String = "ask",
            home: Bool = false
        ) -> String {
            """
            {"id":"\(id)","name":"\(id)","permission":"\(permission)","memoryEnabled":true,"hasFolder":\(!home),
            "isManagedWorktree":false,\(home ? "\"noWorkspace\":true," : "")"createdAt":"2026-08-19T19:00:00.000Z",
            "updatedAt":"\(updated)","revision":"workspace_revision_1"}
            """
        }

        private func replyToNewChat(on instanceId: String, workspaceId: String) {
            responder.reply(
                instanceId: instanceId, method: "POST", path: "/chats", status: 201,
                json: Data(
                    """
                    {"id":"chat_new_\(instanceId)","workspaceId":"\(workspaceId)","title":"New chat","messages":[],
                    "createdAt":"2026-08-19T19:00:00.000Z","updatedAt":"2026-08-19T19:00:00.000Z","revision":"chat_revision_1"}
                    """.utf8))
        }

        /// The workspace each `POST /chats` on the machine asked for, oldest first.
        private func newChatWorkspaces(on instanceId: String) -> [String?] {
            responder.postBodies(instanceId: instanceId, path: "/chats").map { body in
                (try? JSONSerialization.jsonObject(with: body) as? [String: Any])?["workspaceId"] as? String
            }
        }

        private func requests(_ request: String, on instanceId: String) -> Int {
            responder.requests(instanceId: instanceId).filter { $0 == request }.count
        }

        // MARK: What the sheet offers

        func testTheRecentsAreTheLatestThreeAndTheRestWaitInAllWorkspaces() throws {
            let home = try workspace("default", home: true)
            let existing = try [
                workspace("old", updated: "2026-08-01T10:00:00.000Z"),
                workspace("newest", updated: "2026-08-20T10:00:00.000Z"),
                workspace("middle", updated: "2026-08-10T10:00:00.000Z"),
                workspace("recent", updated: "2026-08-15T10:00:00.000Z"),
            ]

            let choices = AidenNewChatChoices(listed: [home] + existing, existing: existing)

            XCTAssertEqual(choices.recents.map(\.id), ["newest", "recent", "middle"])
            XCTAssertTrue(choices.hasMore)
            XCTAssertEqual(choices.allWorkspaces.map(\.id), ["newest", "recent", "middle", "old"])
            XCTAssertEqual(
                choices.destinations,
                [
                    .justChat, .workspace(id: "newest"), .workspace(id: "recent"), .workspace(id: "middle"),
                    .newWorkspace, .scratch,
                ])
            XCTAssertEqual(choices.defaultDestination, .justChat)
        }

        func testAWorkspacePickedFromAllWorkspacesJoinsTheRecents() throws {
            let existing = try [
                workspace("a", updated: "2026-08-20T10:00:00.000Z"),
                workspace("b", updated: "2026-08-19T10:00:00.000Z"),
                workspace("c", updated: "2026-08-18T10:00:00.000Z"),
                workspace("d", updated: "2026-08-01T10:00:00.000Z"),
            ]

            let choices = AidenNewChatChoices(listed: existing, existing: existing, pinned: "d")

            XCTAssertEqual(choices.recents.map(\.id), ["a", "b", "c", "d"])
            XCTAssertEqual(choices.resolving(.workspace(id: "d")), .workspace(id: "d"))
        }

        func testWithoutAChatsHomeTheSheetStartsOnTheLatestWorkspaceThenScratch() throws {
            let existing = try [workspace("only")]

            let withWorkspace = AidenNewChatChoices(listed: existing, existing: existing)
            XCTAssertFalse(withWorkspace.destinations.contains(.justChat))
            XCTAssertEqual(withWorkspace.defaultDestination, .workspace(id: "only"))
            XCTAssertFalse(withWorkspace.hasMore)

            let empty = AidenNewChatChoices(listed: [], existing: [])
            XCTAssertEqual(empty.destinations, [.newWorkspace, .scratch])
            XCTAssertEqual(empty.defaultDestination, .scratch)
        }

        func testANewWorkspaceChatStartsOnTheLatestWorkspaceOrNamingOne() throws {
            let home = try workspace("default", home: true)
            let existing = try [
                workspace("older", updated: "2026-08-01T10:00:00.000Z"),
                workspace("latest", updated: "2026-08-20T10:00:00.000Z"),
            ]

            XCTAssertEqual(
                AidenNewChatChoices(listed: [home] + existing, existing: existing).workspaceDestination,
                .workspace(id: "latest"))
            XCTAssertEqual(AidenNewChatChoices(listed: [home], existing: []).workspaceDestination, .newWorkspace)
        }

        func testTheDocksNewChatsOpenTheNewChatSheet() async throws {
            await connectAll()
            let flow = flow()

            AidenDockRecents.start(.newWorkspaceChat, with: flow)
            XCTAssertTrue(flow.isShowingNewChat)
            XCTAssertTrue(flow.newChatStartsInWorkspace)

            flow.isShowingNewChat = false
            AidenDockRecents.start(.newChat, with: flow)
            XCTAssertTrue(flow.isShowingNewChat)
            XCTAssertFalse(flow.newChatStartsInWorkspace, "A plain new chat starts on Just chat")
            XCTAssertEqual(newChatWorkspaces(on: "studio"), [], "Opening the sheet starts nothing")
        }

        func testAChoiceTheMachineStopsOfferingFallsBackToTheDefault() throws {
            let home = try workspace("default", home: true)
            let choices = AidenNewChatChoices(listed: [home], existing: [])

            XCTAssertEqual(choices.resolving(.workspace(id: "gone")), .justChat)
            XCTAssertEqual(choices.resolving(nil), .justChat)
            XCTAssertEqual(choices.resolving(.scratch), .scratch)
        }

        func testANewWorkspaceNeedsANameAndEverythingElseStartsAtOnce() throws {
            let existing = try [workspace("one")]
            let choices = AidenNewChatChoices(listed: existing, existing: existing)

            XCTAssertFalse(choices.canStart(.newWorkspace, workspaceName: "   "))
            XCTAssertTrue(choices.canStart(.newWorkspace, workspaceName: " Launch "))
            XCTAssertTrue(choices.canStart(.workspace(id: "one"), workspaceName: ""))
            XCTAssertTrue(choices.canStart(.scratch, workspaceName: ""))
            XCTAssertFalse(choices.canStart(.workspace(id: "missing"), workspaceName: ""))
            XCTAssertFalse(choices.canStart(.justChat, workspaceName: ""), "No Chats home is listed")
        }

        func testThePermissionChipShowsTheWorkspacesOwnOrWhatANewOneGets() throws {
            let home = try workspace("default", permission: "none", home: true)
            let existing = try [workspace("full", permission: "full")]
            let choices = AidenNewChatChoices(listed: [home] + existing, existing: existing)

            XCTAssertEqual(
                choices.permission(for: .justChat, newWorkspacePermission: .ask), AidenWorkspacePermission.none)
            XCTAssertEqual(choices.permission(for: .workspace(id: "full"), newWorkspacePermission: .ask), .full)
            XCTAssertEqual(choices.permission(for: .scratch, newWorkspacePermission: .ask), .ask)
            XCTAssertEqual(choices.permission(for: .newWorkspace, newWorkspacePermission: .full), .full)
            XCTAssertFalse(AidenNewChatChoices.setsPermission(.workspace(id: "full")))
            XCTAssertTrue(AidenNewChatChoices.setsPermission(.scratch))
        }

        func testTheChoicesFollowThePickedMachine() async throws {
            await connectAll()
            responder.reply(
                instanceId: "laptop", path: "/workspaces", status: 200,
                json: Data(
                    """
                    {"workspaces":[\(workspaceJSON("workspace_laptop"))]}
                    """.utf8))
            await coordinator.hosts.connection(for: "laptop")?.connect()
            let flow = flow()

            XCTAssertEqual(flow.newChatChoices().defaultDestination, .justChat)
            XCTAssertEqual(flow.newChatChoices().recents.map(\.id), ["workspace_app", "workspace_notes"])

            flow.picker.pick("laptop")

            XCTAssertEqual(
                flow.newChatChoices().destinations, [.workspace(id: "workspace_laptop"), .newWorkspace, .scratch])
        }

        // MARK: Start chat

        func testJustChatStartsInTheMachinesChatsHome() async throws {
            await connectAll()
            replyToNewChat(on: "studio", workspaceId: "default")
            var created: [String] = []
            let flow = flow { created.append($0.objectId) }

            await flow.start(.justChat)

            XCTAssertEqual(newChatWorkspaces(on: "studio"), ["default"])
            XCTAssertEqual(created, ["chat_new_studio"])
        }

        func testAPickedWorkspaceStartsTheChatThereOnThePickedMachine() async throws {
            await connectAll()
            replyToNewChat(on: "laptop", workspaceId: "workspace_notes")
            var created: [String] = []
            let flow = flow { created.append($0.objectId) }
            flow.picker.pick("laptop")

            await flow.start(.workspace(id: "workspace_notes"))

            XCTAssertEqual(newChatWorkspaces(on: "laptop"), ["workspace_notes"])
            XCTAssertEqual(newChatWorkspaces(on: "studio"), [])
            XCTAssertEqual(created, ["chat_new_laptop"])
        }

        func testAWorkspaceThatLeftSaysSoAndStartsNothing() async throws {
            await connectAll()
            let flow = flow()

            await flow.start(.workspace(id: "workspace_gone"))

            XCTAssertNotNil(coordinator.presentedError)
            XCTAssertEqual(newChatWorkspaces(on: "studio"), [])
            XCTAssertFalse(flow.isCreating)
        }

        func testJustChatOnAMachineWithoutAChatsHomeSaysSoAndStartsNothing() async throws {
            await connectAll()
            responder.reply(
                instanceId: "laptop", path: "/workspaces", status: 200,
                json: Data(
                    """
                    {"workspaces":[\(workspaceJSON("workspace_laptop"))]}
                    """.utf8))
            await coordinator.hosts.connection(for: "laptop")?.connect()
            let flow = flow()
            flow.picker.pick("laptop")

            await flow.start(.justChat)

            XCTAssertNotNil(coordinator.presentedError, "Start chat did nothing and said nothing")
            XCTAssertEqual(newChatWorkspaces(on: "laptop"), [])
            XCTAssertFalse(flow.isCreating)
        }

        func testAScratchWorkspaceTakesThePermissionTheSheetChose() async throws {
            await connectAll()
            responder.reply(
                instanceId: "studio", method: "POST", path: "/workspaces", status: 201,
                json: Data(
                    workspaceJSON("workspace_scratch").utf8
                ))
            responder.reply(
                instanceId: "studio", method: "PATCH", path: "/workspaces/workspace_scratch", status: 200,
                json: Data(
                    workspaceJSON("workspace_scratch", permission: "full").utf8
                ))
            replyToNewChat(on: "studio", workspaceId: "workspace_scratch")
            var created: [String] = []
            let flow = flow { created.append($0.objectId) }

            await flow.start(.scratch, permission: .full)

            let patches = responder.patchBodies(instanceId: "studio", path: "/workspaces/workspace_scratch")
            XCTAssertEqual(patches.count, 1)
            let patch = try XCTUnwrap(
                patches.first.flatMap { try JSONSerialization.jsonObject(with: $0) as? [String: Any] })
            XCTAssertEqual(patch["permission"] as? String, "full")
            XCTAssertEqual(newChatWorkspaces(on: "studio"), ["workspace_scratch"])
            XCTAssertEqual(created, ["chat_new_studio"])
        }

        func testANewWorkspaceAlreadyOnTheChosenPermissionIsNotChangedAgain() async throws {
            await connectAll()
            responder.reply(
                instanceId: "studio", method: "POST", path: "/workspaces", status: 201,
                json: Data(
                    workspaceJSON("workspace_made").utf8
                ))
            replyToNewChat(on: "studio", workspaceId: "workspace_made")
            let flow = flow()

            await flow.start(.newWorkspace, workspaceName: "  Launch plan  ", permission: .ask)

            let made = responder.postBodies(instanceId: "studio", path: "/workspaces").compactMap {
                (try? JSONSerialization.jsonObject(with: $0) as? [String: Any])?["name"] as? String
            }
            XCTAssertEqual(made, ["Launch plan"])
            XCTAssertEqual(requests("PATCH /workspaces/workspace_made", on: "studio"), 0)
            XCTAssertEqual(newChatWorkspaces(on: "studio"), ["workspace_made"])
        }

        func testANewWorkspaceWithoutANameMakesNothing() async throws {
            await connectAll()
            let flow = flow()

            await flow.start(.newWorkspace, workspaceName: "  ")

            XCTAssertEqual(requests("POST /workspaces", on: "studio"), 0)
            XCTAssertEqual(newChatWorkspaces(on: "studio"), [])
        }

        // MARK: The agent chip

        func testTheAgentChipShowsTheSlidersHomeStopWhereTheMachineOffersIt() async throws {
            var studio = AidenDemoHosts.installation(instanceId: "studio", name: "Studio")
            studio.deviceCapabilities.append(.chatAgentSlider)
            studio.serverCapabilities?.append(.chatAgentSlider)
            coordinator = makeCoordinator([studio, AidenDemoHosts.installation(instanceId: "laptop", name: "Laptop")])
            await connectAll()
            responder.reply(instanceId: "studio", path: "/models", status: 200, json: AidenDemoAgentSlider.modelsJSON())
            let flow = flow()

            let studioLabel = await flow.agentStopLabel(on: AidenNewWorkTarget(instanceId: "studio"))
            let laptopLabel = await flow.agentStopLabel(on: AidenNewWorkTarget(instanceId: "laptop"))

            XCTAssertEqual(studioLabel, "Balanced")
            XCTAssertNil(laptopLabel, "The laptop doesn't offer the slider")
            XCTAssertEqual(requests("GET /models", on: "laptop"), 0, "No catalog read for a chip that isn't shown")
        }

        /// The chip names where the new chat really starts: the choice this phone
        /// remembers for the machine wins over the home stop, and a start that is
        /// no stop says Custom.
        func testTheAgentChipFollowsTheRememberedChoiceNotTheHomeStop() async throws {
            var studio = AidenDemoHosts.installation(instanceId: "studio", name: "Studio")
            studio.deviceCapabilities.append(.chatAgentSlider)
            studio.serverCapabilities?.append(.chatAgentSlider)
            coordinator = makeCoordinator([studio])
            await connectAll()
            responder.reply(instanceId: "studio", path: "/models", status: 200, json: AidenDemoAgentSlider.modelsJSON())
            let remembered = AidenModelPreferenceStore(defaults: AidenDemoHosts.isolatedDefaults())
            let flow = flow(modelPreferences: remembered)
            let target = AidenNewWorkTarget(instanceId: "studio")

            remembered.remember(
                AidenChatModelSelection(providerId: "demo", modelId: "demo-large", thinkingLevel: "high"), for: "studio"
            )
            let onDeep = await flow.agentStopLabel(on: target)
            remembered.remember(
                AidenChatModelSelection(providerId: "demo", modelId: "demo-large", thinkingLevel: "low"), for: "studio")
            let offTheSlider = await flow.agentStopLabel(on: target)

            XCTAssertEqual(onDeep, "Deep")
            XCTAssertEqual(offTheSlider, "Custom")
        }
    }
#endif
