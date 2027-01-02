import SwiftUI

// MARK: Work on a picked machine

extension AidenRemoteCoordinator {
    /// Makes a chat on the target. The default stays where it is. Nil when the
    /// machine refused, left, or revoked this phone while it was asked, with the
    /// reason in `presentedError`.
    func createChat(
        on target: AidenNewWorkTarget,
        in workspace: AidenWorkspace
    ) async throws -> (chat: AidenChat, id: AidenHostObjectID)? {
        guard let connection = hosts.connection(for: target.instanceId) else {
            presentedError = AidenNewWorkMachine.noLongerPaired
            return nil
        }
        if let refusal = AidenNewWorkKind.chat.refusal(on: connection.installation) {
            presentedError = refusal.message(
                machine: machineName(of: target.instanceId) ?? connection.installation.name,
                canPickAnother: AidenNewWorkPicker(coordinator: self, kind: .chat).canPick(otherThan: target.instanceId)
            )
            return nil
        }
        let owner = try ownerContext(for: target.instanceId)
        let chat: AidenChat
        do {
            chat = try await remoteClient(for: owner)
                .createChat(workspaceId: workspace.id, noWorkspace: workspace.noWorkspace)
        } catch {
            if await handleCredentialRevocation(error, context: owner) { return nil }
            throw error
        }
        guard isLive(owner) else { return nil }
        guard !chat.isBotChat else {
            presentedError = String(localized: "Aiden returned a conversation that is unavailable in Workspaces.")
            return nil
        }
        // A chat without a workspace can land in a fresh hidden workspace the phone hasn't listed yet.
        if chat.workspaceId != workspace.id, !connection.workspaces.contains(where: { $0.id == chat.workspaceId }) {
            await refreshWorkspaces(on: target)
            guard isLive(owner) else { return nil }
            guard connection.workspaces.contains(where: { $0.id == chat.workspaceId }) else {
                presentedError = AidenNoWorkspace.startedButUnlistedMessage
                return nil
            }
        }
        return (chat, AidenHostObjectID(instanceId: owner.instanceId, deviceId: owner.deviceId, objectId: chat.id))
    }

    /// Nil when the machine revoked this phone while it was asked.
    func createWorkspace(_ create: AidenWorkspaceCreate, on target: AidenNewWorkTarget) async throws -> AidenWorkspace? {
        let owner = try ownerContext(for: target.instanceId)
        do {
            let workspace = try await remoteClient(for: owner).createWorkspace(create)
            await refreshWorkspaces(on: target)
            return workspace
        } catch {
            if await handleCredentialRevocation(error, context: owner) { return nil }
            throw error
        }
    }

    /// The workspace back with `permission`, or this phone's default when
    /// it's nil, or as it was when the machine wouldn't take it.
    fileprivate func applyDefaultPermission(
        to workspace: AidenWorkspace,
        on target: AidenNewWorkTarget,
        permission chosen: AidenWorkspacePermission? = nil
    ) async -> AidenWorkspaceDefaultApplication {
        let permission = chosen ?? AidenNewWorkChatFlow.storedDefaultPermission
        return await .applying(permission, to: workspace) { permission in
            guard let owner = try? ownerContext(for: target.instanceId) else { return nil }
            return try? await remoteClient(for: owner).updateWorkspace(
                id: workspace.id,
                revision: workspace.revision,
                patch: AidenWorkspacePatch(permission: permission)
            )
        }
    }

    /// The chat or workspace already exists, so a failed read here changes nothing
    /// for the caller.
    func refreshWorkspaces(on target: AidenNewWorkTarget) async {
        guard let owner = try? ownerContext(for: target.instanceId),
              let connection = hosts.connection(for: target.instanceId) else { return }
        do {
            let listed = try await remoteClient(for: owner).workspaces()
            guard isLive(owner) else { return }
            connection.applyWorkspaceSnapshot(listed)
        } catch {
            _ = await handleCredentialRevocation(error, context: owner)
        }
    }
}

/// Which step the New chat button's start is on. One runs at a time, and only
/// the caller whose `began` was let through reports on it.
struct AidenNewWorkStartMachine: Equatable, Sendable {
    enum Step: Equatable, Sendable {
        case creatingWorkspace
        case preparingScratch
        case openingChat
    }

    enum State: Equatable, Sendable {
        case idle
        case working(Step)
        /// Held until the computer is connected, then on with the step.
        case waiting(Step)
    }

    enum Event: Equatable, Sendable {
        case began(Step)
        case computerNotReady
        /// It's connected, or it isn't going to be.
        case waitEnded
        case workspaceMade
        case ended
    }

    enum Effect: Equatable, Sendable {
        /// The start is the caller's to carry out.
        case carryOut
    }

    private(set) var state: State = .idle

    mutating func handle(_ event: Event) -> [Effect] {
        switch (state, event) {
        case (.idle, .began(let step)):
            state = .working(step)
            return [.carryOut]
        case (.working(let step), .computerNotReady):
            state = .waiting(step)
        case (.waiting(let step), .waitEnded):
            state = .working(step)
        case (.working(.creatingWorkspace), .workspaceMade), (.working(.preparingScratch), .workspaceMade):
            state = .working(.openingChat)
        case (.working, .ended), (.waiting, .ended):
            state = .idle
        case (.idle, .computerNotReady), (.idle, .waitEnded), (.idle, .workspaceMade), (.idle, .ended),
             (.working, .began), (.working, .waitEnded), (.working(.openingChat), .workspaceMade),
             (.waiting, .began), (.waiting, .computerNotReady), (.waiting, .workspaceMade):
            AidenMachineTrace.refused(event, in: state, by: Self.self)
        }
        return []
    }
}

/// Starts a chat from a compose button, on the picked machine: choose where it
/// runs, wait for the machine if it's still connecting, then hand the chat over.
@MainActor
@Observable
final class AidenNewWorkChatFlow {
    private(set) var isCreating = false
    private(set) var status = ""
    /// The New chat sheet, opened from the dock's recents. The compose
    /// buttons present their own.
    var isShowingNewChat = false
    /// The dock's New workspace chat: the sheet starts on a workspace
    /// instead of Just chat.
    var newChatStartsInWorkspace = false

    let picker: AidenNewWorkPicker
    let hapticScope = UUID()

    @ObservationIgnored private var starting = AidenNewWorkStartMachine()
    @ObservationIgnored private let coordinator: AidenRemoteCoordinator
    @ObservationIgnored private let readinessWait: Duration
    /// The new chat, its id, and the message it sends as soon as it opens
    /// (Home's Send), if any.
    @ObservationIgnored private let onCreated: @MainActor (AidenChat, AidenHostObjectID, AidenLaunchSend?) -> Void
    @ObservationIgnored private var latestReceipt: (id: AidenHostObjectID, chat: AidenChat)?
    @ObservationIgnored private let draftStore: AidenChatDraftStore
    @ObservationIgnored private let modelPreferences: AidenModelPreferenceStore
    /// Home's own machine choice: its chip, apart from the New chat button's,
    /// so opening one never moves the other.
    let homePicker: AidenNewWorkPicker
    /// What the New chat sheet's composer holds, kept here so closing the
    /// sheet never loses it.
    @ObservationIgnored private(set) lazy var sheetComposer = AidenNewChatComposerModel(use: .sheet, store: draftStore)
    /// Takes the person to a chat the sheet made. Set by the shell.
    @ObservationIgnored var openChat: @MainActor (AidenHostObjectID) -> Void = { _ in }

    init(
        coordinator: AidenRemoteCoordinator,
        preferences: AidenMachinePreferencesStore? = nil,
        readinessWait: Duration = .seconds(30),
        draftStore: AidenChatDraftStore = .shared,
        modelPreferences: AidenModelPreferenceStore = .shared,
        onCreated: @escaping @MainActor (AidenChat, AidenHostObjectID, AidenLaunchSend?) -> Void
    ) {
        self.coordinator = coordinator
        self.draftStore = draftStore
        self.modelPreferences = modelPreferences
        picker = AidenNewWorkPicker(coordinator: coordinator, kind: .chat, preferences: preferences)
        homePicker = AidenNewWorkPicker(coordinator: coordinator, kind: .chat, preferences: preferences)
        self.readinessWait = readinessWait
        self.onCreated = onCreated
    }

    private var connection: AidenHostConnection? {
        picker.target.flatMap { coordinator.hosts.connection(for: $0.instanceId) }
    }

    /// Compose opens with any machine paired, so a machine that can't take the
    /// chat can say why (R15) and an offline default doesn't lock out the others.
    /// Each entry point asks for itself: the Workspaces tab's compose counts the
    /// machines the Inbox hides (`offeringHidden`), the Inbox's doesn't. Neither
    /// depends on which compose was opened last.
    func isUnavailable(offeringHidden: Bool = false) -> Bool {
        isCreating || picker.machines(includingHidden: offeringHidden).isEmpty
    }

    var canStart: Bool { !isCreating && picker.canStart }

    /// What Existing Workspace offers on the picked machine.
    var existingWorkspaces: [AidenWorkspace] {
        homeFolders(on: picker.target?.instanceId)
    }

    /// What a new-chat composer offers on a machine. `pinned` is the folder
    /// it's on, kept among the recents.
    func newChatChoices(on instanceId: String?, keeping pinned: String? = nil) -> AidenNewChatChoices {
        AidenNewChatChoices(
            listed: instanceId.flatMap { coordinator.hosts.connection(for: $0) }?.workspaces ?? [],
            existing: homeFolders(on: instanceId),
            pinned: pinned
        )
    }

    func isConnected(_ instanceId: String?) -> Bool { connectedMachine(instanceId) != nil }

    /// The machine, while it is connected.
    func connectedMachine(_ instanceId: String?) -> String? {
        instanceId.flatMap { coordinator.hosts.connection(for: $0)?.connectionState == .connected ? $0 : nil }
    }

    /// The model a composer's next chat starts on.
    func newChatAgent() -> AidenNewChatAgent {
        AidenNewChatAgent(coordinator: coordinator, preferences: modelPreferences)
    }

    /// The permission this phone gives a new workspace (Settings → Defaults).
    static var storedDefaultPermission: AidenWorkspacePermission {
        UserDefaults.standard.string(forKey: AidenWorkspaceDefaultApplication.permissionKey)
            .flatMap(AidenWorkspacePermission.init(rawValue:)) ?? .ask
    }

    var choices: [AidenNewAgentChoice] {
        AidenNewAgentChoice.available(noWorkspace: AidenNoWorkspace.home(in: connection?.workspaces ?? []) != nil)
    }

    /// The chat the flow just made, so its route opens without asking the machine.
    func receipt(for id: AidenHostObjectID) -> AidenChat? {
        latestReceipt?.id == id ? latestReceipt?.chat : nil
    }

    /// The chat's screen closed, so whatever opens it next asks the machine.
    func forgetReceipt(_ id: AidenHostObjectID) {
        if latestReceipt?.id == id { latestReceipt = nil }
    }

    /// The New chat sheet's Start chat. `permission` is what a new or scratch
    /// workspace starts with; nil keeps this phone's default.
    func start(
        _ destination: AidenNewChatDestination,
        workspaceName: String = "",
        permission: AidenWorkspacePermission? = nil
    ) async {
        // The sheet has closed by now, so a start that can't go ahead says why.
        guard picker.target != nil else {
            refuseStart(AidenNewWorkMachine.noLongerPaired)
            return
        }
        switch destination {
        case .justChat:
            guard let home = AidenNoWorkspace.home(in: connection?.workspaces ?? []) else {
                refuseStart(String(localized: "This computer can’t start a chat outside a workspace right now. Choose a workspace."))
                return
            }
            await create(in: home)
        case .workspace(let id):
            guard let workspace = existingWorkspaces.first(where: { $0.id == id }) else {
                refuseStart(String(localized: "That workspace isn’t on this computer any more. Choose another."))
                return
            }
            await create(in: workspace)
        case .newWorkspace:
            let name = workspaceName.trimmingCharacters(in: .whitespacesAndNewlines)
            guard !name.isEmpty else { return }
            await create(workspace: .folderless(name: name), step: .creatingWorkspace, permission: permission)
        case .scratch:
            await create(workspace: .scratch, step: .preparingScratch, permission: permission)
        }
    }

    /// Takes over saying what the app was about to.
    func takeReason() -> String? {
        defer { coordinator.presentedError = nil }
        return coordinator.presentedError
    }

    func refuseStart(_ message: String) {
        coordinator.presentedError = message
        coordinator.haptics.play(.error, scope: hapticScope)
    }

    func create(in workspace: AidenWorkspace) async {
        guard let target = picker.target, tell(.began(.openingChat)) == [.carryOut] else { return }
        defer { tell(.ended) }
        await createChat(in: workspace, on: target, feedback: .success)
    }

    func create(inNewWorkspaceNamed name: String) async {
        guard !name.isEmpty else { return }
        await create(workspace: .folderless(name: name), step: .creatingWorkspace)
    }

    private func create(
        workspace create: AidenWorkspaceCreate,
        step: AidenNewWorkStartMachine.Step,
        permission: AidenWorkspacePermission? = nil
    ) async {
        guard let target = picker.target, tell(.began(step)) == [.carryOut] else { return }
        defer { tell(.ended) }
        guard await awaitReady(target) else {
            reportUnavailable(target)
            return
        }
        do {
            guard let created = try await coordinator.createWorkspace(create, on: target) else { return }
            let application = await coordinator.applyDefaultPermission(to: created, on: target, permission: permission)
            tell(.workspaceMade)
            await createChat(in: application.workspace, on: target, feedback: application.feedback)
        } catch let error where aidenIsCancellation(error) {
            return
        } catch {
            report(error)
        }
    }

    @discardableResult
    private func tell(_ event: AidenNewWorkStartMachine.Event) -> [AidenNewWorkStartMachine.Effect] {
        let effects = starting.handle(event)
        let isCreating = starting.state != .idle
        let status = switch starting.state {
        case .idle: ""
        case .working(.creatingWorkspace): String(localized: "Creating workspace…")
        case .working(.preparingScratch): String(localized: "Preparing scratch workspace…")
        case .working(.openingChat): String(localized: "Opening chat…")
        case .waiting: String(localized: "Waiting for your computer…")
        }
        if isCreating != self.isCreating { self.isCreating = isCreating }
        if status != self.status { self.status = status }
        return effects
    }

    /// Holds a compose tapped before the machine is ready, then lets it continue.
    /// False when the machine goes offline, or the wait runs out.
    /// `showsStatus` is false for Home's Send, which says where it is itself
    /// and must not touch the New chat button's status.
    private func awaitReady(_ target: AidenNewWorkTarget, showsStatus: Bool = true) async -> Bool {
        func state() -> AidenRemoteConnectionState? {
            coordinator.hosts.connection(for: target.instanceId)?.connectionState
        }
        if state() == .connected { return true }
        if showsStatus { tell(.computerNotReady) }
        defer { if showsStatus { tell(.waitEnded) } }
        let deadline = ContinuousClock.now + readinessWait
        while ContinuousClock.now < deadline, !Task.isCancelled {
            switch state() {
            case .connected: return true
            case .connecting: break
            case .offline, .needsPairing, nil: return false
            }
            try? await Task.sleep(for: .milliseconds(200))
        }
        return false
    }

    private func reportUnavailable(_ target: AidenNewWorkTarget) {
        coordinator.presentedError = unavailableMessage(target)
        coordinator.haptics.play(.error, scope: hapticScope)
    }

    private func unavailableMessage(_ target: AidenNewWorkTarget) -> String {
        let name = picker.machines.first { $0.id == target.instanceId }?.name
        return name.map { String(localized: "\($0) isn’t reachable right now. Try again once it’s connected.") }
            ?? AidenNewWorkMachine.noLongerPaired
    }

    private func report(_ error: Error) {
        coordinator.presentedError = error.localizedDescription
        coordinator.haptics.play(.error, scope: hapticScope)
    }

    private func createChat(in workspace: AidenWorkspace, on target: AidenNewWorkTarget, feedback: AidenHapticEvent) async {
        guard await awaitReady(target) else {
            reportUnavailable(target)
            return
        }
        do {
            guard let created = try await coordinator.createChat(on: target, in: workspace) else { return }
            latestReceipt = (created.id, created.chat)
            onCreated(created.chat, created.id, nil)
            coordinator.haptics.play(
                feedback,
                scope: hapticScope,
                dedupeKey: "new-agent:\(workspace.id):\(created.chat.id):\(created.chat.revision)"
            )
        } catch let error where aidenIsCancellation(error) {
            return
        } catch {
            // A mutation is never retried after an uncertain result.
            report(error)
            await coordinator.refreshWorkspaces(on: target)
        }
    }

    /// The folders Home's composer offers on a machine: its listed, unarchived
    /// workspaces, without the hidden records behind Just chat.
    func homeFolders(on instanceId: String?) -> [AidenWorkspace] {
        guard let instanceId, let connection = coordinator.hosts.connection(for: instanceId) else { return [] }
        return AidenNoWorkspace.choices(AidenNoWorkspace.unarchived(
            connection.workspaces,
            archivedIDs: coordinator.workspaceArchiveStore.archivedWorkspaceIDs(for: instanceId)
        ))
    }

    /// Fresh folders for Home's "Where it runs" sheet.
    func refreshHomeFolders(on instanceId: String) async {
        await coordinator.refreshWorkspaces(on: AidenNewWorkTarget(instanceId: instanceId))
    }

    /// Whether Home's composer can start its chat in a new worktree of the
    /// folder. The Mac still refuses a folder that isn't a repository with
    /// commits, in the chat, with its own reason.
    func homeOffersNewWorktree(in workspaceId: String?, on instanceId: String?) -> Bool {
        guard let workspaceId, let instanceId,
              let connection = coordinator.hosts.connection(for: instanceId),
              let workspace = homeFolders(on: instanceId).first(where: { $0.id == workspaceId }) else { return false }
        return AidenNewWorktreeAvailability.isOffered(in: workspace, server: connection.server)
    }

    /// Lists registered Git worktrees (including the main checkout) for a
    /// workspace when the computer offers `git:read`. Returns nil if
    /// unavailable or on failure so callers fall back to locally known folders.
    func homeGitWorktrees(for workspaceId: String, on instanceId: String) async -> [AidenGitWorktree]? {
        guard let connection = coordinator.hosts.connection(for: instanceId),
              connection.server?.capabilities.contains(.gitRead) == true,
              let owner = try? coordinator.ownerContext(for: instanceId),
              let client = try? coordinator.remoteClient(for: owner) else {
            return nil
        }
        guard let result = try? await client.gitWorktrees(workspaceId: workspaceId),
              case .worktrees(let list)? = result.result else {
            return nil
        }
        return list.worktrees
    }

    /// A new-chat composer's Send: a chat on `target` that sends `launch` as
    /// soon as it opens, in the folder `workspaceId` names, in a workspace made
    /// for it, or a Just chat when both are nil. `onWorkspaceMade` hears of
    /// that workspace at once, so trying again never makes a second one.
    /// Each call carries its own prompt to its own chat, so a second Send while
    /// the first is still on its way never reaches the first's chat, and
    /// nothing here gates the New chat button (`isCreating`).
    func startChat(
        sending launch: AidenLaunchSend,
        on target: AidenNewWorkTarget,
        in workspaceId: String? = nil,
        makingWorkspace newWorkspace: AidenNewWorkspaceChoice? = nil,
        onWorkspaceMade: (String) -> Void = { _ in }
    ) async -> AidenHomeSendOutcome {
        guard await awaitReady(target, showsStatus: false) else {
            return .failed(unavailableMessage(target))
        }
        // Unpairing mid-send must not open a chat on a machine that's gone.
        guard let owner = try? coordinator.ownerContext(for: target.instanceId) else {
            return .failed(AidenNewWorkMachine.noLongerPaired)
        }
        let workspace: AidenWorkspace
        if let newWorkspace {
            do {
                guard let made = try await makeWorkspace(newWorkspace, on: target) else { return .failed(nil) }
                onWorkspaceMade(made.workspace.id)
                // Nothing is sent into a workspace with another permission
                // than the one chosen.
                guard made.feedback == .success else {
                    return .failed(String(localized: "The new workspace was made, but its permission couldn’t be set. Check it before you send again."))
                }
                workspace = made.workspace
            } catch let error where aidenIsCancellation(error) {
                return .failed(nil)
            } catch {
                return .failed(error.localizedDescription)
            }
        } else if let workspaceId {
            func folder() -> AidenWorkspace? { homeFolders(on: target.instanceId).first { $0.id == workspaceId } }
            if folder() == nil { await coordinator.refreshWorkspaces(on: target) }
            guard let found = folder() else {
                return .failed(String(localized: "That folder isn’t on this computer any more. Choose another, or Just chat."))
            }
            workspace = found
        } else {
            func home() -> AidenWorkspace? {
                AidenNoWorkspace.home(in: coordinator.hosts.connection(for: target.instanceId)?.workspaces ?? [])
            }
            if home() == nil { await coordinator.refreshWorkspaces(on: target) }
            // A host without the Chats home can't take a Just chat (spec A5).
            guard let found = home() else { return .needsChoice }
            workspace = found
        }
        var launch = launch
        launch.inNewWorktree = launch.inNewWorktree && homeOffersNewWorktree(in: workspaceId, on: target.instanceId)
        do {
            guard let created = try await coordinator.createChat(on: target, in: workspace) else {
                // The coordinator has already said why.
                return .failed(nil)
            }
            latestReceipt = (created.id, created.chat)
            // Also the chat's draft, so a launch that ends before it sends
            // leaves the words in the chat rather than nowhere.
            _ = await seedComposer(launch.prompt, for: created.id)
            guard coordinator.isLive(owner) else { return .failed(AidenNewWorkMachine.noLongerPaired) }
            onCreated(created.chat, created.id, launch)
            return .started(created.id)
        } catch let error where aidenIsCancellation(error) {
            return .failed(nil)
        } catch {
            // A mutation is never retried after an uncertain result.
            await coordinator.refreshWorkspaces(on: target)
            return .failed(error.localizedDescription)
        }
    }

    private func makeWorkspace(_ choice: AidenNewWorkspaceChoice, on target: AidenNewWorkTarget) async throws -> AidenWorkspaceDefaultApplication? {
        let create: AidenWorkspaceCreate = switch choice.kind {
        case .named(let name): .folderless(name: name)
        case .scratch: .scratch
        }
        guard let made = try await coordinator.createWorkspace(create, on: target) else { return nil }
        return await coordinator.applyDefaultPermission(to: made, on: target, permission: choice.permission)
    }

    /// Creates a new no-workspace ("Just chat") chat on `target` and prefills
    /// its composer draft with `draft` without auto-sending. Used by Scheduled
    /// Tasks' "Ask Aiden" path so the person can describe or adjust their task
    /// before sending.
    func startDraftChat(
        _ draft: String,
        on target: AidenNewWorkTarget
    ) async -> AidenHomeSendOutcome {
        guard await awaitReady(target, showsStatus: false) else {
            return .failed(unavailableMessage(target))
        }
        func chatRefusalMessage(for installation: AidenInstallation) -> String? {
            guard let refusal = AidenNewWorkKind.chat.refusal(on: installation) else { return nil }
            return refusal.message(
                machine: coordinator.machineName(of: target.instanceId) ?? installation.name,
                canPickAnother: AidenNewWorkPicker(coordinator: coordinator, kind: .chat)
                    .canPick(otherThan: target.instanceId)
            )
        }
        guard let owner = try? coordinator.ownerContext(for: target.instanceId),
              let connection = coordinator.hosts.connection(for: target.instanceId) else {
            return .failed(AidenNewWorkMachine.noLongerPaired)
        }
        if let message = chatRefusalMessage(for: connection.installation) {
            return .failed(message)
        }
        func home() -> AidenWorkspace? {
            AidenNoWorkspace.home(in: coordinator.hosts.connection(for: target.instanceId)?.workspaces ?? [])
        }
        if home() == nil {
            await coordinator.refreshWorkspaces(on: target)
            guard coordinator.isLive(owner),
                  let refreshed = coordinator.hosts.connection(for: target.instanceId) else {
                return .failed(AidenNewWorkMachine.noLongerPaired)
            }
            if let message = chatRefusalMessage(for: refreshed.installation) {
                return .failed(message)
            }
        }
        guard let workspace = home() else { return .needsChoice }
        do {
            guard let created = try await coordinator.createChat(on: target, in: workspace) else {
                return .failed(nil)
            }
            guard !Task.isCancelled else { return .failed(nil) }
            let saved = await seedComposer(draft, for: created.id)
            guard !Task.isCancelled else { return .failed(nil) }
            guard coordinator.isLive(owner) else { return .failed(AidenNewWorkMachine.noLongerPaired) }
            guard saved else {
                return .failed(String(localized: "Couldn’t prepare the starter prompt for that chat."))
            }
            latestReceipt = (created.id, created.chat)
            coordinator.haptics.play(
                .success,
                scope: hapticScope,
                dedupeKey: "new-draft-chat:\(workspace.id):\(created.chat.id):\(created.chat.revision)"
            )
            return .started(created.id)
        } catch let error where aidenIsCancellation(error) {
            return .failed(nil)
        } catch {
            await coordinator.refreshWorkspaces(on: target)
            return .failed(error.localizedDescription)
        }
    }

    /// Saves the prompt as the new chat's draft, which its composer loads when
    /// it opens. Unpairing purges the store and bumps every session, so a save
    /// racing it is rejected; checked before and after.
    private func seedComposer(_ text: String, for id: AidenHostObjectID) async -> Bool {
        guard let context = try? coordinator.ownerContext(for: id.instanceId) else { return false }
        let session = await draftStore.beginSession(instanceId: id.instanceId, chatId: id.objectId)
        guard coordinator.isLive(context) else { return false }
        let saved = (try? await draftStore.save(text, session: session)) ?? false
        guard coordinator.isLive(context) else {
            await draftStore.remove(instanceId: id.instanceId, chatId: id.objectId)
            return false
        }
        return saved
    }
}

/// What a chat made by a composer's Send does as soon as it can: send `prompt`
/// and `files` on `model`, in a new worktree of its folder when
/// `inNewWorktree` is on.
struct AidenLaunchSend: Equatable {
    var prompt: String
    var files: [AidenNewChatFile] = []
    /// Nil leaves the chat to start on the model it would anyway.
    var model: AidenChatModelSelection?
    var inNewWorktree = false

    var isEmpty: Bool { files.isEmpty && prompt.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty }
}

/// The compose button, in the Inbox and on the Workspaces tab. It opens on the
/// default machine each time, or on `preferredMachine` when the page it's on is
/// showing just that one. `offersHiddenMachines` is the Workspaces tab's: Hide is
/// the Inbox's, so there the picker offers hidden machines too.
struct AidenNewWorkComposeButton: View {
    let flow: AidenNewWorkChatFlow
    var preferredMachine: String? = nil
    var offersHiddenMachines = false

    @State private var isShowingChoices = false

    var body: some View {
        Button {
            flow.picker.startOver(preferring: preferredMachine, offeringHidden: offersHiddenMachines)
            isShowingChoices = true
        } label: {
            Label("New chat", systemImage: "square.and.pencil")
        }
        .disabled(flow.isUnavailable(offeringHidden: offersHiddenMachines))
        .accessibilityHint("Choose where the new chat runs.")
        .sheet(isPresented: $isShowingChoices) {
            AidenNewChatSheet(flow: flow)
        }
    }
}

private struct AidenNewWorkPresentation: ViewModifier {
    @Bindable var flow: AidenNewWorkChatFlow
    let coordinator: AidenRemoteCoordinator
    /// Whether this host presents the flow now. The shell and the drawer both
    /// carry the flow; only one of them, the one on top, presents it.
    let isActive: Bool
    /// The shell owns the haptic scope; the drawer's copy comes and goes.
    let ownsHaptics: Bool

    @Environment(\.aidenPalette) private var palette

    private func whileActive(_ value: ReferenceWritableKeyPath<AidenNewWorkChatFlow, Bool>) -> Binding<Bool> {
        Binding(get: { isActive && flow[keyPath: value] }, set: { flow[keyPath: value] = $0 })
    }

    func body(content: Content) -> some View {
        content
            .overlay {
                if isActive {
                    if flow.isCreating {
                        HStack(spacing: AidenSpacing.s) {
                            ProgressView().controlSize(.small)
                            Text(flow.status)
                        }
                        .font(.callout.weight(.medium))
                        .padding(.horizontal, AidenSpacing.l)
                        .frame(height: 48)
                        .foregroundStyle(palette.foreground)
                        .glassEffect(.regular, in: .capsule)
                        .accessibilityElement(children: .combine)
                    }
                }
            }
            .sheet(isPresented: whileActive(\.isShowingNewChat)) {
                AidenNewChatSheet(flow: flow, startsInWorkspace: flow.newChatStartsInWorkspace)
            }
            .onAppear { if ownsHaptics { coordinator.haptics.activate(scope: flow.hapticScope) } }
            .onDisappear { if ownsHaptics { coordinator.haptics.deactivate(scope: flow.hapticScope) } }
    }
}

extension View {
    /// What a compose button opens, wherever in the shell it was tapped.
    func aidenNewWorkPresentation(
        _ flow: AidenNewWorkChatFlow,
        coordinator: AidenRemoteCoordinator,
        isActive: Bool = true,
        ownsHaptics: Bool = true
    ) -> some View {
        modifier(AidenNewWorkPresentation(flow: flow, coordinator: coordinator, isActive: isActive, ownsHaptics: ownsHaptics))
    }
}

/// What Home's Send became.
enum AidenHomeSendOutcome: Equatable {
    case started(AidenHostObjectID)
    /// The machine has no Chats home, so the person chooses where it runs.
    case needsChoice
    /// Nothing was made. The message says why, unless the app already did.
    case failed(String?)
}
