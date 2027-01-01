#if DEBUG
import SwiftUI
import XCTest
@testable import AidenOnTheGo

/// The composer every new chat starts from: what goes with a message, and
/// what comes back when its chat can't be made. It runs over the demo
/// machines, so every request is one the contract has.
@MainActor
final class AidenNewChatComposerTests: XCTestCase {
    private var responder = AidenDemoResponder()
    private var preferences: AidenMachinePreferencesStore!
    private var remembered: AidenModelPreferenceStore!
    private var coordinator: AidenRemoteCoordinator!
    private var root: URL!
    private var launches: [AidenLaunchSend] = []

    override func setUp() async throws {
        responder = AidenDemoResponder()
        preferences = AidenMachinePreferencesStore(defaults: AidenDemoHosts.isolatedDefaults())
        remembered = AidenModelPreferenceStore(defaults: AidenDemoHosts.isolatedDefaults())
        root = FileManager.default.temporaryDirectory.appending(path: "new-chat-\(UUID().uuidString)", directoryHint: .isDirectory)
        launches = []
        var studio = AidenDemoHosts.installation(instanceId: "studio", name: "Studio")
        studio.deviceCapabilities += [.chatNewWorktree]
        studio.serverCapabilities? += [.chatNewWorktree]
        coordinator = AidenDemoHosts.coordinator(
            installations: [
                studio,
                AidenDemoHosts.installation(instanceId: "laptop", name: "Laptop"),
            ],
            responder: responder,
            machinePreferences: preferences
        )
        for connection in coordinator.hosts.ordered { await connection.connect() }
    }

    override func tearDown() async throws {
        try? FileManager.default.removeItem(at: root)
    }

    private func makeFlow() -> AidenNewWorkChatFlow {
        AidenNewWorkChatFlow(
            coordinator: coordinator,
            preferences: preferences,
            draftStore: AidenChatDraftStore(root: root),
            modelPreferences: remembered,
            onCreated: { [weak self] _, _, launch in if let launch { self?.launches.append(launch) } }
        )
    }

    /// Home's composer on the studio, as its view sets it up.
    private func home(_ flow: AidenNewWorkChatFlow) async -> AidenNewChatComposerModel {
        let model = AidenNewChatComposerModel(
            store: AidenChatDraftStore(root: root), defaults: AidenDemoHosts.isolatedDefaults(), saveDelay: .zero
        )
        await model.restored()
        model.prepare(using: flow)
        model.pick("studio", on: flow.homePicker)
        return model
    }

    private func replyToNewChat(workspaceId: String = "default") {
        responder.reply(instanceId: "studio", method: "POST", path: "/chats", status: 201, json: Data("""
        {"id":"chat_new","workspaceId":"\(workspaceId)","title":"New chat","messages":[],
        "createdAt":"2026-08-19T19:00:00.000Z","updatedAt":"2026-08-19T19:00:00.000Z","revision":"chat_revision_1"}
        """.utf8))
    }

    private func refuse(_ path: String = "/chats", method: String = "POST") {
        responder.reply(instanceId: "studio", method: method, path: path, status: 400, json: Data("""
        {"error":{"code":"invalid_request","message":"No.","requestId":"r1","retryable":false}}
        """.utf8))
    }

    private func replyToNewWorkspace(permission: String = "ask") {
        responder.reply(
            instanceId: "studio", method: "POST", path: "/workspaces", status: 201,
            json: Data(Self.madeWorkspace(permission: permission).utf8)
        )
    }

    private static func madeWorkspace(permission: String = "ask") -> String {
        """
        {"id":"workspace_made","name":"Trip","permission":"\(permission)","memoryEnabled":true,"hasFolder":false,
        "isManagedWorktree":false,"createdAt":"2026-08-19T19:00:00.000Z","updatedAt":"2026-08-19T19:00:00.000Z",
        "revision":"workspace_revision_1"}
        """
    }

    private func count(_ request: String) -> Int {
        responder.requests(instanceId: "studio").filter { $0 == request }.count
    }

    private func note(_ name: String) -> AidenAttachmentStageItem {
        AidenAttachmentStageItem(kind: .file, displayName: name) { _, _ in
            .text(name: name, mimeType: "text/plain", text: "Words in \(name)")
        }
    }

    private func photo(_ name: String) -> AidenAttachmentStageItem {
        AidenAttachmentStageItem(kind: .image, displayName: name) { _, _ in
            .image(name: name, mimeType: "image/png", data: Data([1, 2, 3]))
        }
    }

    private func waitUntil(_ line: UInt = #line, _ isSo: () -> Bool) async {
        for _ in 0..<400 where !isSo() { try? await Task.sleep(for: .milliseconds(10)) }
        XCTAssertTrue(isSo(), line: line)
    }

    private func add(_ items: [AidenAttachmentStageItem], to model: AidenNewChatComposerModel, line: UInt = #line) async {
        model.files.add(items)
        await waitUntil(line) { !model.files.isReading }
    }

    // MARK: What goes, and what comes back

    func testAMessageCarriesItsFilesAndTheModelPickedForIt() async {
        replyToNewChat()
        let pick = AidenChatModelSelection(providerId: "anthropic", modelId: "claude-sonnet-4-5", thinkingLevel: "high")
        remembered.remember(pick, for: "studio")
        let flow = makeFlow()
        let home = await home(flow)
        home.agent?.look(at: flow.homePicker.target)
        await home.agent?.settled()
        await add([note("a.txt"), photo("b.png")], to: home)
        home.session.text = "Compare these"

        XCTAssertTrue(home.send(using: flow))
        XCTAssertFalse(home.hasContent, "The composer empties at once")
        await waitUntil { home.pendingSends == 0 }

        XCTAssertEqual(launches.map(\.prompt), ["Compare these"])
        XCTAssertEqual(launches.first?.files.map(\.name), ["a.txt", "b.png"])
        XCTAssertEqual(launches.first?.model, pick)
    }

    /// The pill falls back to the computer's default when the picked model is
    /// gone, so the message has to start there too.
    func testTheModelThatGoesIsTheOneOnThePill() async {
        replyToNewChat()
        responder.reply(instanceId: "studio", path: "/models", status: 200, json: Data("""
        {"providers":[
          {"id":"first","label":"First","models":[{"id":"default","label":"Default"}]},
          {"id":"second","label":"Second","models":[{"id":"other","label":"Other"}]}
        ],"defaults":{"providerId":"first","modelId":"default"}}
        """.utf8))
        remembered.remember(AidenChatModelSelection(providerId: "second", modelId: "gone", thinkingLevel: nil), for: "studio")
        let flow = makeFlow()
        let home = await home(flow)
        home.agent?.look(at: flow.homePicker.target)
        await home.agent?.settled()
        XCTAssertEqual(home.agent?.chat?.selectedModel?.label, "Default")
        home.session.text = "Hello"

        XCTAssertTrue(home.send(using: flow))
        await waitUntil { home.pendingSends == 0 }

        XCTAssertEqual(launches.first?.model?.providerId, "first")
        XCTAssertEqual(launches.first?.model?.modelId, "default")
    }

    func testAFileAloneIsAMessageAndAnUnpickedModelStaysTheComputers() async {
        replyToNewChat()
        let flow = makeFlow()
        let home = await home(flow)
        home.agent?.look(at: flow.homePicker.target)
        await home.agent?.settled()
        XCTAssertFalse(home.send(using: flow), "There is nothing to send")
        await add([note("a.txt")], to: home)

        XCTAssertTrue(home.send(using: flow))
        await waitUntil { home.pendingSends == 0 }

        XCTAssertEqual(launches.first?.prompt, "")
        XCTAssertEqual(launches.first?.files.count, 1)
        XCTAssertNil(launches.first?.model, "Nothing was picked, so nothing is pinned")
    }

    func testAFailedStartBringsWordsFilesAndChoiceBackTogether() async {
        refuse()
        let flow = makeFlow()
        let home = await home(flow)
        home.choose(folder: "workspace_notes", on: "studio")
        await add([note("first.txt")], to: home)
        home.session.text = "First"
        home.send(using: flow)
        home.session.text = "second"
        home.files.add([note("second.txt")])
        await waitUntil { home.pendingSends == 0 }

        await waitUntil { !home.files.isReading }
        XCTAssertEqual(home.session.text, "First\n\nsecond")
        XCTAssertEqual(home.files.ready.map(\.name), ["first.txt", "second.txt"])
        XCTAssertEqual(home.sendFolder(on: "studio", using: flow)?.id, "workspace_notes")
        XCTAssertNotNil(home.notice)
        XCTAssertEqual(home.givenBack, 1, "One message came back, so it is felt once")
        XCTAssertEqual(launches, [])
    }

    func testAWorkspaceMadeForAChatThatFailedIsUsedAgainNotMadeTwice() async {
        replyToNewWorkspace()
        responder.reply(instanceId: "studio", path: "/workspaces", status: 200, json: Data("""
        {"workspaces":[\(Self.madeWorkspace())]}
        """.utf8))
        refuse()
        let flow = makeFlow()
        let home = await home(flow)
        home.makeWorkspace(.named("Trip"), permission: .ask)
        home.session.text = "Plan it"
        home.send(using: flow)
        await waitUntil { home.pendingSends == 0 }

        XCTAssertNil(home.newWorkspace)
        XCTAssertEqual(home.folder(on: "studio"), "workspace_made")

        replyToNewChat(workspaceId: "workspace_made")
        home.send(using: flow)
        await waitUntil { home.pendingSends == 0 }

        XCTAssertEqual(count("POST /workspaces"), 1)
        XCTAssertEqual(launches.map(\.prompt), ["Plan it"])
    }

    func testAWorkspaceThatCouldntBeMadeStaysChosen() async {
        refuse("/workspaces")
        let flow = makeFlow()
        let home = await home(flow)
        home.makeWorkspace(.scratch, permission: .full)
        home.session.text = "Try it"
        home.send(using: flow)
        XCTAssertNil(home.newWorkspace, "The next message isn't headed there too")
        await waitUntil { home.pendingSends == 0 }

        XCTAssertEqual(home.newWorkspace, AidenNewWorkspaceChoice(kind: .scratch, permission: .full))
        XCTAssertEqual(home.session.text, "Try it")
        XCTAssertEqual(count("POST /chats"), 0)
    }

    /// The message mustn't run with more access than the person chose for it.
    func testNothingIsSentIntoAWorkspaceWhosePermissionCouldntBeSet() async {
        replyToNewWorkspace(permission: "full")
        refuse("/workspaces/workspace_made", method: "PATCH")
        replyToNewChat(workspaceId: "workspace_made")
        let flow = makeFlow()
        let home = await home(flow)
        home.makeWorkspace(.named("Trip"), permission: .ask)
        home.session.text = "Plan it"
        home.send(using: flow)
        await waitUntil { home.pendingSends == 0 }

        XCTAssertEqual(count("POST /chats"), 0)
        XCTAssertEqual(home.session.text, "Plan it")
        XCTAssertTrue(home.notice?.contains("permission") == true, home.notice ?? "No reason given")
    }

    func testAPhotoWaitsForAModelThatCanSeeIt() async {
        responder.reply(instanceId: "studio", path: "/models", status: 200, json: Data("""
        {"providers":[{"id":"p","label":"P","models":[{"id":"words","label":"Words","supportsImages":false}]}],
        "defaults":{"providerId":"p","modelId":"words"}}
        """.utf8))
        let flow = makeFlow()
        let home = await home(flow)
        home.agent?.look(at: flow.homePicker.target)
        await home.agent?.settled()
        await add([photo("a.png")], to: home)
        home.session.text = "What is this?"

        XCTAssertFalse(home.send(using: flow))
        XCTAssertNotNil(home.files.problem)
        XCTAssertEqual(home.session.text, "What is this?")
        XCTAssertEqual(home.files.ready.count, 1)

        home.files.remove(home.files.ready[0].id)
        XCTAssertNil(home.files.problem, "Taking the photo away answers it")
        XCTAssertTrue(home.send(using: flow))
    }

    // MARK: The New chat sheet

    func testTheSheetStartsOnJustChatOrTheLatestWorkspaceAndKeepsAWaitingMessage() async {
        let flow = makeFlow()
        let sheet = flow.sheetComposer
        await sheet.restored()
        let latest = flow.newChatChoices(on: "studio").recents.first?.id

        sheet.begin(inWorkspace: true, using: flow)
        XCTAssertNotNil(latest)
        XCTAssertEqual(sheet.folder(on: "studio"), latest)
        XCTAssertNotNil(sheet.permission(on: "studio", using: flow))

        sheet.begin(inWorkspace: false, using: flow)
        XCTAssertNil(sheet.folder(on: "studio"), "A plain New chat is a Just chat")

        sheet.makeWorkspace(.scratch, permission: .full)
        XCTAssertEqual(sheet.permission(on: "studio", using: flow), .full)
        sheet.session.text = "Half a thought"
        sheet.begin(inWorkspace: true, using: flow)
        XCTAssertEqual(sheet.newWorkspace?.kind, .scratch, "A message that was waiting keeps its place")
        XCTAssertEqual(sheet.session.text, "Half a thought")
    }

    func testAnEmptyChatIsOfferedOnlyWhileNothingChosenWouldBeLost() async throws {
        let flow = makeFlow()
        let sheet = flow.sheetComposer
        await sheet.restored()
        sheet.begin(inWorkspace: true, using: flow)
        XCTAssertTrue(sheet.canStartEmpty(on: "studio", using: flow))

        let repository = try XCTUnwrap(flow.newChatChoices(on: "studio").allWorkspaces.first {
            flow.homeOffersNewWorktree(in: $0.id, on: "studio")
        })
        sheet.chooseNewWorktree(of: repository.id, on: "studio")
        XCTAssertFalse(sheet.canStartEmpty(on: "studio", using: flow), "Only a first message makes the worktree")
        sheet.choose(folder: repository.id, on: "studio")
        XCTAssertTrue(sheet.canStartEmpty(on: "studio", using: flow))

        sheet.files.add([note("Plan")])
        XCTAssertFalse(sheet.canStartEmpty(on: "studio", using: flow), "The file being read would stay behind")
        await waitUntil { !sheet.files.isReading }
        XCTAssertFalse(sheet.canStartEmpty(on: "studio", using: flow))
    }

    func testAMessageFromTheSheetOpensItsChatOnlyWhileTheSheetIsUp() async {
        replyToNewChat()
        let flow = makeFlow()
        let sheet = flow.sheetComposer
        await sheet.restored()
        var isUp = true
        var opened: [String] = []
        sheet.place = AidenNewChatSendPlace(isOnHome: { isUp }, open: { opened.append($0.objectId) })

        sheet.session.text = "One"
        sheet.send(using: flow)
        await waitUntil { sheet.pendingSends == 0 }
        XCTAssertEqual(opened, ["chat_new"])

        sheet.session.text = "Two"
        sheet.send(using: flow)
        isUp = false
        await waitUntil { sheet.pendingSends == 0 }
        XCTAssertEqual(opened, ["chat_new"])
        XCTAssertEqual(launches.map(\.prompt), ["One", "Two"])
    }

    func testAMessageThatFailsAfterTheSheetClosedSaysSo() async {
        refuse()
        let flow = makeFlow()
        let sheet = flow.sheetComposer
        await sheet.restored()
        sheet.place = .stays
        sheet.session.text = "Hello"
        sheet.send(using: flow)
        await waitUntil { sheet.pendingSends == 0 }

        XCTAssertNotNil(coordinator.presentedError)
        XCTAssertEqual(sheet.session.text, "Hello", "It waits in the sheet")
    }

    // MARK: Files

    func testAFileThatCantBeReadSaysSoAndLeavesTheRest() async {
        struct Unreadable: Error {}
        let files = AidenNewChatFiles()
        files.add([
            note("good.txt"),
            AidenAttachmentStageItem(kind: .file, displayName: "bad.txt") { _, _ in throw Unreadable() },
        ])
        XCTAssertTrue(files.isReading)
        XCTAssertFalse(files.canAdd)
        await waitUntil { !files.isReading }

        XCTAssertEqual(files.ready.map(\.name), ["good.txt"])
        XCTAssertNotNil(files.problem)
    }

    func testAMessageTakesTenFilesAndSaysWhatItLeftOut() async {
        let files = AidenNewChatFiles()
        files.add((1...12).map { note("\($0).txt") })
        await waitUntil { !files.isReading }

        XCTAssertEqual(files.ready.count, 10)
        XCTAssertNotNil(files.problem)
        XCTAssertFalse(files.canAdd)
        XCTAssertEqual(files.take().count, 10)
        XCTAssertTrue(files.canAdd)
        XCTAssertNil(files.problem)
    }

    // MARK: The model

    func testTheModelPillFollowsTheComputerShown() async {
        let flow = makeFlow()
        let agent = flow.newChatAgent()
        agent.look(at: AidenNewWorkTarget(instanceId: "studio"))
        XCTAssertNil(agent.chat, "Nothing is shown before the computer has said")
        await agent.settled()
        XCTAssertEqual(agent.chat?.owner.instanceId, "studio")
        XCTAssertEqual(agent.chat?.selectedModel?.label, "Claude Sonnet 4.5")
        XCTAssertEqual(agent.chat?.selectedThinkingLevel, "medium")

        responder.reply(instanceId: "laptop", path: "/models", status: 200, json: Data(#"{"providers":[],"defaults":{}}"#.utf8))
        agent.look(at: AidenNewWorkTarget(instanceId: "laptop"))
        XCTAssertNil(agent.chat, "The studio's model isn't the laptop's")
        await agent.settled()
        XCTAssertNil(agent.chat, "A computer with no model list has no pill")
    }

    // MARK: The card

    /// The card is never wider than its phone, and opening it adds its row.
    func testTheComposerFitsAtEveryTextSize() async {
        let flow = makeFlow()
        let home = await home(flow)
        for size in [DynamicTypeSize.large, .xxxLarge, .accessibility5] {
            func measure(isOpen: Bool) -> CGSize {
                UIHostingController(rootView: AidenNewChatComposer(
                    flow: flow, model: home, picker: flow.homePicker, staysOpen: isOpen
                )
                .environment(\.dynamicTypeSize, size)
                .environment(\.verticalSizeClass, .regular)).sizeThatFits(in: CGSize(width: 296, height: 3_000))
            }
            let resting = measure(isOpen: false), open = measure(isOpen: true)
            XCTAssertLessThanOrEqual(open.width, 296.5, "\(size)")
            XCTAssertLessThanOrEqual(resting.width, 296.5, "\(size)")
            XCTAssertGreaterThan(open.height, resting.height + 44, "\(size)")
        }
    }
}
#endif
