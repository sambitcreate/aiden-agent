import SwiftUI

/// Where a composer's Send can take the person once its chat exists: only
/// while they are still at that composer, so a slow send never pulls them off
/// what they moved on to.
struct AidenNewChatSendPlace {
    /// True while the composer's own screen is up.
    var isOnHome: @MainActor () -> Bool
    var open: @MainActor (AidenHostObjectID) -> Void

    static let stays = AidenNewChatSendPlace(isOnHome: { false }, open: { _ in })
}

/// What a new-chat composer holds, kept by the shell so the words survive the
/// layout rebuilding (a Duo folding or unfolding) and, saved on this device
/// like a chat's draft, a relaunch. Home has one and the New chat sheet another.
///
/// Send starts a chat at once: the words and files leave the field, a chat is
/// made on the computer shown, and the chat sends them as soon as it can.
/// Nothing waits on the tap. Until the chat exists the words stay in the
/// saved draft, so a relaunch mid-send finds them back in the field. If no
/// chat can be made, the words, files and choices come back together, ahead
/// of anything added since, with the reason beside them.
@MainActor
@Observable
final class AidenNewChatComposerModel {
    enum Use { case home, sheet }

    /// Where the draft is kept: a reserved place no paired machine or chat
    /// can name.
    static let draftInstanceId = "aiden.home"
    static let draftChatId = "composer"
    static let sheetDraftChatId = "sheet"
    static let lastMachineKey = "aiden.home.lastMachine"
    /// The folder Home's composer last chose on each machine, by machine id.
    static let foldersKey = "aiden.home.folders"

    /// Where the app keeps Home's choices. A demo run keeps its own, so its
    /// picks never reach the person's real ones or the next run.
    static var appDefaults: UserDefaults {
#if DEBUG
        if AidenDemoScenario.requested(in: ProcessInfo.processInfo.arguments) != nil {
            return AidenDemoHosts.isolatedDefaults()
        }
#endif
        return .standard
    }

    let use: Use
    let session: AidenComposerSession
    let files = AidenNewChatFiles()
    let worktrees = AidenNewChatWorktrees()
    /// The model the chat starts on, once a composer shows this.
    private(set) var agent: AidenNewChatAgent?
    /// A workspace the next Send makes for its chat.
    private(set) var newWorkspace: AidenNewWorkspaceChoice?
    /// How many Sends have come back, for the error haptic.
    private(set) var givenBack = 0
    /// "Starting a chat on Studio…" while sends are on their way.
    private(set) var status: String?
    /// Why the last Send made no chat, or that it made one the person can
    /// open, until they type or send again.
    private(set) var notice: String?
    /// A chat a Send made while the person was elsewhere: the notice opens it.
    private(set) var readyChat: AidenHostObjectID?
    /// Where a finished Send may take the person. Set by the shell.
    var place: AidenNewChatSendPlace = .stays
    /// The folder chosen on each machine, by machine id; a machine missing
    /// here starts a Just chat. Home's are kept on this device.
    private(set) var folders: [String: String] = [:]
    /// The next Send's chat starts in a new worktree of its folder. Off again
    /// once a Send takes it, since each worktree is its own.
    private(set) var startsInNewWorktree = false

    /// Workspaces made for Sends still on their way, so one that fails later
    /// is tried again in the same workspace.
    @ObservationIgnored private var madeWorkspaces: [UUID: String] = [:]
    @ObservationIgnored private let store: AidenChatDraftStore
    @ObservationIgnored private let defaults: UserDefaults
    @ObservationIgnored private let saveDelay: Duration
    @ObservationIgnored private var storeSession: AidenChatDraftStore.Session?
    @ObservationIgnored private var restoring: Task<Void, Never>?
    @ObservationIgnored private var saving = AidenTaskSlot<UInt64>()
    @ObservationIgnored private var lastSave: UInt64 = 0
    @ObservationIgnored private var sending = AidenNewChatSendMachine()
    @ObservationIgnored private var drafting = AidenNewChatDraftMachine()
    @ObservationIgnored private var aiming = AidenNewChatAimMachine()

    init(
        use: Use = .home,
        store: AidenChatDraftStore = .shared,
        defaults: UserDefaults? = nil,
        saveDelay: Duration = .milliseconds(250),
        voice: (any AidenComposerVoiceCapture)? = nil
    ) {
        self.use = use
        session = AidenComposerSession(voice: voice)
        let defaults = defaults ?? Self.appDefaults
        self.store = store
        self.defaults = defaults
        self.saveDelay = saveDelay
        if use == .home { folders = defaults.dictionary(forKey: Self.foldersKey) as? [String: String] ?? [:] }
        restoring = Task { [weak self] in await self?.restore() }
    }

    /// Something to send.
    var hasContent: Bool { session.hasContent || !files.ready.isEmpty }

    /// Whether a chat with no message can start here and lose nothing that's
    /// been chosen: a new worktree is made only by a first message.
    func canStartEmpty(on instanceId: String?, using flow: AidenNewWorkChatFlow) -> Bool {
        guard !hasContent, files.isEmpty, pendingSends == 0 else { return false }
        return !startsInNewWorktree
            || !flow.homeOffersNewWorktree(in: sendFolder(on: instanceId, using: flow)?.id, on: instanceId)
    }

    func picker(in flow: AidenNewWorkChatFlow) -> AidenNewWorkPicker {
        use == .home ? flow.homePicker : flow.picker
    }

    /// A composer is showing this.
    func prepare(using flow: AidenNewWorkChatFlow) {
        if agent == nil { agent = flow.newChatAgent() }
        if use == .sheet { settlePlace(using: flow) }
    }

    // MARK: Where it starts

    /// The New chat sheet opened. Unless a message is waiting in it, it starts
    /// from the usual place, or on the latest workspace.
    func begin(inWorkspace: Bool, using flow: AidenNewWorkChatFlow) {
        guard !hasContent, pendingSends == 0 else { return }
        tell(AidenNewChatSendMachine.Event.typed)
        folders = [:]
        newWorkspace = nil
        startsInNewWorktree = false
        if inWorkspace, let instanceId = flow.picker.target?.instanceId,
           let latest = flow.newChatChoices(on: instanceId).recents.first {
            choose(folder: latest.id, on: instanceId)
        }
        settlePlace(using: flow)
    }

    /// A computer with no place for a Just chat starts on its latest workspace.
    private func settlePlace(using flow: AidenNewWorkChatFlow) {
        guard let instanceId = flow.picker.target?.instanceId, newWorkspace == nil,
              sendFolder(on: instanceId, using: flow) == nil else { return }
        let choices = flow.newChatChoices(on: instanceId)
        if choices.home == nil, let latest = choices.recents.first { choose(folder: latest.id, on: instanceId) }
    }

    /// The folder chosen on the machine: nil for Just chat.
    func folder(on instanceId: String?) -> String? {
        instanceId.flatMap { folders[$0] }
    }

    /// Chooses where the machine's next chat starts: a folder's id, or nil
    /// for Just chat. Picking any checkout (including re-picking the current
    /// main folder) clears "New worktree".
    func choose(folder workspaceId: String?, on instanceId: String) {
        newWorkspace = nil
        startsInNewWorktree = false
        guard folders[instanceId] != workspaceId else { return }
        folders[instanceId] = workspaceId
        if use == .home { defaults.set(folders, forKey: Self.foldersKey) }
    }

    /// The next chat's first message makes a worktree of the folder.
    func chooseNewWorktree(of workspaceId: String?, on instanceId: String) {
        choose(folder: workspaceId, on: instanceId)
        startsInNewWorktree = true
    }

    /// The next Send makes a workspace for its chat.
    func makeWorkspace(_ kind: AidenNewWorkspaceChoice.Kind, permission: AidenWorkspacePermission) {
        startsInNewWorktree = false
        newWorkspace = AidenNewWorkspaceChoice(kind: kind, permission: permission)
    }

    /// The folder Send uses on the machine: the chosen one while the machine
    /// still lists it, otherwise Just chat.
    func sendFolder(on instanceId: String?, using flow: AidenNewWorkChatFlow) -> AidenWorkspace? {
        guard newWorkspace == nil, let id = folder(on: instanceId) else { return nil }
        return flow.homeFolders(on: instanceId).first { $0.id == id }
    }

    /// What Aiden may do there, which the sheet shows before Send.
    func permission(on instanceId: String?, using flow: AidenNewWorkChatFlow) -> AidenWorkspacePermission? {
        if let newWorkspace { return newWorkspace.permission }
        return sendFolder(on: instanceId, using: flow)?.permission ?? flow.newChatChoices(on: instanceId).home?.permission
    }

    /// Finished once the saved draft, if any, is back in the field.
    func restored() async { await restoring?.value }

    /// Finished once the latest edit is saved.
    func saved() async { await saving.task?.value }

    /// The machine Home last started a chat on.
    var lastMachine: String? { defaults.string(forKey: Self.lastMachineKey) }

    /// How many sends are still on their way.
    var pendingSends: Int { sending.inFlight.count }

    /// What the saved draft holds: the words of sends still on their way,
    /// which stay until their chat exists, then the field.
    private var durableText: String {
        sending.inFlight.reversed().reduce(session.text) { Self.returning($1.prompt, to: $0) }
    }

    /// The field with a message's words back in it, ahead of what's there.
    private static func returning(_ prompt: String, to current: String) -> String {
        prompt.isEmpty ? current : AidenDraftSendReconciliation.failedDraft(submitted: prompt, current: current)
    }

    private func restore() async {
        let session = await store.beginSession(instanceId: Self.draftInstanceId, chatId: use == .home ? Self.draftChatId : Self.sheetDraftChatId)
        storeSession = session
        let saved = await store.load(session: session)
        tell(.readBack(saved: saved, fieldIsEmpty: self.session.text.isEmpty))
    }

    /// The field changed. The person typing clears the notice; either way
    /// the draft is saved shortly.
    func textChanged() { tell(.fieldChanged(session.text)) }

    /// Puts text in the field on the model's own behalf.
    private func write(_ text: String) {
        let previous = session.text
        session.text = text
        tell(.wrote(text, over: previous))
    }

    private func tell(_ event: AidenNewChatDraftMachine.Event) {
        for effect in drafting.handle(event) {
            switch effect {
            case .fill(let text): write(text)
            case .save: scheduleSave()
            case .personTyped: if !session.text.isEmpty { tell(.typed) }
            }
        }
    }

    /// `immediately` skips the typing debounce: once a chat exists on the Mac
    /// its words must leave the saved draft at once, so a kill right after
    /// can't bring them back and start the same chat twice.
    private func scheduleSave(immediately: Bool = false) {
        let text = durableText
        let delay = immediately ? .zero : saveDelay
        lastSave += 1
        let token = lastSave
        saving.start(token) { [weak self] in
            if delay > .zero { try? await Task.sleep(for: delay) }
            guard !Task.isCancelled, let self else { return }
            await self.restoring?.value
            guard !Task.isCancelled, let session = self.storeSession, self.durableText == text else { return }
            _ = try? await self.store.save(text, session: session)
        }
    }

    /// The machine Home's composer starts on: the last one Home used while it
    /// can still take a chat, otherwise the picker's own default. A machine
    /// picked by hand stays picked.
    func aim(_ picker: AidenNewWorkPicker) {
        // Dictation in Paired computer mode turns words into text on the
        // computer the chip shows.
        session.macTranscriber = { [weak picker] pcm16 in
            guard let picker else { throw AidenComposerSession.noComputerToTranscribe }
            return try await picker.transcribeSpeech(pcm16)
        }
        // The sheet starts where its button said.
        guard use == .home else { return }
        for effect in aiming.handle(.looked(AidenNewChatAimMachine.Look(
            picker: ObjectIdentifier(picker),
            machine: picker.target?.instanceId,
            last: lastMachine.flatMap { id in picker.machines.first { $0.id == id && $0.canBePicked }?.id },
            canStart: picker.canStart
        ))) {
            switch effect {
            case .pick(let machine): picker.pick(machine)
            case .startOver: picker.startOver(offeringHidden: false)
            }
        }
    }

    /// The person picks the computer, which Home then leaves alone.
    func pick(_ instanceId: String, on picker: AidenNewWorkPicker) {
        guard picker.pick(instanceId) else { return }
        _ = aiming.handle(.pickedByHand(picker: ObjectIdentifier(picker), machine: instanceId))
    }

    /// Send: hands the words and files to a new chat on exactly the machine
    /// shown, and empties the composer. False when nothing went.
    @discardableResult
    func send(using flow: AidenNewWorkChatFlow) -> Bool {
        let prompt = session.hasContent ? session.text : ""
        guard hasContent, !files.isReading else { return false }
        let picker = picker(in: flow)
        if picker.target == nil { aim(picker) }
        guard let target = picker.target else {
            tell(.foundNoComputer)
            return false
        }
        if agent?.chat?.acceptsImageAttachments == false, files.ready.contains(where: \.isImage) {
            files.say(String(localized: "This model can’t see photos. Choose another, or remove them."))
            return false
        }
        // Exactly what the pills show: a folder the machine no longer lists
        // reads as Just chat there, and goes as one.
        let workspaceId = sendFolder(on: target.instanceId, using: flow)?.id
        let place = AidenNewChatSendMachine.Place(
            instanceId: target.instanceId,
            folder: workspaceId,
            newWorkspace: newWorkspace,
            inNewWorktree: startsInNewWorktree && flow.homeOffersNewWorktree(in: workspaceId, on: target.instanceId)
        )
        let send = AidenNewChatSendMachine.Send(
            id: UUID(), prompt: prompt, machine: picker.pickedMachine?.label.name, files: files.take(), place: place
        )
        let launch = AidenLaunchSend(
            prompt: prompt, files: send.files, model: agent?.selection(on: target.instanceId),
            inNewWorktree: place.inNewWorktree
        )
        // Each of these is its own chat's. The sheet closes with its chat, so
        // there the choice stays in view while the chat is made.
        if use == .home {
            newWorkspace = nil
            startsInNewWorktree = false
        }
        tell(.sent(send))
        write("")
        // It outlives this screen: the chat is made wherever the person goes next.
        Task { [weak self] in
            let outcome = await flow.startChat(
                sending: launch, on: target, in: workspaceId, makingWorkspace: place.newWorkspace,
                onWorkspaceMade: { self?.madeWorkspaces[send.id] = $0 }
            )
            self?.finish(send, outcome: outcome, flow: flow)
        }
        return true
    }

    /// Opens the chat a Send made while the person was elsewhere.
    func openReadyChat() {
        guard readyChat != nil else { return }
        tell(.openedReady)
    }

    private func finish(_ send: AidenNewChatSendMachine.Send, outcome: AidenHomeSendOutcome, flow: AidenNewWorkChatFlow) {
        let isHere = place.isOnHome()
        switch outcome {
        case .started(let chat):
            if use == .home { defaults.set(chat.instanceId, forKey: Self.lastMachineKey) }
            // A workspace the person named is where they now work. A scratch
            // one was for this chat alone.
            if let made = madeWorkspaces.removeValue(forKey: send.id), let place = send.place,
               case .named = place.newWorkspace?.kind, folder(on: place.instanceId) == nil, newWorkspace == nil {
                choose(folder: made, on: place.instanceId)
            }
            tell(.started(send.id, chat, isOnHome: isHere))
        case .needsChoice:
            tell(.refused(send.id, .needsChoice))
        case .failed(let reason):
            // The app's own alert can't come up over the sheet.
            tell(.refused(send.id, .failed(reason ?? (use == .sheet && isHere ? flow.takeReason() : nil))))
        }
        // Nobody is at the sheet to read why.
        if use == .sheet, !isHere, case .gaveBack = sending.state, let notice { flow.refuseStart(notice) }
    }

    /// The message's choices return with it, unless newer ones were made.
    private func restorePlace(of send: AidenNewChatSendMachine.Send) {
        let made = madeWorkspaces.removeValue(forKey: send.id)
        guard let place = send.place, newWorkspace == nil || newWorkspace == place.newWorkspace else { return }
        if let made {
            choose(folder: made, on: place.instanceId)
        } else if let wanted = place.newWorkspace {
            newWorkspace = wanted
        } else if place.inNewWorktree, folder(on: place.instanceId) == place.folder {
            startsInNewWorktree = true
        }
    }

    private func tell(_ event: AidenNewChatSendMachine.Event) {
        let effects = sending.handle(event)
        show()
        for effect in effects {
            switch effect {
            case .open(let chat):
                place.open(chat)
            case .giveBack(let send):
                // Ahead of anything added since Send.
                write(Self.returning(send.prompt, to: session.text))
                files.giveBack(send.files)
                restorePlace(of: send)
                givenBack += 1
            case .save:
                scheduleSave(immediately: true)
            }
        }
    }

    private func show() {
        let status = sending.inFlight.last.map { send in
            send.machine.map { String(localized: "Starting a chat on \($0)…") } ?? String(localized: "Starting a chat…")
        }
        let notice: String? = switch sending.state {
        case .quiet: nil
        case .noComputer: String(localized: "Pair a computer to start a chat.")
        case .gaveBack(.needsChoice):
            String(localized: "That computer needs a folder to start a chat in. Choose one, then send again.")
        case .gaveBack(.failed(let reason)):
            reason ?? String(localized: "The chat didn’t start. Your message is back.")
        case .ready: String(localized: "Chat started. Tap to open it.")
        }
        let readyChat: AidenHostObjectID? = if case .ready(let chat) = sending.state { chat } else { nil }
        if status != self.status { self.status = status }
        if notice != self.notice { self.notice = notice }
        if readyChat != self.readyChat { self.readyChat = readyChat }
    }
}
