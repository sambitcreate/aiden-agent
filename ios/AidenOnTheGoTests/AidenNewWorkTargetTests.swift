#if DEBUG
import SwiftUI
import UIKit
import os
import XCTest
@testable import AidenOnTheGo

/// New work goes to the machine a person picks, and the default machine is only
/// where the picker starts. These run the real models over the demo machines, so
/// every request is one the contract has.
@MainActor
final class AidenNewWorkTargetTests: XCTestCase {
    private var responder = AidenDemoResponder()
    private var preferences: AidenMachinePreferencesStore!
    private var coordinator: AidenRemoteCoordinator!
    private var roots: [URL] = []

    override func setUp() async throws {
        responder = AidenDemoResponder()
        preferences = AidenMachinePreferencesStore(defaults: AidenDemoHosts.isolatedDefaults())
        coordinator = makeCoordinator([
            AidenDemoHosts.installation(instanceId: "studio", name: "Studio"),
            AidenDemoHosts.installation(instanceId: "laptop", name: "Laptop"),
            AidenDemoHosts.installation(instanceId: "mini", name: "Mini"),
        ])
    }

    override func tearDown() async throws {
        for root in roots { try? FileManager.default.removeItem(at: root) }
        roots = []
    }

    private func makeCoordinator(_ installations: [AidenInstallation]) -> AidenRemoteCoordinator {
        AidenDemoHosts.coordinator(installations: installations, responder: responder, machinePreferences: preferences)
    }

    private func connection(_ instanceId: String) throws -> AidenHostConnection {
        try XCTUnwrap(coordinator.hosts.connection(for: instanceId))
    }

    private func connectAll() async {
        for connection in coordinator.hosts.ordered { await connection.connect() }
    }

    private func takeOffline(_ instanceId: String) async throws {
        responder.fail(instanceId: instanceId, path: "*", code: .notConnectedToInternet)
        try await connection(instanceId).connect(over: .probe)
        guard case .offline = try connection(instanceId).connectionState else {
            return XCTFail("\(instanceId) should be offline")
        }
    }

    private func picker(_ kind: AidenNewWorkKind = .chat) -> AidenNewWorkPicker {
        AidenNewWorkPicker(coordinator: coordinator, kind: kind, preferences: preferences)
    }

    private func flow(
        readinessWait: Duration = .seconds(30),
        draftStore: AidenChatDraftStore = .shared,
        onCreated: @escaping @MainActor (AidenChat, AidenHostObjectID) -> Void = { _, _ in },
        onLaunch: @escaping @MainActor (AidenHostObjectID, String?) -> Void = { _, _ in },
        onLaunchSend: @escaping @MainActor (AidenLaunchSend?) -> Void = { _ in }
    ) -> AidenNewWorkChatFlow {
        AidenNewWorkChatFlow(
            coordinator: coordinator,
            preferences: preferences,
            readinessWait: readinessWait,
            draftStore: draftStore,
            onCreated: { chat, id, launch in
                onLaunch(id, launch?.prompt)
                onLaunchSend(launch)
                onCreated(chat, id)
            }
        )
    }

    private func homeComposer(store: AidenChatDraftStore, defaults: UserDefaults) -> AidenNewChatComposerModel {
        AidenNewChatComposerModel(store: store, defaults: defaults, saveDelay: .zero)
    }

    private func refuseNewChat(on instanceId: String) {
        responder.reply(instanceId: instanceId, method: "POST", path: "/chats", status: 400, json: Data("""
        {"error":{"code":"invalid_request","message":"No.","requestId":"r1","retryable":false}}
        """.utf8))
    }

    private func temporaryDraftStore() -> AidenChatDraftStore {
        let root = FileManager.default.temporaryDirectory.appending(path: "home-prompt-\(UUID().uuidString)", directoryHint: .isDirectory)
        roots.append(root)
        return AidenChatDraftStore(root: root)
    }

    private func replyToNewChat(on instanceId: String, workspaceId: String = "workspace_app") {
        responder.reply(
            instanceId: instanceId,
            method: "POST",
            path: "/chats",
            status: 201,
            json: Data("""
            {"id":"chat_new_\(instanceId)","workspaceId":"\(workspaceId)","title":"New chat","messages":[],
            "createdAt":"2026-08-19T19:00:00.000Z","updatedAt":"2026-08-19T19:00:00.000Z","revision":"chat_revision_1"}
            """.utf8)
        )
    }

    private func posts(_ path: String, on instanceId: String) -> Int {
        responder.requests(instanceId: instanceId).filter { $0 == "POST \(path)" }.count
    }

    // MARK: The picker

    func testThePickerStartsOnTheDefaultMachine() async throws {
        await connectAll()
        XCTAssertEqual(coordinator.defaultInstanceId, "studio")

        let picker = picker()

        XCTAssertEqual(picker.target, AidenNewWorkTarget(instanceId: "studio"))
        XCTAssertEqual(picker.machines.filter(\.isDefault).map(\.id), ["studio"])
        XCTAssertTrue(picker.showsPicker)
        XCTAssertTrue(picker.canStart)

        coordinator.setDefaultMachine("laptop")
        XCTAssertEqual(self.picker().target, AidenNewWorkTarget(instanceId: "laptop"))
    }

    /// The picker names and draws a machine as the Inbox does, so two machines
    /// with one name read apart here too.
    func testThePickerNamesMachinesAsTheInboxDoes() async throws {
        await connectAll()
        preferences.update("laptop") { $0.nameOverride = "Studio"; $0.kind = .macbook }

        let machines = picker().machines
        let labels = AidenMachineLabel.labels(connections: coordinator.hosts.ordered, preferences: preferences)

        XCTAssertEqual(machines.map(\.name), ["studio", "laptop", "mini"].map { labels[$0]?.name })
        XCTAssertNotEqual(machines[0].name, machines[1].name, "Two machines called Studio read apart")
        XCTAssertEqual(machines[1].kind, .macbook)
    }

    func testThePickerStaysOnAnOfflineDefaultAndSaysItCantBeUsed() async throws {
        await connectAll()
        try await takeOffline("studio")

        let picker = picker()

        XCTAssertEqual(picker.target, AidenNewWorkTarget(instanceId: "studio"), "It never moves to another machine by itself")
        XCTAssertFalse(picker.canStart)
        XCTAssertEqual(picker.refusalMessage, "Studio is offline. Pick another computer, or try again once it’s back.")
        XCTAssertTrue(picker.pick("laptop"))
        XCTAssertTrue(picker.canStart)
        XCTAssertNil(picker.refusalMessage)
    }

    func testOfflineMachinesShowButCannotBePicked() async throws {
        await connectAll()
        try await takeOffline("laptop")

        let picker = picker()

        XCTAssertEqual(picker.machines.map(\.id), ["studio", "laptop", "mini"])
        let laptop = try XCTUnwrap(picker.machines.first { $0.id == "laptop" })
        XCTAssertFalse(laptop.canBePicked)
        XCTAssertEqual(laptop.refusal, .offline)
        XCTAssertFalse(picker.pick("laptop"))
        XCTAssertEqual(picker.target, AidenNewWorkTarget(instanceId: "studio"), "A refused pick leaves the target alone")
    }

    func testAMachineCheckingAgainAfterBeingOfflineStillCannotBePicked() async throws {
        await connectAll()
        try await takeOffline("laptop")
        let release = responder.hold(instanceId: "laptop", path: "/server")
        let probe = Task { try await self.connection("laptop").connect(over: .probe) }
        await assertSettles { (try? self.connection("laptop").connectionState) == .connecting }

        XCTAssertFalse(try XCTUnwrap(picker().machines.first { $0.id == "laptop" }).canBePicked)

        release()
        _ = try await probe.value
    }

    func testAMachineStillConnectingCanBePicked() throws {
        XCTAssertEqual(try connection("laptop").connectionState, .connecting)

        XCTAssertTrue(try XCTUnwrap(picker().machines.first { $0.id == "laptop" }).canBePicked)
    }

    func testNoPickerWithOneMachine() async throws {
        coordinator = makeCoordinator([AidenDemoHosts.installation(instanceId: "solo", name: "Solo")])
        await connectAll()

        let picker = picker()

        XCTAssertFalse(picker.showsPicker)
        XCTAssertEqual(picker.target, AidenNewWorkTarget(instanceId: "solo"))
        XCTAssertTrue(picker.canStart)
    }

    func testNoPickerWhenTheOtherMachinesAreHidden() async throws {
        await connectAll()
        preferences.update("laptop") { $0.isHidden = true }
        preferences.update("mini") { $0.isHidden = true }

        let picker = picker()

        XCTAssertEqual(picker.machines.map(\.id), ["studio"])
        XCTAssertFalse(picker.showsPicker)
        XCTAssertEqual(picker.target, AidenNewWorkTarget(instanceId: "studio"))
    }

    func testHiddenMachinesStayOutOfThePickerEvenAsTheDefault() async throws {
        await connectAll()
        preferences.update("studio") { $0.isHidden = true }

        let picker = picker()

        XCTAssertEqual(picker.machines.map(\.id), ["laptop", "mini"])
        XCTAssertEqual(picker.target, AidenNewWorkTarget(instanceId: "laptop"))
        XCTAssertFalse(picker.pick("studio"))
    }

    func testRevokedAndUnpairedMachinesStayOutOfThePicker() async throws {
        await connectAll()
        try connection("laptop").markRevoked()
        try connection("mini").adopt(connectionState: .needsPairing)

        let picker = picker()

        XCTAssertEqual(picker.machines.map(\.id), ["studio"])
        XCTAssertFalse(picker.pick("laptop"))
        XCTAssertFalse(picker.pick("mini"))
    }

    // MARK: Home's Live call

    /// Two Macs offer Live calls; `liveOn` names the ones that do.
    private func liveVoiceCoordinator(liveOn: Set<String>) async -> AidenRemoteCoordinator {
        let installations = [("studio", "Studio"), ("laptop", "Laptop")].map { id, name in
            var installation = AidenDemoHosts.installation(instanceId: id, name: name)
            if liveOn.contains(id) {
                installation.deviceCapabilities.append(.liveVoice)
                installation.serverCapabilities?.append(.liveVoice)
            }
            return installation
        }
        coordinator = makeCoordinator(installations)
        await connectAll()
        return coordinator
    }

    func testHomesLiveCallGoesToTheComputerPickedOnHome() async throws {
        let coordinator = await liveVoiceCoordinator(liveOn: ["studio", "laptop"])
        let picker = picker()
        XCTAssertEqual(AidenLiveVoiceTarget.picked(by: picker, in: coordinator)?.instanceId, "studio", "The default, while it's picked")

        XCTAssertTrue(picker.pick("laptop"))

        XCTAssertEqual(
            AidenLiveVoiceTarget.picked(by: picker, in: coordinator),
            AidenLiveVoiceTarget(instanceId: "laptop", name: "Laptop"),
            "The call goes where Send would, never to the first Mac that offers Live"
        )
    }

    func testNoLiveCallWhenThePickedComputerCantTakeOne() async throws {
        let coordinator = await liveVoiceCoordinator(liveOn: ["studio"])
        let picker = picker()
        XCTAssertTrue(picker.pick("laptop"))

        XCTAssertNil(AidenLiveVoiceTarget.picked(by: picker, in: coordinator), "Another Mac's Live never stands in for the picked one")

        XCTAssertTrue(picker.pick("studio"))
        try await takeOffline("studio")
        XCTAssertNil(AidenLiveVoiceTarget.picked(by: picker, in: coordinator), "An offline Mac takes no call")
    }

    func testAHiddenComputerTakesNoLiveCallFromHome() async throws {
        let coordinator = await liveVoiceCoordinator(liveOn: ["studio"])
        preferences.update("studio") { $0.isHidden = true }

        let picker = picker()

        XCTAssertEqual(picker.target?.instanceId, "laptop")
        XCTAssertNil(AidenLiveVoiceTarget.picked(by: picker, in: coordinator), "Hiding a Mac keeps Home's Live off it")
    }

    func testReadingAMachineWritesNoAppearance() throws {
        _ = picker().machines

        XCTAssertNil(preferences.saved(for: "laptop"), "A view reads machines, so the read must not assign a finish")
    }

    // MARK: What the picked machine can do

    func testAMachineThatCantWriteChatsCantBePickedForANewChat() async throws {
        var laptop = AidenDemoHosts.installation(instanceId: "laptop", name: "Laptop")
        laptop.deviceCapabilities.removeAll { $0 == .chatWrite }
        coordinator = makeCoordinator([AidenDemoHosts.installation(instanceId: "studio", name: "Studio"), laptop])
        await connectAll()

        let picker = picker(.chat)

        XCTAssertEqual(picker.machines.first { $0.id == "laptop" }?.refusal, .cannotStartChats)
        XCTAssertFalse(picker.pick("laptop"))
        XCTAssertTrue(self.picker(.reading).pick("laptop"), "Reading a machine asks nothing of chat access")
    }

    func testCapabilitiesAreReadOffThePickedMachineNotTheDefault() async throws {
        var studio = AidenDemoHosts.installation(instanceId: "studio", name: "Studio")
        studio.deviceCapabilities.removeAll { $0 == .chatWrite }
        coordinator = makeCoordinator([studio, AidenDemoHosts.installation(instanceId: "laptop", name: "Laptop")])
        await connectAll()

        let picker = picker(.chat)

        XCTAssertFalse(picker.canStart, "The default can't write chats")
        XCTAssertEqual(picker.target, AidenNewWorkTarget(instanceId: "studio"))
        XCTAssertTrue(picker.pick("laptop"))
        XCTAssertTrue(picker.canStart)
    }

    func testAMachineThatCantWriteBotsCantBePickedForANewBot() async throws {
        var laptop = AidenDemoHosts.installation(instanceId: "laptop", name: "Laptop")
        laptop.deviceCapabilities.removeAll { $0 == .botWrite }
        coordinator = makeCoordinator([AidenDemoHosts.installation(instanceId: "studio", name: "Studio"), laptop])
        await connectAll()

        let picker = picker(.bot)

        XCTAssertEqual(picker.machines.first { $0.id == "laptop" }?.refusal, .cannotCreateBots)
        XCTAssertFalse(picker.pick("laptop"))
    }

    // MARK: A new chat

    func testANewChatIsCreatedOnThePickedMachine() async throws {
        await connectAll()
        replyToNewChat(on: "laptop")
        var created: [(AidenChat, AidenHostObjectID)] = []
        let flow = flow { created.append(($0, $1)) }

        XCTAssertTrue(flow.picker.pick("laptop"))
        let workspace = try XCTUnwrap(flow.existingWorkspaces.first)
        await flow.create(in: workspace)

        XCTAssertEqual(posts("/chats", on: "laptop"), 1)
        XCTAssertEqual(posts("/chats", on: "studio"), 0)
        XCTAssertEqual(created.map(\.1), [AidenHostObjectID(
            instanceId: "laptop",
            deviceId: try connection("laptop").installation.deviceId,
            objectId: "chat_new_laptop"
        )])
        XCTAssertEqual(coordinator.defaultInstanceId, "studio", "Picking a machine isn't choosing a new default")
        XCTAssertNil(coordinator.presentedError)
        XCTAssertFalse(flow.isCreating)
    }

    // MARK: Home's voice

    func testHomeDictationTurnsTheWordsIntoTextOnTheChipsComputer() async throws {
        await connectAll()
        responder.reply(instanceId: "laptop", path: "/speech", status: 200, json: Data(
            #"{"engine":{"ready":true,"error":null},"selectedModelId":"parakeet-v3","models":[{"id":"parakeet-v3","name":"Parakeet","description":"Local speech","sizeLabel":"620 MB","languagesLabel":"25 languages","recommended":true,"installed":true}],"input":{"encoding":"pcm_s16le","sampleRate":16000,"channels":1,"maximumSeconds":60,"partialResults":false}}"#.utf8
        ))
        responder.reply(instanceId: "laptop", method: "POST", path: "/speech/transcriptions", status: 200, json: Data(
            #"{"text":"heard on the laptop","modelId":"parakeet-v3"}"#.utf8
        ))
        let voice = HomeMachineDictation()
        let flow = flow(draftStore: temporaryDraftStore())
        let home = AidenNewChatComposerModel(
            store: temporaryDraftStore(), defaults: AidenDemoHosts.isolatedDefaults(), saveDelay: .zero, voice: voice
        )
        await home.restored()
        home.aim(flow.homePicker)
        XCTAssertTrue(flow.homePicker.pick("laptop"))
        home.session.text = "Please "

        await home.session.toggleVoice()

        XCTAssertNil(voice.failure)
        XCTAssertEqual(home.session.text, "Please heard on the laptop", "Home lost the words it heard")
        XCTAssertEqual(posts("/speech/transcriptions", on: "laptop"), 1)
        XCTAssertEqual(posts("/speech/transcriptions", on: "studio"), 0, "The words went to a computer the chip doesn't show")
    }

    func testHomeDictationWithNoComputerToAskSaysWhy() async throws {
        let voice = HomeMachineDictation()
        let home = AidenNewChatComposerModel(
            store: temporaryDraftStore(), defaults: AidenDemoHosts.isolatedDefaults(), saveDelay: .zero, voice: voice
        )
        await home.restored()

        await home.session.toggleVoice()

        let failure = try XCTUnwrap(voice.failure)
        XCTAssertFalse(failure is CancellationError, "A silent cancel drops what was said without a reason")
        XCTAssertFalse(failure.localizedDescription.isEmpty)
    }

    func testHomesTalkButtonSaysWhatATapDoesAndOffersDictation() async throws {
        await connectAll()
        let flow = flow(draftStore: temporaryDraftStore())
        let home = AidenNewChatComposerModel(
            store: temporaryDraftStore(), defaults: AidenDemoHosts.isolatedDefaults(), saveDelay: .zero, voice: HomeMachineDictation()
        )
        await home.restored()
        Self.setAccessibilityAutomation(true)
        defer { Self.setAccessibilityAutomation(false) }
        let window = try showSynchronously(AidenNewChatComposer(flow: flow, model: home, picker: flow.homePicker))
        defer { close(window) }
        _ = runMainLoop(until: { accessibleElements(in: window).contains { $0.accessibilityLabel == "New voice chat" } })

        let elements = accessibleElements(in: window)
        let talk = try XCTUnwrap(elements.first { $0.accessibilityLabel == "New voice chat" }, "Talk isn't named for what a tap does")
        XCTAssertEqual(talk.accessibilityHint, "Starts a chat you talk to. Or hold and speak, then let go.")
        XCTAssertEqual(talk.accessibilityCustomActions?.map(\.name), ["Dictate"], "VoiceOver can't hold, so dictation is an action")
        XCTAssertTrue(elements.contains { $0.accessibilityLabel == "Dictate" }, "No mic beside Talk")
        XCTAssertFalse(elements.contains { $0.accessibilityLabel == "Talk" })
    }

    // MARK: Home's Send

    func testHomesSendStartsAChatOnItsMachineThatSendsTheWords() async throws {
        await connectAll()
        replyToNewChat(on: "laptop", workspaceId: "default")
        let drafts = temporaryDraftStore()
        var launched: [(AidenHostObjectID, String?)] = []
        let flow = flow(draftStore: drafts, onLaunch: { launched.append(($0, $1)) })

        let outcome = await flow.startChat(sending: AidenLaunchSend(prompt: "Summarise yesterday's PRs"), on: AidenNewWorkTarget(instanceId: "laptop"))

        let id = AidenHostObjectID(instanceId: "laptop", deviceId: try connection("laptop").installation.deviceId, objectId: "chat_new_laptop")
        XCTAssertEqual(outcome, .started(id))
        XCTAssertEqual(posts("/chats", on: "laptop"), 1)
        XCTAssertEqual(posts("/chats", on: "studio"), 0)
        XCTAssertEqual(launched.map(\.0), [id])
        XCTAssertEqual(launched.map(\.1), ["Summarise yesterday's PRs"], "The chat is told to send, not just to hold the words")
        // Also its draft, so a launch that ends before sending keeps the words.
        let session = await drafts.beginSession(instanceId: "laptop", chatId: "chat_new_laptop")
        let draft = await drafts.load(session: session)
        XCTAssertEqual(draft, "Summarise yesterday's PRs")
    }

    func testStartDraftChatCreatesNoWorkspaceChatAndPrefillsWithoutAutoSending() async throws {
        await connectAll()
        replyToNewChat(on: "laptop", workspaceId: "default")
        let drafts = temporaryDraftStore()
        var launched: [(AidenHostObjectID, String?)] = []
        let flow = flow(draftStore: drafts, onLaunch: { launched.append(($0, $1)) })

        let outcome = await flow.startDraftChat(
            AidenScheduledTaskSuggestion.defaultAskAidenPrompt,
            on: AidenNewWorkTarget(instanceId: "laptop")
        )

        let id = AidenHostObjectID(
            instanceId: "laptop",
            deviceId: try connection("laptop").installation.deviceId,
            objectId: "chat_new_laptop"
        )
        XCTAssertEqual(outcome, .started(id))
        XCTAssertEqual(posts("/chats", on: "laptop"), 1)
        XCTAssertTrue(launched.isEmpty, "Ask Aiden must prefill the composer without auto-sending")
        XCTAssertNotNil(flow.receipt(for: id), "The receipt is cached for instant open")

        let session = await drafts.beginSession(instanceId: "laptop", chatId: "chat_new_laptop")
        let savedDraft = await drafts.load(session: session)
        XCTAssertEqual(savedDraft, "Let’s start a scheduled task")

        // One-shot composer focus consumes once.
        let screen = AidenChatScreen(isOpen: { true })
        XCTAssertFalse(screen.wantsComposerFocus)
        XCTAssertFalse(screen.takeComposerFocus())
        screen.queueComposerFocus()
        XCTAssertTrue(screen.wantsComposerFocus)
        XCTAssertTrue(screen.takeComposerFocus())
        XCTAssertFalse(screen.wantsComposerFocus)
        XCTAssertFalse(screen.takeComposerFocus())
    }

    func testStartDraftChatRefusesMissingChatWriteInsteadOfNeedsChoice() async throws {
        var laptop = AidenDemoHosts.installation(instanceId: "laptop", name: "Laptop")
        laptop.deviceCapabilities.removeAll { $0 == .chatWrite }
        coordinator = makeCoordinator([AidenDemoHosts.installation(instanceId: "studio", name: "Studio"), laptop])
        await connectAll()
        let flow = flow(draftStore: temporaryDraftStore())

        let outcome = await flow.startDraftChat(
            AidenScheduledTaskSuggestion.defaultAskAidenPrompt,
            on: AidenNewWorkTarget(instanceId: "laptop")
        )

        XCTAssertEqual(outcome, .failed("Laptop can’t start chats from this phone. Pick another computer."))
        XCTAssertEqual(posts("/chats", on: "laptop"), 0)
    }

    func testStartDraftChatDoesNotReturnStartedWhenDraftPersistenceFailsOrTaskIsCancelled() async throws {
        await connectAll()
        replyToNewChat(on: "laptop", workspaceId: "default")

        // 1. Persisting the prefill fails (regular file at draft store root blocks directory creation).
        let blockingFile = FileManager.default.temporaryDirectory
            .appending(path: "draft-root-file-\(UUID().uuidString)")
        try Data("block".utf8).write(to: blockingFile)
        roots.append(blockingFile)
        let failingFlow = flow(draftStore: AidenChatDraftStore(root: blockingFile))

        let failedOutcome = await failingFlow.startDraftChat(
            AidenScheduledTaskSuggestion.defaultAskAidenPrompt,
            on: AidenNewWorkTarget(instanceId: "laptop")
        )
        let id = AidenHostObjectID(
            instanceId: "laptop",
            deviceId: try connection("laptop").installation.deviceId,
            objectId: "chat_new_laptop"
        )
        XCTAssertEqual(failedOutcome, .failed("Couldn’t prepare the starter prompt for that chat."))
        XCTAssertNil(failingFlow.receipt(for: id), "Failed draft persistence must not publish a receipt for handoff")

        // 2. Cancelling the initiating task while chat creation is in flight returns .failed(nil).
        let release = responder.hold(instanceId: "laptop", path: "/chats")
        let cancellableFlow = flow(draftStore: temporaryDraftStore())
        let task = Task {
            await cancellableFlow.startDraftChat(
                AidenScheduledTaskSuggestion.defaultAskAidenPrompt,
                on: AidenNewWorkTarget(instanceId: "laptop")
            )
        }
        await assertSettles { self.posts("/chats", on: "laptop") == 2 }
        task.cancel()
        release()
        let cancelledOutcome = await task.value
        XCTAssertEqual(cancelledOutcome, .failed(nil))
        XCTAssertNil(cancellableFlow.receipt(for: id), "Cancelled handoff must not publish a receipt")
    }

    func testHomeWorktreeOptionsIncludesManuallyRegisteredNonManagedWorktrees() throws {
        let primaryWorkspace = try AidenRemoteJSONDecoder.decode(
            AidenWorkspace.self,
            from: Data("""
            {"id":"ws_main","name":"aiden-agent","permission":"ask","memoryEnabled":true,"hasFolder":true,
            "isManagedWorktree":false,"branchName":"main","createdAt":"2026-08-19T19:00:00.000Z",
            "updatedAt":"2026-08-19T19:00:00.000Z","revision":"rev_1"}
            """.utf8)
        )
        let manualWorktreeWorkspace = try AidenRemoteJSONDecoder.decode(
            AidenWorkspace.self,
            from: Data("""
            {"id":"ws_manual_wt","name":"aiden-agent-manual","permission":"ask","memoryEnabled":true,"hasFolder":true,
            "isManagedWorktree":false,"branchName":"feat/manual","createdAt":"2026-08-19T19:00:00.000Z",
            "updatedAt":"2026-08-19T19:00:00.000Z","revision":"rev_2"}
            """.utf8)
        )
        let managedWorktreeWorkspace = try AidenRemoteJSONDecoder.decode(
            AidenWorkspace.self,
            from: Data("""
            {"id":"ws_managed_wt","name":"aiden-agent-managed","permission":"ask","memoryEnabled":true,"hasFolder":true,
            "isManagedWorktree":true,"branchName":"aiden/managed","createdAt":"2026-08-19T19:00:00.000Z",
            "updatedAt":"2026-08-19T19:00:00.000Z","revision":"rev_3"}
            """.utf8)
        )
        let remoteWorktrees = [
            AidenGitWorktree(id: "ws_main", name: "aiden-agent", branch: "main", managed: false),
            AidenGitWorktree(id: "ws_manual_wt", name: "aiden-agent-manual", branch: "feat/manual", managed: false),
            AidenGitWorktree(id: "ws_managed_wt", name: "aiden-agent-managed", branch: "aiden/managed", managed: true),
        ]

        let resolved = try XCTUnwrap(
            AidenHomeWorktreeOptions.resolve(
                selected: primaryWorkspace,
                folders: [primaryWorkspace, manualWorktreeWorkspace, managedWorktreeWorkspace],
                remoteWorktrees: remoteWorktrees,
                offersNewWorktree: { _ in true },
                startsInNewWorktree: false
            )
        )

        XCTAssertEqual(resolved.primary?.id, "ws_main")
        XCTAssertEqual(
            resolved.existingWorktrees.map(\.id),
            ["ws_manual_wt", "ws_managed_wt"],
            "Both manually registered (managed == false) and Aiden-managed worktrees must remain selectable"
        )
    }

    func testTwoHomeSendsEachReachTheirOwnChatAndNeverHoldTheNewChatButton() async throws {
        await connectAll()
        replyToNewChat(on: "laptop", workspaceId: "default")
        replyToNewChat(on: "mini", workspaceId: "default")
        let release = responder.hold(instanceId: "laptop", path: "/chats")
        var launched: [String: String?] = [:]
        let flow = flow(draftStore: temporaryDraftStore(), onLaunch: { launched[$0.instanceId] = $1 })

        let first = Task { await flow.startChat(sending: AidenLaunchSend(prompt: "First"), on: AidenNewWorkTarget(instanceId: "laptop")) }
        await assertSettles { self.responder.requests(instanceId: "laptop").contains("POST /chats") }
        XCTAssertFalse(flow.isCreating, "Home's Send leaves the New chat button free")
        XCTAssertEqual(flow.status, "", "Home's Send says nothing in New chat's status line")
        let second = await flow.startChat(sending: AidenLaunchSend(prompt: "Second"), on: AidenNewWorkTarget(instanceId: "mini"))
        release()
        let firstOutcome = await first.value

        guard case .started = firstOutcome, case .started = second else {
            return XCTFail("Both sends should start chats: \(firstOutcome), \(second)")
        }
        XCTAssertEqual(launched["laptop"], "First")
        XCTAssertEqual(launched["mini"], "Second")
    }

    func testHomesSendToAMachineWithoutAChatsHomeAsksWhereItRuns() async throws {
        await connectAll()
        responder.reply(instanceId: "laptop", path: "/workspaces", status: 200, json: Data("""
        {"workspaces":[{"id":"workspace_laptop","name":"Laptop work","permission":"ask","memoryEnabled":true,
        "hasFolder":true,"isManagedWorktree":false,"createdAt":"2026-08-19T19:00:00.000Z",
        "updatedAt":"2026-08-19T19:00:00.000Z","revision":"workspace_revision_1"}]}
        """.utf8))
        await coordinator.hosts.connection(for: "laptop")?.connect()
        var launched = 0
        let flow = flow(draftStore: temporaryDraftStore(), onLaunch: { _, _ in launched += 1 })

        let outcome = await flow.startChat(sending: AidenLaunchSend(prompt: "Hello"), on: AidenNewWorkTarget(instanceId: "laptop"))

        XCTAssertEqual(outcome, .needsChoice)
        XCTAssertEqual(posts("/chats", on: "laptop"), 0)
        XCTAssertEqual(launched, 0)
    }

    func testHomesSendTakesTheWordsAndKeepsWhatIsTypedWhileTheChatStarts() async throws {
        await connectAll()
        replyToNewChat(on: "laptop", workspaceId: "default")
        let release = responder.hold(instanceId: "laptop", path: "/chats")
        let defaults = AidenDemoHosts.isolatedDefaults()
        let flow = flow(draftStore: temporaryDraftStore())
        let home = homeComposer(store: temporaryDraftStore(), defaults: defaults)
        await home.restored()
        var opened: [String] = []
        home.place = AidenNewChatSendPlace(isOnHome: { true }, open: { opened.append($0.instanceId) })
        XCTAssertTrue(flow.homePicker.pick("laptop"))

        home.session.text = "Summarise yesterday's PRs"
        home.send(using: flow)
        XCTAssertEqual(home.session.text, "", "Send empties the field at once")
        XCTAssertEqual(home.status, "Starting a chat on Laptop…")
        home.session.text = "And then the calendar"
        release()
        await assertSettles { home.pendingSends == 0 }

        XCTAssertEqual(home.session.text, "And then the calendar")
        XCTAssertNil(home.status)
        XCTAssertNil(home.notice)
        XCTAssertEqual(opened, ["laptop"], "Still on Home, so the chat opens")
        XCTAssertEqual(home.lastMachine, "laptop")
    }

    func testAHomeSendThatMakesNoChatGivesTheWordsBackAheadOfNewOnes() async throws {
        await connectAll()
        refuseNewChat(on: "laptop")
        let release = responder.hold(instanceId: "laptop", path: "/chats")
        var launched = 0
        let flow = flow(draftStore: temporaryDraftStore(), onLaunch: { _, _ in launched += 1 })
        let home = homeComposer(store: temporaryDraftStore(), defaults: AidenDemoHosts.isolatedDefaults())
        await home.restored()
        XCTAssertTrue(flow.homePicker.pick("laptop"))

        home.session.text = "First thought"
        home.send(using: flow)
        home.session.text = "second"
        release()
        await assertSettles { home.pendingSends == 0 }

        XCTAssertEqual(home.session.text, "First thought\n\nsecond")
        XCTAssertEqual(launched, 0)
        XCTAssertNil(home.lastMachine, "A send that made nothing isn't the last machine used")
    }

    func testWordsGivenBackKeepTheirReasonThroughTheFieldsChangeCallback() async throws {
        await connectAll()
        refuseNewChat(on: "laptop")
        try await assertGivenBackWordsKeepTheirReason(on: "laptop")
    }

    func testWordsGivenBackForAWorkspaceChoiceKeepTheirReason() async throws {
        await connectAll()
        responder.reply(instanceId: "mini", path: "/workspaces", status: 200, json: Data("""
        {"workspaces":[{"id":"workspace_mini","name":"Mini work","permission":"ask","memoryEnabled":true,
        "hasFolder":true,"isManagedWorktree":false,"createdAt":"2026-08-19T19:00:00.000Z",
        "updatedAt":"2026-08-19T19:00:00.000Z","revision":"workspace_revision_1"}]}
        """.utf8))
        await coordinator.hosts.connection(for: "mini")?.connect()
        try await assertGivenBackWordsKeepTheirReason(on: "mini")
    }

    /// The view calls `textChanged()` for every change to the field, the
    /// model's own included: words coming back must not read as typing.
    private func assertGivenBackWordsKeepTheirReason(on instanceId: String, line: UInt = #line) async throws {
        let flow = flow(draftStore: temporaryDraftStore())
        let home = homeComposer(store: temporaryDraftStore(), defaults: AidenDemoHosts.isolatedDefaults())
        await home.restored()
        XCTAssertTrue(flow.homePicker.pick(instanceId), line: line)

        home.session.text = "First thought"
        home.textChanged()
        home.send(using: flow)
        home.textChanged()
        await assertSettles({ home.pendingSends == 0 }, line: line)
        home.textChanged()

        XCTAssertEqual(home.session.text, "First thought", line: line)
        XCTAssertNotNil(home.notice, "The reason stays until the person types", line: line)
        home.session.text = "First thought, again"
        home.textChanged()
        XCTAssertNil(home.notice, line: line)
    }

    func testOnlyTheNewestHomeSendOpensItsChatAndOnlyWhileHomeShows() async throws {
        await connectAll()
        replyToNewChat(on: "laptop", workspaceId: "default")
        replyToNewChat(on: "mini", workspaceId: "default")
        let release = responder.hold(instanceId: "laptop", path: "/chats")
        let flow = flow(draftStore: temporaryDraftStore())
        let home = homeComposer(store: temporaryDraftStore(), defaults: AidenDemoHosts.isolatedDefaults())
        await home.restored()
        var opened: [String] = []
        home.place = AidenNewChatSendPlace(isOnHome: { true }, open: { opened.append($0.instanceId) })

        XCTAssertTrue(flow.homePicker.pick("laptop"))
        home.session.text = "First"
        home.send(using: flow)
        await assertSettles { self.responder.requests(instanceId: "laptop").contains("POST /chats") }
        XCTAssertTrue(flow.homePicker.pick("mini"))
        home.session.text = "Second"
        home.send(using: flow)
        await assertSettles { home.pendingSends == 1 }
        XCTAssertEqual(opened, ["mini"])

        release()
        await assertSettles { home.pendingSends == 0 }
        XCTAssertEqual(opened, ["mini"], "An older send never takes the person away from a newer one")
        XCTAssertEqual(home.notice, "Chat started. Tap to open it.")

        home.openReadyChat()
        XCTAssertEqual(opened, ["mini", "laptop"])
        XCTAssertNil(home.notice)
    }

    func testAHomeSendThatLandsAfterThePersonLeftHomeOffersItsChatInstead() async throws {
        await connectAll()
        replyToNewChat(on: "laptop", workspaceId: "default")
        let release = responder.hold(instanceId: "laptop", path: "/chats")
        let flow = flow(draftStore: temporaryDraftStore())
        let home = homeComposer(store: temporaryDraftStore(), defaults: AidenDemoHosts.isolatedDefaults())
        await home.restored()
        var onHome = true
        var opened: [String] = []
        home.place = AidenNewChatSendPlace(isOnHome: { onHome }, open: { opened.append($0.instanceId) })
        XCTAssertTrue(flow.homePicker.pick("laptop"))

        home.session.text = "Summarise"
        home.send(using: flow)
        await assertSettles { self.responder.requests(instanceId: "laptop").contains("POST /chats") }
        onHome = false
        release()
        await assertSettles { home.pendingSends == 0 }

        XCTAssertEqual(opened, [])
        XCTAssertEqual(home.notice, "Chat started. Tap to open it.")
        home.openReadyChat()
        XCTAssertEqual(opened, ["laptop"])
    }

    func testAMachinePickedByHandStaysPickedAndSendGoesThere() async throws {
        await connectAll()
        replyToNewChat(on: "laptop", workspaceId: "default")
        replyToNewChat(on: "mini", workspaceId: "default")
        let defaults = AidenDemoHosts.isolatedDefaults()
        defaults.set("mini", forKey: AidenNewChatComposerModel.lastMachineKey)
        let flow = flow(draftStore: temporaryDraftStore())
        let home = homeComposer(store: temporaryDraftStore(), defaults: defaults)
        await home.restored()

        home.aim(flow.homePicker)
        XCTAssertEqual(flow.homePicker.target?.instanceId, "mini")
        pickByHand("laptop", on: home, flow)
        // Home aims again whenever it reappears.
        home.aim(flow.homePicker)
        XCTAssertEqual(flow.homePicker.target?.instanceId, "laptop")

        home.session.text = "Hello"
        home.send(using: flow)
        await assertSettles { home.pendingSends == 0 }

        XCTAssertEqual(posts("/chats", on: "laptop"), 1)
        XCTAssertEqual(posts("/chats", on: "mini"), 0)
    }

    /// The person picks a computer on Home, as its menu does.
    private func pickByHand(_ instanceId: String, on home: AidenNewChatComposerModel, _ flow: AidenNewWorkChatFlow) {
        home.pick(instanceId, on: flow.homePicker)
    }

    func testAComputerPickedAfterASendElsewhereIsWhereTheNextSendGoes() async throws {
        await connectAll()
        for machine in ["studio", "mini"] { replyToNewChat(on: machine, workspaceId: "default") }
        let flow = flow(draftStore: temporaryDraftStore())
        let home = homeComposer(store: temporaryDraftStore(), defaults: AidenDemoHosts.isolatedDefaults())
        await home.restored()
        home.aim(flow.homePicker)
        XCTAssertEqual(flow.homePicker.target?.instanceId, "studio", "Home starts on the default")

        pickByHand("mini", on: home, flow)
        home.session.text = "For Mini"
        home.send(using: flow)
        await assertSettles { home.pendingSends == 0 }
        XCTAssertEqual(home.lastMachine, "mini")

        pickByHand("studio", on: home, flow)
        // Coming back to Home, or a computer joining the list, aims it again.
        home.aim(flow.homePicker)
        XCTAssertEqual(flow.homePicker.target?.instanceId, "studio", "The pill keeps the computer the person picked")

        home.session.text = "For Studio"
        home.send(using: flow)
        await assertSettles { home.pendingSends == 0 }
        XCTAssertEqual(posts("/chats", on: "studio"), 1)
        XCTAssertEqual(posts("/chats", on: "mini"), 1)
    }

    func testAComputerPickedByHandThatDropsGivesWayWhenHomeComesBack() async throws {
        await connectAll()
        let flow = flow(draftStore: temporaryDraftStore())
        let home = homeComposer(store: temporaryDraftStore(), defaults: AidenDemoHosts.isolatedDefaults())
        await home.restored()
        home.aim(flow.homePicker)
        pickByHand("laptop", on: home, flow)

        try await takeOffline("laptop")
        XCTAssertEqual(flow.homePicker.target?.instanceId, "laptop", "It says it's offline under the person, and stays")
        XCTAssertNotNil(flow.homePicker.refusalMessage)

        home.aim(flow.homePicker)
        XCTAssertEqual(flow.homePicker.target?.instanceId, "studio")
        XCTAssertNil(flow.homePicker.refusalMessage)
    }

    func testTheStatusNamesTheComputerStillStartingAChat() async throws {
        await connectAll()
        for machine in ["laptop", "mini"] { replyToNewChat(on: machine, workspaceId: "default") }
        let releaseLaptop = responder.hold(instanceId: "laptop", path: "/chats")
        let releaseMini = responder.hold(instanceId: "mini", path: "/chats")
        let flow = flow(draftStore: temporaryDraftStore())
        let home = homeComposer(store: temporaryDraftStore(), defaults: AidenDemoHosts.isolatedDefaults())
        await home.restored()

        pickByHand("laptop", on: home, flow)
        home.session.text = "First"
        home.send(using: flow)
        pickByHand("mini", on: home, flow)
        home.session.text = "Second"
        home.send(using: flow)
        XCTAssertEqual(home.status, "Starting a chat on Mini…")

        releaseMini()
        await assertSettles { home.pendingSends == 1 }
        XCTAssertEqual(home.status, "Starting a chat on Laptop…", "Mini's chat has started; Laptop's hasn't")
        releaseLaptop()
        await assertSettles { home.pendingSends == 0 }
        XCTAssertNil(home.status)
    }

    func testAChatStartedElsewhereDoesntHideWhyWordsCameBack() async throws {
        await connectAll()
        refuseNewChat(on: "laptop")
        replyToNewChat(on: "mini", workspaceId: "default")
        let release = responder.hold(instanceId: "mini", path: "/chats")
        let flow = flow(draftStore: temporaryDraftStore())
        let home = homeComposer(store: temporaryDraftStore(), defaults: AidenDemoHosts.isolatedDefaults())
        await home.restored()

        pickByHand("mini", on: home, flow)
        home.session.text = "For Mini"
        home.send(using: flow)
        pickByHand("laptop", on: home, flow)
        home.session.text = "For Laptop"
        home.send(using: flow)
        await assertSettles { home.pendingSends == 1 }
        let reason = try XCTUnwrap(home.notice)
        XCTAssertEqual(home.session.text, "For Laptop")

        release()
        await assertSettles { home.pendingSends == 0 }
        XCTAssertEqual(home.notice, reason, "The words are still in the field, so the reason stays beside them")
        XCTAssertNil(home.readyChat)
    }

    func testWithNoComputerSendKeepsTheWordsAndSaysWhatToDo() async throws {
        coordinator = makeCoordinator([])
        let flow = flow(draftStore: temporaryDraftStore())
        let home = homeComposer(store: temporaryDraftStore(), defaults: AidenDemoHosts.isolatedDefaults())
        await home.restored()

        home.session.text = "Hello"
        home.send(using: flow)

        XCTAssertEqual(home.session.text, "Hello")
        XCTAssertEqual(home.notice, "Pair a computer to start a chat.")
        XCTAssertEqual(home.pendingSends, 0)
    }

    func testWordsTypedBeforeTheSavedDraftIsReadBackAreKept() async throws {
        let store = temporaryDraftStore()
        let earlier = homeComposer(store: store, defaults: AidenDemoHosts.isolatedDefaults())
        await earlier.restored()
        earlier.session.text = "Saved last time"
        earlier.textChanged()
        await earlier.saved()

        let home = homeComposer(store: store, defaults: AidenDemoHosts.isolatedDefaults())
        home.session.text = "Typed at once"
        home.textChanged()
        await home.restored()
        XCTAssertEqual(home.session.text, "Typed at once")
        await home.saved()

        let next = homeComposer(store: store, defaults: AidenDemoHosts.isolatedDefaults())
        await next.restored()
        XCTAssertEqual(next.session.text, "Typed at once", "What the field holds is what's saved")
    }

    /// The workspace each `POST /chats` on the machine asked for, oldest first.
    private func newChatWorkspaces(on instanceId: String) -> [String?] {
        responder.postBodies(instanceId: instanceId, path: "/chats").map { body in
            (try? JSONSerialization.jsonObject(with: body) as? [String: Any])?["workspaceId"] as? String
        }
    }

    /// A Home composer aimed at Laptop, with its own saved choices.
    private func homeOnLaptop(_ flow: AidenNewWorkChatFlow, defaults: UserDefaults = AidenDemoHosts.isolatedDefaults()) async -> AidenNewChatComposerModel {
        defaults.set("laptop", forKey: AidenNewChatComposerModel.lastMachineKey)
        let home = homeComposer(store: temporaryDraftStore(), defaults: defaults)
        await home.restored()
        home.aim(flow.homePicker)
        return home
    }

    private func offerNewWorktrees() {
        var laptop = AidenDemoHosts.installation(instanceId: "laptop", name: "Laptop")
        laptop.deviceCapabilities += [.chatNewWorktree]
        laptop.serverCapabilities? += [.chatNewWorktree]
        coordinator = makeCoordinator([AidenDemoHosts.installation(instanceId: "studio", name: "Studio"), laptop])
    }

    func testHomeOffersTheMachinesFoldersButNotTheHiddenJustChatOne() async throws {
        await connectAll()
        let flow = flow(draftStore: temporaryDraftStore())

        XCTAssertEqual(flow.homeFolders(on: "laptop").map(\.name), ["Aiden Agent", "Notes"])
        XCTAssertEqual(flow.homeFolders(on: "nowhere").map(\.id), [])
    }

    func testHomesSendGoesIntoTheFolderChosenForItsMachine() async throws {
        await connectAll()
        replyToNewChat(on: "laptop", workspaceId: "workspace_notes")
        let flow = flow(draftStore: temporaryDraftStore())
        let home = await homeOnLaptop(flow)

        home.choose(folder: "workspace_notes", on: "laptop")
        home.session.text = "Tidy the notes"
        home.send(using: flow)
        await assertSettles { home.pendingSends == 0 }

        XCTAssertEqual(newChatWorkspaces(on: "laptop"), ["workspace_notes"])
    }

    func testAFolderTheMachineNoLongerListsSendsAsJustChat() async throws {
        await connectAll()
        replyToNewChat(on: "laptop", workspaceId: "default")
        let flow = flow(draftStore: temporaryDraftStore())
        let home = await homeOnLaptop(flow)

        home.choose(folder: "workspace_gone", on: "laptop")
        XCTAssertNil(home.sendFolder(on: "laptop", using: flow), "The chip reads Just chat")
        home.session.text = "Hello"
        home.send(using: flow)
        await assertSettles { home.pendingSends == 0 }

        XCTAssertEqual(newChatWorkspaces(on: "laptop"), ["default"])
    }

    func testHomeRemembersTheFolderForEachMachineSeparately() async throws {
        await connectAll()
        let defaults = AidenDemoHosts.isolatedDefaults()
        let flow = flow(draftStore: temporaryDraftStore())
        let first = await homeOnLaptop(flow, defaults: defaults)
        first.choose(folder: "workspace_app", on: "laptop")

        let next = homeComposer(store: temporaryDraftStore(), defaults: defaults)

        XCTAssertEqual(next.folder(on: "laptop"), "workspace_app")
        XCTAssertNil(next.folder(on: "mini"), "Another machine still starts a Just chat")
    }

    func testANewWorktreeGoesWithTheSendOnlyWhereTheMachineOffersOne() async throws {
        offerNewWorktrees()
        await connectAll()
        replyToNewChat(on: "laptop", workspaceId: "workspace_app")
        var launches: [AidenLaunchSend] = []
        let flow = flow(draftStore: temporaryDraftStore(), onLaunchSend: { if let launch = $0 { launches.append(launch) } })
        let home = await homeOnLaptop(flow)

        XCTAssertFalse(flow.homeOffersNewWorktree(in: nil, on: "laptop"), "Just chat has no folder to branch")
        home.choose(folder: "workspace_app", on: "laptop")
        XCTAssertTrue(flow.homeOffersNewWorktree(in: "workspace_app", on: "laptop"))
        home.chooseNewWorktree(of: home.folder(on: flow.homePicker.target?.instanceId), on: flow.homePicker.target?.instanceId ?? "")
        home.session.text = "Try the new parser"
        home.send(using: flow)
        XCTAssertFalse(home.startsInNewWorktree, "Each worktree is its own: the next Send starts without one")
        await assertSettles { home.pendingSends == 0 }

        XCTAssertEqual(launches, [AidenLaunchSend(prompt: "Try the new parser", inNewWorktree: true)])
    }

    func testAMachineThatDoesntOfferWorktreesSendsWithoutOne() async throws {
        await connectAll()
        replyToNewChat(on: "laptop", workspaceId: "workspace_app")
        var launches: [AidenLaunchSend] = []
        let flow = flow(draftStore: temporaryDraftStore(), onLaunchSend: { if let launch = $0 { launches.append(launch) } })
        let home = await homeOnLaptop(flow)
        home.choose(folder: "workspace_app", on: "laptop")

        XCTAssertFalse(flow.homeOffersNewWorktree(in: "workspace_app", on: "laptop"))
        home.chooseNewWorktree(of: home.folder(on: flow.homePicker.target?.instanceId), on: flow.homePicker.target?.instanceId ?? "")
        home.session.text = "Hello"
        home.send(using: flow)
        await assertSettles { home.pendingSends == 0 }

        XCTAssertEqual(launches, [AidenLaunchSend(prompt: "Hello", inNewWorktree: false)])
    }

    func testChoosingAnotherFolderTurnsTheNewWorktreeOff() async throws {
        await connectAll()
        let flow = flow(draftStore: temporaryDraftStore())
        let home = await homeOnLaptop(flow)
        home.choose(folder: "workspace_app", on: "laptop")
        home.chooseNewWorktree(of: home.folder(on: flow.homePicker.target?.instanceId), on: flow.homePicker.target?.instanceId ?? "")

        home.choose(folder: "workspace_notes", on: "laptop")

        XCTAssertFalse(home.startsInNewWorktree)
    }

    func testAHomeSendStillOnItsWayIsBackInTheFieldAfterARelaunch() async throws {
        await connectAll()
        replyToNewChat(on: "laptop", workspaceId: "default")
        let release = responder.hold(instanceId: "laptop", path: "/chats")
        let store = temporaryDraftStore()
        let defaults = AidenDemoHosts.isolatedDefaults()
        let flow = flow(draftStore: temporaryDraftStore())
        let home = homeComposer(store: store, defaults: defaults)
        await home.restored()
        XCTAssertTrue(flow.homePicker.pick("laptop"))

        home.session.text = "Summarise yesterday"
        home.send(using: flow)
        home.textChanged()
        home.session.text = "and the calendar"
        home.textChanged()
        await home.saved()

        // The app ends here; the next launch reads the same store.
        let relaunched = homeComposer(store: store, defaults: defaults)
        await relaunched.restored()
        XCTAssertEqual(relaunched.session.text, "Summarise yesterday\n\nand the calendar")
        release()
    }

    func testOnceItsChatExistsAHomeSendLeavesTheSavedDraft() async throws {
        await connectAll()
        replyToNewChat(on: "laptop", workspaceId: "default")
        let release = responder.hold(instanceId: "laptop", path: "/chats")
        let store = temporaryDraftStore()
        let defaults = AidenDemoHosts.isolatedDefaults()
        let flow = flow(draftStore: temporaryDraftStore())
        let home = homeComposer(store: store, defaults: defaults)
        await home.restored()
        XCTAssertTrue(flow.homePicker.pick("laptop"))

        home.session.text = "Summarise yesterday"
        home.send(using: flow)
        home.textChanged()
        home.session.text = "and the calendar"
        home.textChanged()
        release()
        await assertSettles { home.pendingSends == 0 }
        await home.saved()

        let next = homeComposer(store: store, defaults: defaults)
        await next.restored()
        XCTAssertEqual(next.session.text, "and the calendar", "The words went to the chat, not back to Home")
    }

    func testHomeStartsOnTheLastMachineItUsed() async throws {
        await connectAll()
        let defaults = AidenDemoHosts.isolatedDefaults()
        defaults.set("mini", forKey: AidenNewChatComposerModel.lastMachineKey)
        let flow = flow()
        let home = homeComposer(store: temporaryDraftStore(), defaults: defaults)

        home.aim(flow.homePicker)

        XCTAssertEqual(flow.homePicker.target?.instanceId, "mini")
        XCTAssertEqual(flow.picker.target?.instanceId, "studio", "Home's chip never moves the New chat button's")
    }

    func testHomesDraftComesBackInTheNextComposer() async throws {
        let store = temporaryDraftStore()
        let defaults = AidenDemoHosts.isolatedDefaults()
        let first = homeComposer(store: store, defaults: defaults)
        await first.restored()
        first.session.text = "Half a thought"
        first.textChanged()
        await first.saved()

        // A fold rebuilds the layout and a relaunch rebuilds everything; both
        // read the same saved draft.
        let next = homeComposer(store: store, defaults: defaults)
        await next.restored()

        XCTAssertEqual(next.session.text, "Half a thought")
    }

    func testPickingAMachineMidwayDoesNotReaimAChatBeingCreated() async throws {
        await connectAll()
        replyToNewChat(on: "laptop")
        let release = responder.hold(instanceId: "laptop", path: "/chats")
        var created: [AidenHostObjectID] = []
        let flow = flow { created.append($1) }
        flow.picker.pick("laptop")
        let workspace = try XCTUnwrap(flow.existingWorkspaces.first)

        let work = Task { await flow.create(in: workspace) }
        await assertSettles { self.responder.requests(instanceId: "laptop").contains("POST /chats") }
        flow.picker.pick("mini")
        release()
        await work.value

        XCTAssertEqual(created.map(\.instanceId), ["laptop"])
        XCTAssertEqual(posts("/chats", on: "mini"), 0)
    }

    func testChoicesComeFromThePickedMachine() async throws {
        await connectAll()
        responder.reply(instanceId: "laptop", path: "/workspaces", status: 200, json: Data("""
        {"workspaces":[{"id":"workspace_laptop","name":"Laptop work","permission":"ask","memoryEnabled":true,
        "hasFolder":true,"isManagedWorktree":false,"createdAt":"2026-08-19T19:00:00.000Z",
        "updatedAt":"2026-08-19T19:00:00.000Z","revision":"workspace_revision_1"}]}
        """.utf8))
        await coordinator.hosts.connection(for: "laptop")?.connect()
        let flow = flow()
        XCTAssertTrue(flow.choices.contains(.noWorkspace))

        flow.picker.pick("laptop")

        XCTAssertFalse(flow.choices.contains(.noWorkspace), "The laptop has no Chats home")
        XCTAssertEqual(flow.existingWorkspaces.map(\.id), ["workspace_laptop"])
    }

    func testANewWorkspaceIsMadeOnThePickedMachine() async throws {
        await connectAll()
        responder.reply(instanceId: "laptop", method: "POST", path: "/workspaces", status: 201, json: Data("""
        {"id":"workspace_made","name":"Made here","permission":"ask","memoryEnabled":true,"hasFolder":false,
        "isManagedWorktree":false,"createdAt":"2026-08-19T19:00:00.000Z",
        "updatedAt":"2026-08-19T19:00:00.000Z","revision":"workspace_revision_1"}
        """.utf8))
        replyToNewChat(on: "laptop", workspaceId: "workspace_made")
        var created: [AidenHostObjectID] = []
        let flow = flow { created.append($1) }
        flow.picker.pick("laptop")

        await flow.create(inNewWorkspaceNamed: "Made here")

        XCTAssertEqual(posts("/workspaces", on: "laptop"), 1)
        XCTAssertEqual(posts("/workspaces", on: "studio"), 0)
        XCTAssertEqual(posts("/chats", on: "laptop"), 1)
        XCTAssertEqual(created.map(\.objectId), ["chat_new_laptop"])
    }

    func testAChatTappedWhileItsMachineConnectsWaitsForIt() async throws {
        await coordinator.hosts.connection(for: "studio")?.connect()
        XCTAssertEqual(try connection("laptop").connectionState, .connecting)
        replyToNewChat(on: "laptop")
        var created: [AidenHostObjectID] = []
        let flow = flow { created.append($1) }
        flow.picker.pick("laptop")
        let workspace = try workspaceFixture()

        let work = Task { await flow.create(in: workspace) }
        await assertSettles { flow.status == "Waiting for your computer…" }
        XCTAssertEqual(posts("/chats", on: "laptop"), 0)
        await coordinator.hosts.connection(for: "laptop")?.connect()
        await work.value

        XCTAssertEqual(created.map(\.instanceId), ["laptop"])
    }

    func testAStartSaysEachStepItIsOn() async throws {
        await coordinator.hosts.connection(for: "studio")?.connect()
        responder.reply(instanceId: "laptop", method: "POST", path: "/workspaces", status: 201, json: Data("""
        {"id":"workspace_made","name":"Made here","permission":"ask","memoryEnabled":true,"hasFolder":false,
        "isManagedWorktree":false,"createdAt":"2026-08-19T19:00:00.000Z",
        "updatedAt":"2026-08-19T19:00:00.000Z","revision":"workspace_revision_1"}
        """.utf8))
        replyToNewChat(on: "laptop", workspaceId: "workspace_made")
        var created: [AidenHostObjectID] = []
        let flow = flow { created.append($1) }
        flow.picker.pick("laptop")

        let work = Task { await flow.create(inNewWorkspaceNamed: "Made here") }
        await assertSettles { flow.status == "Waiting for your computer…" }
        XCTAssertTrue(flow.isCreating)
        let releaseChat = responder.hold(instanceId: "laptop", path: "/chats")
        await coordinator.hosts.connection(for: "laptop")?.connect()
        let releaseWorkspace = responder.hold(instanceId: "laptop", path: "/workspaces")
        await assertSettles { self.posts("/workspaces", on: "laptop") == 1 }
        XCTAssertEqual(flow.status, "Creating workspace…")
        releaseWorkspace()
        await assertSettles { self.posts("/chats", on: "laptop") == 1 }
        XCTAssertEqual(flow.status, "Opening chat…")
        releaseChat()
        await work.value

        XCTAssertEqual(created.count, 1)
        XCTAssertEqual(flow.status, "")
        XCTAssertFalse(flow.isCreating)
    }

    func testASecondStartWhileOneRunsDoesNothing() async throws {
        await connectAll()
        replyToNewChat(on: "laptop")
        let release = responder.hold(instanceId: "laptop", path: "/chats")
        var created: [AidenHostObjectID] = []
        let flow = flow { created.append($1) }
        flow.picker.pick("laptop")
        let workspace = try XCTUnwrap(flow.existingWorkspaces.first)
        let first = Task { await flow.create(in: workspace) }
        await assertSettles { self.posts("/chats", on: "laptop") == 1 }

        await flow.create(in: workspace)
        await flow.create(inNewWorkspaceNamed: "Another")
        XCTAssertTrue(flow.isCreating, "The refused start ended the one that runs")
        XCTAssertEqual(flow.status, "Opening chat…")
        release()
        await first.value

        XCTAssertEqual(created.count, 1)
        XCTAssertEqual(posts("/chats", on: "laptop"), 1)
        XCTAssertEqual(posts("/workspaces", on: "laptop"), 0)
        XCTAssertFalse(flow.isCreating)
    }

    func testAStoppedStartFreesTheButtonAndOpensNothing() async throws {
        await connectAll()
        replyToNewChat(on: "laptop")
        let release = responder.hold(instanceId: "laptop", path: "/chats")
        var created: [AidenHostObjectID] = []
        let flow = flow { created.append($1) }
        flow.picker.pick("laptop")
        let workspace = try XCTUnwrap(flow.existingWorkspaces.first)
        let stopped = Task { await flow.create(in: workspace) }
        await assertSettles { self.posts("/chats", on: "laptop") == 1 }

        stopped.cancel()
        await stopped.value
        release()

        XCTAssertFalse(flow.isCreating)
        XCTAssertEqual(flow.status, "")
        XCTAssertNil(coordinator.presentedError)
        await flow.create(in: workspace)
        XCTAssertEqual(created.count, 1, "Only the start that ran to its end opens a chat")
    }

    func testAMachineThatNeverConnectsEndsTheWaitWithAReason() async throws {
        XCTAssertEqual(try connection("laptop").connectionState, .connecting)
        let flow = flow(readinessWait: .milliseconds(300))
        flow.picker.pick("laptop")

        await flow.create(in: try workspaceFixture())

        XCTAssertEqual(posts("/chats", on: "laptop"), 0)
        XCTAssertEqual(coordinator.presentedError, "Laptop isn’t reachable right now. Try again once it’s connected.")
        XCTAssertFalse(flow.isCreating)
    }

    func testComposeIsAvailableWhileAnyMachineCanTakeTheChat() async throws {
        await connectAll()
        try await takeOffline("studio")
        let flow = flow()

        XCTAssertFalse(flow.isUnavailable(), "An offline default leaves the other machines to pick")
        XCTAssertFalse(flow.canStart)

        try await takeOffline("laptop")
        try await takeOffline("mini")
        XCTAssertFalse(flow.isUnavailable(), "It opens and says why (R15)")
        XCTAssertFalse(flow.canStart)
        XCTAssertEqual(flow.picker.refusalMessage, "Studio is offline. Try again once it’s back.")
    }

    func testOneOfflineMachineSaysWhyItCantTakeTheChat() async throws {
        coordinator = makeCoordinator([AidenDemoHosts.installation(instanceId: "studio", name: "Studio")])
        await connectAll()
        try await takeOffline("studio")
        let flow = flow()
        XCTAssertFalse(flow.picker.showsPicker)
        XCTAssertFalse(flow.isUnavailable())
        XCTAssertFalse(flow.canStart)

        let labels = try labels(of: AidenNewWorkMachinePicker(picker: flow.picker), showing: "offline")

        XCTAssertTrue(labels.contains("Studio is offline. Try again once it’s back."), "\(labels)")
    }

    func testOneMachineThatCantMakeBotsSaysSoInNewBot() async throws {
        var studio = AidenDemoHosts.installation(instanceId: "studio", name: "Studio")
        studio.deviceCapabilities.removeAll { $0 == .botWrite }
        coordinator = makeCoordinator([studio])
        await connectAll()

        let labels = try labels(of: AidenBotCreateView(coordinator: coordinator), showing: "can’t create Bots")

        XCTAssertTrue(labels.contains("Studio can’t create Bots from this phone."), "\(labels)")
    }

    func testALostChatWriteSaysSoInsteadOfDoingNothing() async throws {
        var laptop = AidenDemoHosts.installation(instanceId: "laptop", name: "Laptop")
        laptop.deviceCapabilities.removeAll { $0 == .chatWrite }
        coordinator = makeCoordinator([AidenDemoHosts.installation(instanceId: "studio", name: "Studio"), laptop])
        await connectAll()

        let created = try await coordinator.createChat(on: AidenNewWorkTarget(instanceId: "laptop"), in: workspaceFixture())

        XCTAssertNil(created)
        XCTAssertEqual(coordinator.presentedError, "Laptop can’t start chats from this phone. Pick another computer.")
        XCTAssertEqual(posts("/chats", on: "laptop"), 0)
    }

    func testAChatForAMachineThatLeftSaysSo() async throws {
        await connectAll()

        let created = try await coordinator.createChat(on: AidenNewWorkTarget(instanceId: "gone"), in: workspaceFixture())

        XCTAssertNil(created)
        XCTAssertEqual(coordinator.presentedError, "This computer is no longer paired. Pair it again to continue.")
    }

    func testTheDefaultPermissionIsAskedForOnceAndKeepsTheWorkspaceWhenRefused() async throws {
        let workspace = try workspaceFixture()
        var updates = 0

        let same = await AidenWorkspaceDefaultApplication.applying(workspace.permission, to: workspace) { _ in
            updates += 1
            return nil
        }
        XCTAssertEqual(updates, 0)
        XCTAssertEqual(same.feedback, .success)

        let other: AidenWorkspacePermission = workspace.permission == .ask ? .full : .ask
        let refused = await AidenWorkspaceDefaultApplication.applying(other, to: workspace) { _ in
            updates += 1
            return nil
        }
        XCTAssertEqual(updates, 1)
        XCTAssertEqual(refused.feedback, .warning)
        XCTAssertEqual(refused.workspace.id, workspace.id)
    }

    func testOpeningComposeAgainStartsOnTheDefaultMachine() async throws {
        await connectAll()
        let flow = flow()
        flow.picker.pick("laptop")

        flow.picker.startOver()

        XCTAssertEqual(flow.picker.target, AidenNewWorkTarget(instanceId: "studio"))
    }

    /// The Workspaces tab's compose is the Inbox's: with several machines it
    /// starts on the picker, on the default machine, or on the machine the strip
    /// is filtered to.
    func testWorkspacesComposeStartsOnTheFilteredMachineOrTheDefault() async throws {
        await connectAll()
        let flow = flow()
        var filter = AidenMachineFilter.all
        func chrome(grouped: Bool = true) -> AidenWorkspacesTabChrome {
            AidenWorkspacesTabChrome(
                route: { _ in .machines },
                newWork: flow,
                machines: grouped ? AidenWorkspacesTabMachines(
                    roster: AidenMachineRoster(),
                    filter: Binding(get: { filter }, set: { filter = $0 }),
                    sections: [],
                    refresh: {}
                ) : nil
            )
        }
        XCTAssertTrue(flow.picker.showsPicker)

        flow.picker.startOver(preferring: chrome().composeMachine)
        XCTAssertEqual(flow.picker.target, AidenNewWorkTarget(instanceId: "studio"), "All starts on the default")

        filter = .machine("laptop")
        flow.picker.startOver(preferring: chrome().composeMachine)
        XCTAssertEqual(flow.picker.target, AidenNewWorkTarget(instanceId: "laptop"), "A filter starts on its machine")

        try await takeOffline("mini")
        filter = .machine("mini")
        flow.picker.startOver(preferring: chrome().composeMachine)
        XCTAssertEqual(flow.picker.target, AidenNewWorkTarget(instanceId: "mini"), "It stays on the filtered machine")
        XCTAssertFalse(flow.canStart)
        XCTAssertEqual(flow.picker.refusalMessage, "Mini is offline. Pick another computer, or try again once it’s back.")

        flow.picker.startOver(preferring: chrome(grouped: false).composeMachine)
        XCTAssertEqual(flow.picker.target, AidenNewWorkTarget(instanceId: "studio"), "One machine listed starts on the default")

        flow.picker.startOver(preferring: "gone")
        XCTAssertEqual(flow.picker.target, AidenNewWorkTarget(instanceId: "studio"), "A machine that left falls back to the default")

        // Hide is the Inbox's. The Workspaces tab still lists a hidden machine,
        // so its compose offers it, and starts on it when the strip is on it.
        preferences.update("laptop") { $0.isHidden = true }
        flow.picker.startOver()
        XCTAssertFalse(flow.picker.machines.map(\.id).contains("laptop"), "The Inbox's compose leaves a hidden machine out")
        filter = .machine("laptop")
        flow.picker.startOver(preferring: chrome().composeMachine, offeringHidden: true)
        XCTAssertTrue(flow.picker.machines.map(\.id).contains("laptop"), "The Workspaces tab's compose offers a hidden machine")
        XCTAssertEqual(flow.picker.target, AidenNewWorkTarget(instanceId: "laptop"), "A filter on a hidden machine starts there")
        XCTAssertTrue(flow.canStart)
        filter = .all
        flow.picker.startOver(preferring: chrome().composeMachine, offeringHidden: true)
        XCTAssertTrue(flow.picker.machines.map(\.id).contains("laptop"))
        XCTAssertEqual(flow.picker.target, AidenNewWorkTarget(instanceId: "studio"), "All still starts on the default")
        XCTAssertTrue(flow.picker.pick("laptop"), "A hidden machine can be picked from the Workspaces tab")
        flow.picker.startOver()
        XCTAssertFalse(flow.picker.machines.map(\.id).contains("laptop"), "The Inbox's compose leaves it out again")
        XCTAssertEqual(flow.picker.target, AidenNewWorkTarget(instanceId: "studio"))
    }

    /// With every machine hidden from the Inbox, the Workspaces tab still lists
    /// them, so its compose opens and starts on the filtered machine. The Inbox's
    /// stays closed, whichever compose was opened last.
    func testWithEveryMachineHiddenTheWorkspacesComposeStillOpens() async throws {
        await connectAll()
        let flow = flow()
        for connection in coordinator.hosts.ordered {
            preferences.update(connection.instanceId) { $0.isHidden = true }
        }
        XCTAssertTrue(flow.isUnavailable(), "The Inbox's compose has a machine")
        XCTAssertFalse(flow.isUnavailable(offeringHidden: true), "The Workspaces tab's compose is closed")

        flow.picker.startOver(preferring: "laptop", offeringHidden: true)
        XCTAssertEqual(flow.picker.target, AidenNewWorkTarget(instanceId: "laptop"), "A filter starts on its machine")
        XCTAssertTrue(flow.canStart)
        XCTAssertTrue(flow.isUnavailable(), "Opening the Workspaces compose opened the Inbox's")

        flow.picker.startOver(offeringHidden: true)
        XCTAssertEqual(flow.picker.target, AidenNewWorkTarget(instanceId: "studio"), "All starts on the default")

        flow.picker.startOver()
        XCTAssertTrue(flow.isUnavailable())
        XCTAssertFalse(flow.isUnavailable(offeringHidden: true), "Opening the Inbox's compose closed the Workspaces tab's")
    }

    // MARK: A new Bot

    func testANewBotIsCreatedOnThePickedMachine() async throws {
        await connectAll()
        let context = try coordinator.ownerContext(for: "laptop")
        let operations = AidenBotCreateOperations.make(coordinator: coordinator, context: context)

        XCTAssertEqual(operations.instanceId, "laptop")
        // The demo machine has no answer for this, and the request is what counts.
        _ = try? await operations.create(try AidenBotCreateRequest(
            name: "Planner",
            purpose: "Plans my week",
            instructions: "Plan my week.",
            avatar: .recipe(AidenBotEditorDraft.defaultAvatar),
            access: nil
        ), UUID())

        XCTAssertEqual(posts("/bots", on: "laptop"), 1)
        XCTAssertEqual(posts("/bots", on: "studio"), 0)
        coordinator.setDefaultMachine("mini")
        XCTAssertTrue(operations.isCurrent(), "A Bot on its way stays with its machine when the default moves")
    }

    func testANewBotWaitsOnThePickedMachine() async throws {
        await coordinator.hosts.connection(for: "studio")?.connect()
        let context = try coordinator.ownerContext(for: "laptop")
        let operations = AidenBotCreateOperations.make(coordinator: coordinator, context: context)

        let answered = await operations.waitForConnection(.milliseconds(300))

        XCTAssertFalse(answered, "The default being connected says nothing about the laptop")
    }

    private func botStoreRoot() -> URL {
        let root = FileManager.default.temporaryDirectory
            .appending(path: "AidenNewWorkTargetTests-\(UUID().uuidString)", directoryHint: .isDirectory)
        roots.append(root)
        return root
    }

    private func botAsk(_ name: String) -> AidenBotCreateInput {
        AidenBotCreateInput(name: name, purpose: "Plans my week", draft: nil)
    }

    /// A New Bot an earlier launch left waiting on `instanceId`.
    private func parkAsk(_ name: String, on instanceId: String, in root: URL) async throws {
        let context = try coordinator.ownerContext(for: instanceId)
        let saved = await AidenBotOutboxStore(root: root).savePendingCreate(
            AidenBotPendingCreate(input: botAsk(name), frozen: nil, createdAt: Date()),
            instanceId: context.instanceId,
            deviceId: context.deviceId
        )
        XCTAssertTrue(saved)
    }

    func testAParkedAskSurvivesANewPickOfItsMachine() async throws {
        await connectAll()
        let root = botStoreRoot()
        try await parkAsk("Planner", on: "laptop", in: root)
        let context = try coordinator.ownerContext(for: "laptop")
        let flow = AidenBotCreateFlow(store: AidenBotOutboxStore(root: root))

        await flow.submit(
            botAsk("Reader"),
            operations: .make(coordinator: coordinator, context: context)
        ) { _ in XCTFail("Nothing should be made over a parked ask") }

        let onDisk = await AidenBotOutboxStore(root: root).pendingCreate(instanceId: context.instanceId, deviceId: context.deviceId)
        XCTAssertEqual(onDisk?.input.name, "Planner", "The words the person left are still there")
        XCTAssertEqual(flow.failure(instanceId: context.instanceId, deviceId: context.deviceId)?.input.name, "Planner")
        XCTAssertEqual(posts("/bots", on: "laptop"), 0)
    }

    func testAnAskParkedOnAnyMachineComesBackWithTheMachinesName() async throws {
        await connectAll()
        let root = botStoreRoot()
        try await parkAsk("Planner", on: "laptop", in: root)
        let flow = AidenBotCreateFlow(store: AidenBotOutboxStore(root: root))
        XCTAssertEqual(coordinator.defaultInstanceId, "studio")

        await flow.restoreEveryMachine(coordinator: coordinator)

        let failure = try XCTUnwrap(flow.failureToShow(coordinator: coordinator), "A relaunch shows it, whichever machine is the default")
        XCTAssertEqual(failure.input.name, "Planner")
        XCTAssertEqual(failure.instanceId, "laptop")
        XCTAssertEqual(failure.shownMessage(coordinator: coordinator), "Laptop: \(AidenBotCreateFlow.interrupted)")
    }

    func testAnAskOnTheDefaultNeedsNoMachineName() async throws {
        await connectAll()
        let root = botStoreRoot()
        try await parkAsk("Planner", on: "studio", in: root)
        let flow = AidenBotCreateFlow(store: AidenBotOutboxStore(root: root))

        await flow.restoreEveryMachine(coordinator: coordinator)

        let failure = try XCTUnwrap(flow.failureToShow(coordinator: coordinator))
        XCTAssertEqual(failure.shownMessage(coordinator: coordinator), AidenBotCreateFlow.interrupted)
    }

    func testNewBotWaitsUntilEveryMachineHasBeenLookedAt() async throws {
        await connectAll()
        let flow = AidenBotCreateFlow(store: AidenBotOutboxStore(root: botStoreRoot()))

        XCTAssertFalse(flow.canOpenNewBot(coordinator: coordinator))
        await flow.restoreEveryMachine(coordinator: coordinator)

        XCTAssertTrue(flow.canOpenNewBot(coordinator: coordinator))
    }

    /// A default machine that can't make Bots doesn't close New Bot for another
    /// that can: with both listed it opens, and its picker starts on that one.
    func testNewBotOpensWhenAnotherMachineThanTheDefaultCanMakeBots() async throws {
        var studio = AidenDemoHosts.installation(instanceId: "studio", name: "Studio")
        studio.deviceCapabilities.removeAll { $0 == .botRead || $0 == .botWrite }
        coordinator = makeCoordinator([studio, AidenDemoHosts.installation(instanceId: "laptop", name: "Laptop")])
        await connectAll()
        let flow = AidenBotCreateFlow(store: AidenBotOutboxStore(root: botStoreRoot()))
        await flow.restoreEveryMachine(coordinator: coordinator)
        let defaultCanCreate = AidenBotsAvailability.resolve(try connection("studio").installation).canWrite
        XCTAssertFalse(defaultCanCreate)
        func canTap(grouped: Bool) -> Bool {
            AidenBotCreateFlow.canTapNewBot(
                groupsMachines: grouped,
                defaultCanCreate: defaultCanCreate,
                canOpen: flow.canOpenNewBot(coordinator: coordinator),
                coordinator: coordinator
            )
        }

        XCTAssertTrue(canTap(grouped: true), "Laptop can make Bots")
        XCTAssertFalse(canTap(grouped: false), "Listing only the default, it follows the default")
        let picker = picker(.bot)
        XCTAssertEqual(picker.target, AidenNewWorkTarget(instanceId: "laptop"), "It starts on a machine that can")
        XCTAssertTrue(picker.canStart)
        XCTAssertEqual(picker.machines.first { $0.id == "studio" }?.refusal, .cannotCreateBots)
        XCTAssertFalse(picker.pick("studio"))

        try await takeOffline("laptop")
        XCTAssertTrue(canTap(grouped: true), "Offline, it still opens and says why inside")

        var laptop = try connection("laptop").installation
        laptop.deviceCapabilities.removeAll { $0 == .botWrite }
        coordinator = makeCoordinator([studio, laptop])
        await connectAll()
        let none = AidenBotCreateFlow(store: AidenBotOutboxStore(root: botStoreRoot()))
        await none.restoreEveryMachine(coordinator: coordinator)
        XCTAssertFalse(
            AidenBotCreateFlow.canTapNewBot(
                groupsMachines: true,
                defaultCanCreate: false,
                canOpen: none.canOpenNewBot(coordinator: coordinator),
                coordinator: coordinator
            ),
            "No machine can make Bots"
        )
    }

    func testNewBotOpensWithEveryMachineOfflineAndSaysWhyInside() async throws {
        await connectAll()
        for id in ["studio", "laptop", "mini"] { try await takeOffline(id) }
        let flow = AidenBotCreateFlow(store: AidenBotOutboxStore(root: botStoreRoot()))
        await flow.restoreEveryMachine(coordinator: coordinator)

        XCTAssertTrue(flow.canOpenNewBot(coordinator: coordinator), "R15: it opens, connected or not")
        let picker = picker(.bot)
        XCTAssertFalse(picker.canStart)
        XCTAssertEqual(picker.refusalMessage, "Studio is offline. Try again once it’s back.")
    }

    func testANewBotForAMachineThatLeftNeverFallsToTheDefault() async throws {
        await connectAll()

        XCTAssertThrowsError(try AidenBotCreateOperations.context(
            for: AidenNewWorkTarget(instanceId: "gone"),
            coordinator: coordinator
        ))
        XCTAssertEqual(try AidenBotCreateOperations.context(for: nil, coordinator: coordinator).instanceId, "studio")
    }

    func testABotOnItsWayToAnotherMachineShowsARow() async throws {
        await connectAll()
        let context = try coordinator.ownerContext(for: "laptop")
        let release = responder.hold(instanceId: "laptop", path: "/bot-capabilities")
        let flow = AidenBotCreateFlow(store: nil)
        let operations = AidenBotCreateOperations.make(coordinator: coordinator, context: context)
        let making = Task { await flow.submit(self.botAsk("Planner"), operations: operations) { _ in } }
        await assertSettles { flow.pending != nil }
        defer { release() }

        let shown = try XCTUnwrap(flow.shownPending(coordinator: coordinator))
        XCTAssertEqual(shown.pending.name, "Planner")
        XCTAssertEqual(shown.machine, "Laptop")
        XCTAssertEqual(AidenBotCreateCopy.creating(on: "Laptop"), "Creating on Laptop…")

        release()
        await making.value
    }

    func testTryAgainGoesToTheFailuresOwnMachineOnly() async throws {
        await connectAll()
        let root = botStoreRoot()
        try await parkAsk("Planner", on: "laptop", in: root)
        let flow = AidenBotCreateFlow(store: AidenBotOutboxStore(root: root))
        await flow.restoreEveryMachine(coordinator: coordinator)
        let failure = try XCTUnwrap(flow.failureToShow(coordinator: coordinator))

        let pairing = try XCTUnwrap(failure.retryPairing(coordinator: coordinator))
        XCTAssertEqual(pairing.instanceId, "laptop")
        XCTAssertEqual(pairing.deviceId, failure.deviceId)

        var repaired = failure
        repaired.deviceId = "another-device"
        XCTAssertNil(repaired.retryPairing(coordinator: coordinator), "A new pairing isn't the phone that asked")

        XCTAssertEqual(
            flow.retry(failure, instanceId: "studio", deviceId: failure.deviceId), .none,
            "Another machine can't answer for this failure"
        )
        XCTAssertNotNil(flow.failure(instanceId: failure.instanceId, deviceId: failure.deviceId))
    }

    // MARK: Scheduled tasks and Usage

    private static let taskJSON = #"{"id":"task-laptop","revision":"rev_task_1","name":"Laptop task","enabled":true,"schedule":"0 8 * * *","timezone":"UTC","mode":"llm","permission":"read-only","providerId":"provider-1","modelId":"model-1","prompt":"Summarize","notify":true,"running":false,"createdAt":"2026-08-19T12:00:00.000Z","updatedAt":"2026-08-19T12:00:00.000Z"}"#
    private static let settingsJSON = #"{"revision":"rev-settings","enabled":true,"defaultMode":"llm","defaultPermission":"read-only","defaultMcpEnabled":false,"defaultNotify":true,"defaultTimezone":"UTC"}"#

    private func replyToSchedules(on instanceId: String) {
        responder.reply(instanceId: instanceId, path: "/scheduled-tasks", status: 200, json: Data(#"{"tasks":[\#(Self.taskJSON)]}"#.utf8))
        responder.reply(instanceId: instanceId, path: "/scheduled-tasks/settings", status: 200, json: Data(Self.settingsJSON.utf8))
    }

    private func scheduledCache() -> AidenScheduledTaskCache {
        let root = FileManager.default.temporaryDirectory
            .appending(path: "AidenNewWorkTargetTests-\(UUID().uuidString)", directoryHint: .isDirectory)
        roots.append(root)
        return AidenScheduledTaskCache(root: root)
    }

    func testScheduledTasksReadThePickedMachine() async throws {
        await connectAll()
        replyToSchedules(on: "laptop")
        let model = AidenScheduledTasksModel(
            coordinator: coordinator,
            cache: scheduledCache(),
            machine: AidenNewWorkTarget(instanceId: "laptop")
        )

        await model.load()

        XCTAssertEqual(model.tasks.map(\.id), ["task-laptop"])
        XCTAssertTrue(responder.requests(instanceId: "laptop").contains("GET /scheduled-tasks"))
        XCTAssertFalse(responder.requests(instanceId: "studio").contains("GET /scheduled-tasks"))
        XCTAssertEqual(coordinator.defaultInstanceId, "studio")
    }

    func testAScheduledPageStaysOnItsMachineWhenTheDefaultMoves() async throws {
        await connectAll()
        replyToSchedules(on: "laptop")
        let model = AidenScheduledTasksModel(
            coordinator: coordinator,
            cache: scheduledCache(),
            machine: AidenNewWorkTarget(instanceId: "laptop")
        )
        await model.load()

        coordinator.setDefaultMachine("mini")

        XCTAssertTrue(model.isConnected)
        XCTAssertTrue(model.canManageSchedules)
        XCTAssertEqual(model.tasks.map(\.id), ["task-laptop"])
    }

    func testScheduledTasksAskThePickedMachineForAccess() async throws {
        var laptop = AidenDemoHosts.installation(instanceId: "laptop", name: "Laptop")
        laptop.deviceCapabilities.removeAll { $0 == .scheduleRead }
        coordinator = makeCoordinator([AidenDemoHosts.installation(instanceId: "studio", name: "Studio"), laptop])
        await connectAll()

        let model = AidenScheduledTasksModel(
            coordinator: coordinator,
            cache: scheduledCache(),
            machine: AidenNewWorkTarget(instanceId: "laptop")
        )

        XCTAssertFalse(model.canReadSchedules, "The default can read schedules, and that isn't the question")
    }

    func testScheduledTasksWithNoMachineKeepToTheSelectedOne() async throws {
        await connectAll()
        replyToSchedules(on: "studio")
        let model = AidenScheduledTasksModel(coordinator: coordinator, cache: scheduledCache())
        await model.load()
        XCTAssertEqual(model.tasks.map(\.id), ["task-laptop"])

        coordinator.setDefaultMachine("mini")

        XCTAssertFalse(model.isConnected, "The old shell's page ends with the selection")
    }

    /// Answers `GET /usage` for whichever range was asked, as a Mac does.
    private func replyToUsage(on instanceId: String, requests: Int) {
        responder.reply(instanceId: instanceId, path: "/usage", status: 200) { url in
            let range = URLComponents(url: url, resolvingAgainstBaseURL: false)?
                .queryItems?.first { $0.name == "range" }?.value ?? "30d"
            return Data("""
        {"range":"\(range)","startDate":"2026-07-21","endDate":"2026-08-19",
        "totals":{"requests":\(requests),"completedRequests":\(requests),"failedRequests":0,"cancelledRequests":0,
        "reportedTokenRequests":0,"unmeteredRequests":0,"localRequests":0,"costedRequests":0,
        "unpricedHostedRequests":0,"hostedCostUsd":0,"activeDays":1,"currentStreak":1,"longestStreak":1,
        "tokens":{"input":0,"output":0,"cacheRead":0,"cacheWrite":0,"cacheWrite1h":0,"reasoning":0,"total":0}},
        "days":[],"models":[]}
        """.utf8)
        }
    }

    func testAnOfflineMachineStaysPickableForReading() async throws {
        await connectAll()
        try await takeOffline("laptop")
        let picker = picker(.reading)

        let laptop = try XCTUnwrap(picker.machines.first { $0.id == "laptop" })
        XCTAssertTrue(laptop.canBePicked)
        XCTAssertEqual(laptop.detail, "Offline", "It still says so")

        XCTAssertTrue(picker.pick("laptop"))
        XCTAssertTrue(picker.canStart)
        XCTAssertNil(picker.refusalMessage, "Scheduled and Usage say what they show themselves")
    }

    func testAnOfflineDefaultStaysUsableForReading() async throws {
        await connectAll()
        try await takeOffline("studio")

        let picker = picker(.reading)

        XCTAssertTrue(picker.canStart)
        XCTAssertEqual(picker.pickedMachine?.detail, "Default · Offline")
    }

    func testAnOfflineMachineStillShowsItsCachedScheduledTasks() async throws {
        await connectAll()
        replyToSchedules(on: "laptop")
        let cache = scheduledCache()
        let target = AidenNewWorkTarget(instanceId: "laptop")
        let online = AidenScheduledTasksModel(coordinator: coordinator, cache: cache, machine: target)
        await online.load()
        try await cache.store(instanceId: "laptop", tasks: online.tasks, settings: online.settings)
        try await takeOffline("laptop")
        let picker = picker(.reading)

        XCTAssertTrue(picker.pick("laptop"))
        let model = AidenScheduledTasksModel(coordinator: coordinator, cache: cache, machine: picker.target)
        await model.load()

        XCTAssertEqual(model.tasks.map(\.id), ["task-laptop"])
    }

    /// Its own memory, so no other test's figures show.
    private func usageModel(memory: AidenUsageMemory? = nil) -> AidenUsageOverviewModel {
        AidenUsageOverviewModel(coordinator: coordinator, preferences: preferences, memory: memory ?? AidenUsageMemory())
    }

    private func usageRequests(on instanceId: String) -> Int {
        responder.requests(instanceId: instanceId).filter { $0 == "GET /usage" }.count
    }

    func testAllComputersAddsUpWhatEachMachineReportsOfItself() async throws {
        await connectAll()
        replyToUsage(on: "studio", requests: 1)
        replyToUsage(on: "laptop", requests: 9)
        replyToUsage(on: "mini", requests: 4)
        let model = usageModel()

        XCTAssertEqual(model.scope, .all, "Usage opens on every computer")
        await model.load()

        XCTAssertEqual(model.overview.totalRequests, 14)
        XCTAssertEqual(model.readings.map(\.phase), [.answered, .answered, .answered])
        XCTAssertEqual(["studio", "laptop", "mini"].map(usageRequests(on:)), [1, 1, 1], "Each machine is asked once, for its own figures")
    }

    func testAPickShowsNoOtherMachinesUsageBeforeItAnswers() async throws {
        await connectAll()
        replyToUsage(on: "studio", requests: 1)
        replyToUsage(on: "laptop", requests: 9)
        let model = usageModel()
        model.select(.machine("studio"))
        await model.load()
        XCTAssertEqual(model.overview.totalRequests, 1)
        XCTAssertEqual(usageRequests(on: "laptop"), 0, "Only the picked machine is asked")

        model.select(.machine("laptop"))

        XCTAssertEqual(model.overview.totalRequests, 0, "Another machine's numbers never show under this one's name")
        XCTAssertTrue(model.overview.isPlaceholder)

        await model.load()
        XCTAssertEqual(model.overview.totalRequests, 9)
    }

    func testAPickedMachineThatFailsShowsNoOtherMachinesUsage() async throws {
        await connectAll()
        replyToUsage(on: "studio", requests: 1)
        responder.reply(instanceId: "laptop", path: "/usage", status: 500, json: Data(#"{"error":{"code":"internal_error","message":"No.","requestId":"request_1","retryable":false}}"#.utf8))
        let model = usageModel()
        model.select(.machine("studio"))
        await model.load()

        model.select(.machine("laptop"))
        await model.load()

        XCTAssertEqual(model.readings.map(\.phase), [.failed])
        XCTAssertFalse(model.overview.hasFigures)
        XCTAssertEqual(model.overview.totalRequests, 0)

        replyToUsage(on: "laptop", requests: 9)
        let key = model.loadKey
        model.retry()
        XCTAssertNotEqual(model.loadKey, key, "Try again restarts the page's own load task")
        await model.load()
        XCTAssertEqual(model.readings.map(\.phase), [.answered])
        XCTAssertEqual(model.overview.totalRequests, 9)
    }

    func testUsageIsOfferedOnlyWhenAComputerThePageListsSharesIt() async throws {
        var studio = AidenDemoHosts.installation(instanceId: "studio", name: "Studio")
        studio.deviceCapabilities = studio.deviceCapabilities.filter { $0 != .serverRead }
        studio.serverCapabilities = studio.serverCapabilities?.filter { $0 != .serverRead }
        coordinator = makeCoordinator([studio, AidenDemoHosts.installation(instanceId: "laptop", name: "Laptop")])
        await connectAll()
        preferences.update("laptop") { $0.isHidden = true }

        XCTAssertFalse(
            AidenUsageOverviewModel.anyComputerSharesUsage(coordinator: coordinator, preferences: preferences),
            "The page hides the laptop, so the drawer can't open onto nothing"
        )
        XCTAssertTrue(usageModel().nothingShared)

        preferences.update("laptop") { $0.isHidden = false }

        XCTAssertTrue(AidenUsageOverviewModel.anyComputerSharesUsage(coordinator: coordinator, preferences: preferences))
    }

    func testAnOfflineMachineKeepsItsLastFiguresMarkedAsSaved() async throws {
        await connectAll()
        replyToUsage(on: "studio", requests: 1)
        replyToUsage(on: "laptop", requests: 9)
        replyToUsage(on: "mini", requests: 4)
        let memory = AidenUsageMemory()
        await usageModel(memory: memory).load()

        try await takeOffline("laptop")
        let model = usageModel(memory: memory)
        await model.load()

        let laptop = try XCTUnwrap(model.readings.first { $0.id == "laptop" })
        XCTAssertEqual(laptop.phase, .offline)
        XCTAssertTrue(laptop.showsSavedFigures)
        XCTAssertEqual(model.overview.totalRequests, 14, "Its last figures still count")
    }

    func testAnOfflineMachineWithNoFiguresIsLeftOutNotCountedAsZero() async throws {
        await connectAll()
        replyToUsage(on: "studio", requests: 1)
        replyToUsage(on: "mini", requests: 4)
        try await takeOffline("laptop")
        let model = usageModel()

        await model.load()

        let laptop = try XCTUnwrap(model.readings.first { $0.id == "laptop" })
        XCTAssertFalse(laptop.isCounted)
        XCTAssertEqual(laptop.statusText, "Offline · Not counted")
        XCTAssertEqual(model.overview.totalRequests, 5)
        XCTAssertFalse(model.overview.isPlaceholder)
    }

    func testAnOlderAnswerThatLandsLateNeverReplacesANewerOne() async throws {
        await connectAll()
        replyToUsage(on: "studio", requests: 9)
        let arrivals = OSAllocatedUnfairLock(initialState: 0)
        responder.delay(instanceId: "studio", path: "/usage") {
            arrivals.withLock { count in
                count += 1
                return count == 1 ? 0.6 : 0
            }
        }
        let model = usageModel()
        model.select(.machine("studio"))

        let older = Task { await model.load() }
        await assertSettles { self.usageRequests(on: "studio") == 1 }
        await model.load(refresh: true)
        XCTAssertEqual(model.overview.totalRequests, 9)
        replyToUsage(on: "studio", requests: 1)
        await older.value

        XCTAssertEqual(model.overview.totalRequests, 9, "The first request's late answer is dropped")
    }

    // MARK: The default machine

    func testTheOldNameForwardsToTheDefaultMachine() async throws {
        await connectAll()

        coordinator.setDefaultMachine("laptop")

        XCTAssertEqual(coordinator.defaultInstanceId, "laptop")
        XCTAssertEqual(coordinator.defaultInstanceId, "laptop")
        XCTAssertEqual(coordinator.installationStore.activeInstallationId, "laptop", "The saved field keeps its name, so nothing migrates")
    }

    func testChangingTheDefaultDisconnectsAndReloadsNothing() async throws {
        await connectAll()
        let owners = try ["studio", "laptop", "mini"].map { try coordinator.ownerContext(for: $0) }
        let requests = ["studio", "laptop", "mini"].map { responder.requests(instanceId: $0) }
        let generations = try ["studio", "laptop", "mini"].map { try connection($0).hostGeneration }
        let workspaces = coordinator.hosts.ordered.map(\.workspaces)

        let outcome = coordinator.setDefaultMachine("laptop")
        await settle()

        guard case .success = outcome else { return XCTFail("Got \(outcome)") }
        XCTAssertEqual(coordinator.connectionState, .connected)
        XCTAssertEqual(coordinator.hosts.ordered.map(\.connectionState), [.connected, .connected, .connected])
        XCTAssertEqual(["studio", "laptop", "mini"].map { responder.requests(instanceId: $0) }, requests, "Nothing is asked of any machine")
        XCTAssertEqual(try ["studio", "laptop", "mini"].map { try connection($0).hostGeneration }, generations)
        XCTAssertEqual(coordinator.hosts.ordered.map(\.workspaces), workspaces)
        XCTAssertTrue(owners.allSatisfy(coordinator.isLive), "Open chats hold owner contexts, and those carry on")
    }

    func testChangingTheDefaultEndsWhatWasBoundToTheSelection() async throws {
        await connectAll()
        let selected = try coordinator.requestContext()

        coordinator.setDefaultMachine("laptop")

        XCTAssertFalse(coordinator.isCurrent(selected), "`isCurrent` still means the selected machine")
        XCTAssertEqual(try coordinator.requestContext().instanceId, "laptop")
    }

    func testChangingTheDefaultWaitsForARunningChange() async throws {
        await connectAll()
        let release = responder.hold(instanceId: "studio", path: "/workspaces")
        let work = Task { await self.coordinator.createWorkspaceOutcome(.folderless(name: "Held")) }
        await assertSettles { self.coordinator.isMutating }

        let outcome = coordinator.setDefaultMachine("laptop")

        guard case .busy = outcome else { return XCTFail("Got \(outcome)") }
        XCTAssertEqual(coordinator.defaultInstanceId, "studio")
        release()
        _ = await work.value
    }

    func testAMachineThatLeftCantBecomeTheDefault() async throws {
        await connectAll()
        try connection("laptop").markRevoked()

        let outcome = coordinator.setDefaultMachine("laptop")

        guard case .stale = outcome else { return XCTFail("Got \(outcome)") }
        XCTAssertEqual(coordinator.defaultInstanceId, "studio")
    }

    func testChangingTheDefaultLeavesAConnectRunning() async throws {
        let release = responder.hold(instanceId: "studio", path: "/server")
        defer { release() }
        let studio = try connection("studio")
        let connecting = Task { await studio.connect() }
        await assertSettles { studio.isConnectInFlight }

        coordinator.setDefaultMachine("laptop")
        await settle()

        XCTAssertTrue(studio.isConnectInFlight, "Studio is still a machine the person may be using")
        release()
        await connecting.value
        XCTAssertEqual(studio.connectionState, .connected)
    }

    func testAnOpenBotChatStaysOnItsMachineWhenTheDefaultMoves() async throws {
        let responder = AidenDemoResponder()
        self.responder = responder
        coordinator = AidenDemoHosts.coordinator(.four, responder: responder, machinePreferences: preferences)
        await connectAll()
        let session = AidenComposerSession()
        let botID = "bot_scout"
        let window = try await show(AidenBotSessionChatView(
            coordinator: coordinator,
            botID: botID,
            composerSession: session,
            machine: try XCTUnwrap(coordinator.defaultInstanceId)
        ))
        defer { close(window) }
        await assertSettles({ (session.draftOwner as? AidenBotSessionModel)?.hasLoaded == true }, timeout: 15)
        let opened = try XCTUnwrap(session.draftOwner as? AidenBotSessionModel)
        let next = try XCTUnwrap(coordinator.hosts.ordered.first { $0.instanceId != opened.owner.instanceId })

        coordinator.setDefaultMachine(next.instanceId)
        await settle()

        XCTAssertTrue(session.draftOwner === opened, "The chat keeps its model")
        XCTAssertFalse(
            responder.requests(instanceId: next.instanceId).contains("GET /bots/\(botID)/session"),
            "The chat doesn't start over on the new default"
        )
    }

    func testMovingTheDefaultLeavesAnOpenChatsToolsAlone() async throws {
        await connectAll()
        let before = AidenBotChatToolsSessionIdentity(coordinator: coordinator, owner: "studio")

        coordinator.setDefaultMachine("laptop")

        XCTAssertEqual(AidenBotChatToolsSessionIdentity(coordinator: coordinator, owner: "studio"), before, "Read aloud keeps going")
    }

    func testAnOpenChatsToolsStopWhenItsOwnMachineChanges() async throws {
        await connectAll()
        let before = AidenBotChatToolsSessionIdentity(coordinator: coordinator, owner: "laptop")

        try await takeOffline("laptop")

        XCTAssertNotEqual(AidenBotChatToolsSessionIdentity(coordinator: coordinator, owner: "laptop"), before)
    }

    private func replyToBotCapabilities(on instanceId: String) throws {
        let url = try XCTUnwrap(Bundle(for: Self.self).url(forResource: "contract", withExtension: "json"))
        let contract = try XCTUnwrap(JSONSerialization.jsonObject(with: Data(contentsOf: url)) as? [String: Any])
        let catalog = try XCTUnwrap(contract["botCapabilityCatalog"])
        responder.reply(
            instanceId: instanceId,
            path: "/bot-capabilities",
            status: 200,
            json: try JSONSerialization.data(withJSONObject: catalog)
        )
    }

    /// A Bot's chat keeps its tools on the Bot's own machine, so Files stay
    /// while the default moves away and back, with nothing read again.
    func testABotsFilesStayWithItsMachineWhenTheDefaultMoves() async throws {
        let responder = AidenDemoResponder()
        self.responder = responder
        coordinator = AidenDemoHosts.coordinator(.four, responder: responder, machinePreferences: preferences)
        await connectAll()
        let home = try XCTUnwrap(coordinator.defaultInstanceId)
        try replyToBotCapabilities(on: home)
        let next = try XCTUnwrap(coordinator.hosts.ordered.first { $0.instanceId != home }).instanceId
        let tools = AidenBotChatToolsModel(
            chatID: "chat_bot_scout",
            botID: "bot_scout",
            machine: home,
            cache: AidenBotCache(root: botStoreRoot())
        )
        await tools.load(coordinator: coordinator)
        XCTAssertNotNil(tools.reachableFileGrant(coordinator: coordinator, hostAllowsMutations: true))

        coordinator.setDefaultMachine(next)

        let grant = try XCTUnwrap(tools.reachableFileGrant(coordinator: coordinator, hostAllowsMutations: true))
        XCTAssertEqual(grant.context.instanceId, home)
        XCTAssertTrue(grant.allowsWrites)
        XCTAssertFalse(responder.requests(instanceId: next).contains("GET /bot-capabilities"))
    }

    // MARK: The Settings row

    /// Settings' labels, once one `waitingFor` matches shows. Its rows don't
    /// all show in the same pass: on a cold start the Default computer menu
    /// can come after Appearance.
    private func settingsLabels(waitingFor label: (String) -> Bool) throws -> [String] {
        Self.setAccessibilityAutomation(true)
        defer { Self.setAccessibilityAutomation(false) }
        let window = try showSynchronously(NavigationStack {
            AidenAppSettingsView(coordinator: coordinator, appearance: AidenAppearanceStore())
        })
        defer { close(window) }
        _ = runMainLoop(until: { accessibleElements(in: window).contains { $0.accessibilityLabel.map(label) == true } })
        return accessibleElements(in: window).compactMap(\.accessibilityLabel)
    }

    func testSettingsHasADefaultMachineRow() throws {
        let isDefaultRow: (String) -> Bool = { $0.hasPrefix("Default computer") }
        XCTAssertTrue(try settingsLabels(waitingFor: isDefaultRow).contains(where: isDefaultRow))
    }

    func testTheDefaultRowOffersOfflineMachinesAndKeepsAHiddenDefault() async throws {
        await connectAll()
        try await takeOffline("laptop")
        preferences.update("studio") { $0.isHidden = true }
        preferences.update("mini") { $0.isHidden = true }

        let machines = AidenNewWorkPicker.defaultMachineChoices(coordinator: coordinator, preferences: preferences)

        XCTAssertEqual(machines.map(\.id), ["studio", "laptop"], "The default always shows, and offline is a state, not a reason to refuse")
    }

    // MARK: Helpers

    private func workspaceFixture() throws -> AidenWorkspace {
        try AidenRemoteJSONDecoder.decode(AidenWorkspace.self, from: Data("""
        {"id":"workspace_app","name":"Aiden Agent","permission":"ask","memoryEnabled":true,"hasFolder":true,
        "isManagedWorktree":false,"createdAt":"2026-08-19T19:00:00.000Z",
        "updatedAt":"2026-08-19T19:00:00.000Z","revision":"workspace_revision_7"}
        """.utf8))
    }

    private static func setAccessibilityAutomation(_ enabled: Bool) {
        typealias SetFunction = @convention(c) (Bool) -> Void
        guard let library = dlopen("/usr/lib/libAccessibility.dylib", RTLD_NOW),
              let symbol = dlsym(library, "_AXSSetAutomationEnabled") else { return }
        unsafeBitCast(symbol, to: SetFunction.self)(enabled)
    }

    private func assertSettles(
        _ condition: @escaping @MainActor () -> Bool,
        timeout: TimeInterval = 5,
        file: StaticString = #filePath,
        line: UInt = #line
    ) async {
        let deadline = Date().addingTimeInterval(timeout)
        while !condition(), Date() < deadline {
            try? await Task.sleep(for: .milliseconds(10))
        }
        XCTAssertTrue(condition(), "Never settled", file: file, line: line)
    }

    /// Long enough for a request or a view's `.task` to have gone out if one was going to.
    private func settle() async {
        try? await Task.sleep(for: .milliseconds(300))
    }

    private func window(showing view: some View) throws -> UIWindow {
        let scene = try XCTUnwrap(UIApplication.shared.connectedScenes.compactMap { $0 as? UIWindowScene }.first)
        let window = UIWindow(windowScene: scene)
        window.frame = CGRect(x: 0, y: 0, width: 390, height: 800)
        window.rootViewController = UIHostingController(rootView: view.environment(AidenHapticCenter()))
        window.makeKeyAndVisible()
        return window
    }

    private func show(_ view: some View) async throws -> UIWindow {
        await assertSettles({ !UIApplication.shared.connectedScenes.isEmpty }, timeout: 30)
        return try window(showing: view)
    }

    private func showSynchronously(_ view: some View) throws -> UIWindow {
        _ = runMainLoop(until: { !UIApplication.shared.connectedScenes.isEmpty }, timeout: 10)
        let window = try window(showing: view)
        RunLoop.main.run(until: Date().addingTimeInterval(0.2))
        return window
    }

    private func close(_ window: UIWindow) {
        window.isHidden = true
        window.rootViewController = nil
    }

    private func accessibleElements(in root: NSObject) -> [NSObject] {
        var found: [NSObject] = []
        func walk(_ object: NSObject) {
            if object.isAccessibilityElement {
                found.append(object)
                return
            }
            if let elements = object.accessibilityElements {
                elements.compactMap { $0 as? NSObject }.forEach(walk)
            }
            (object as? UIView)?.subviews.forEach(walk)
        }
        walk(root)
        return found
    }

    /// The labels a view gives VoiceOver, once one holding `text` shows.
    private func labels(of view: some View, showing text: String) throws -> [String] {
        Self.setAccessibilityAutomation(true)
        defer { Self.setAccessibilityAutomation(false) }
        let window = try showSynchronously(view)
        defer { close(window) }
        _ = runMainLoop(until: { accessibleElements(in: window).contains { $0.accessibilityLabel?.contains(text) == true } }, timeout: 2)
        return accessibleElements(in: window).compactMap(\.accessibilityLabel)
    }

    private func runMainLoop(until condition: () -> Bool, timeout: TimeInterval = 5) -> Bool {
        let deadline = Date().addingTimeInterval(timeout)
        while !condition(), Date() < deadline {
            RunLoop.main.run(until: Date().addingTimeInterval(0.01))
        }
        return condition()
    }
}

/// A recording that has just ended: what was said goes to the computer, and
/// its text lands in the draft, the way `ComposerVoiceInputController` ends one.
@MainActor
private final class HomeMachineDictation: AidenComposerVoiceCapture {
    var isListening = false
    var isBusy = false
    var errorMessage: String?
    var audioLevels: [Float] = []
    private(set) var failure: Error?

    func toggle(
        currentDraft: String,
        updateDraft: @escaping (String) -> Void,
        macTranscriber: @escaping (Data) async throws -> String
    ) async {
        do { updateDraft(currentDraft + (try await macTranscriber(Data([0, 0])))) } catch { failure = error }
    }

    func cancelDiscardingRecording() {}

    func testANewChatStartMovesEachStateOneWay() {
        typealias Machine = AidenNewWorkStartMachine
        func machine(after events: Machine.Event...) -> Machine {
            var machine = Machine()
            for event in events { _ = machine.handle(event) }
            return machine
        }
        let idle = machine(), creating = machine(after: .began(.creatingWorkspace))
        let scratch = machine(after: .began(.preparingScratch)), opening = machine(after: .began(.openingChat))
        let waiting = machine(after: .began(.creatingWorkspace), .computerNotReady)
        func handle(_ event: Machine.Event, in from: Machine) -> (machine: Machine, effects: [Machine.Effect]) {
            var machine = from
            let effects = machine.handle(event)
            return (machine, effects)
        }
        XCTAssertEqual(handle(.began(.openingChat), in: idle).effects, [.carryOut])

        let moves: [(Machine, Machine.Event, Machine.State)] = [
            (idle, .began(.creatingWorkspace), .working(.creatingWorkspace)),
            (creating, .computerNotReady, .waiting(.creatingWorkspace)),
            (scratch, .computerNotReady, .waiting(.preparingScratch)),
            (opening, .computerNotReady, .waiting(.openingChat)),
            (waiting, .waitEnded, .working(.creatingWorkspace)),
            (creating, .workspaceMade, .working(.openingChat)),
            (scratch, .workspaceMade, .working(.openingChat)),
            (creating, .ended, .idle),
            (opening, .ended, .idle),
            (waiting, .ended, .idle),
        ]
        for (from, event, state) in moves {
            XCTAssertEqual(handle(event, in: from).machine.state, state, "\(event) in \(from.state)")
        }

        _ = AidenMachineTrace.take(from: Machine.self)
        let refused: [(Machine, [Machine.Event])] = [
            (idle, [.computerNotReady, .waitEnded, .workspaceMade, .ended]),
            (creating, [.began(.openingChat), .waitEnded]),
            (opening, [.began(.openingChat), .waitEnded, .workspaceMade]),
            (waiting, [.began(.openingChat), .computerNotReady, .workspaceMade]),
        ]
        for (from, events) in refused {
            for event in events {
                let (machine, effects) = handle(event, in: from)
                XCTAssertEqual(effects, [], "\(event) in \(from.state)")
                XCTAssertEqual(machine, from)
                XCTAssertEqual(AidenMachineTrace.take(from: Machine.self).count, 1, "\(event) in \(from.state)")
            }
        }
    }
}

#endif
