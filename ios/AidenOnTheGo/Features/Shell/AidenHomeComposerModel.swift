import SwiftUI

/// Where Home's Send can take the person once its chat exists: only while
/// they are still on Home, so a slow send never pulls them off what they
/// moved on to.
struct AidenHomeSendPlace {
    /// True while Home's root is on screen.
    var isOnHome: @MainActor () -> Bool
    var open: @MainActor (AidenHostObjectID) -> Void

    static let stays = AidenHomeSendPlace(isOnHome: { false }, open: { _ in })
}

/// What Home's composer holds, kept by the shell so the words survive the
/// layout rebuilding (a Duo folding or unfolding) and, saved on this device
/// like a chat's draft, a relaunch.
///
/// Send starts a chat at once: the words leave the field, a chat is made on
/// the machine the chip shows, and the chat sends them as soon as it can.
/// Nothing waits on the tap. Until the chat exists the words stay in the
/// saved draft, so a relaunch mid-send finds them back in the field. If no
/// chat can be made, the words come back quietly, ahead of anything typed
/// since, with the reason below the field.
@MainActor
@Observable
final class AidenHomeComposerModel {
    /// Where the draft is kept: a reserved place no paired machine or chat
    /// can name.
    static let draftInstanceId = "aiden.home"
    static let draftChatId = "composer"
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

    let session: AidenComposerSession
    /// "Starting a chat on Studio…" while sends are on their way.
    private(set) var status: String?
    /// Why the last Send made no chat, or that it made one the person can
    /// open, until they type or send again.
    private(set) var notice: String?
    /// A chat a Send made while the person was elsewhere: the notice opens it.
    private(set) var readyChat: AidenHostObjectID?
    /// Where a finished Send may take the person. Set by the shell.
    var place: AidenHomeSendPlace = .stays
    /// The folder chosen on each machine, by machine id; a machine missing
    /// here starts a Just chat. Kept on this device.
    private(set) var folders: [String: String] = [:]
    /// The next Send's chat starts in a new worktree of its folder. Off again
    /// once a Send takes it, since each worktree is its own.
    var startsInNewWorktree = false

    @ObservationIgnored private let store: AidenChatDraftStore
    @ObservationIgnored private let defaults: UserDefaults
    @ObservationIgnored private let saveDelay: Duration
    @ObservationIgnored private var storeSession: AidenChatDraftStore.Session?
    @ObservationIgnored private var restoring: Task<Void, Never>?
    @ObservationIgnored private var saving: Task<Void, Never>?
    @ObservationIgnored private var sending = AidenHomeSendMachine()
    /// Bumped by every edit, so a restore that lands late never overwrites
    /// words typed meanwhile.
    @ObservationIgnored private var edits: UInt64 = 0
    /// Text this model put in the field itself, so the field's change
    /// callback doesn't take it for the person typing (which clears the notice).
    @ObservationIgnored private var ownWrite: String?
    @ObservationIgnored private var aiming = AidenHomeAimMachine()

    init(
        store: AidenChatDraftStore = .shared,
        defaults: UserDefaults? = nil,
        saveDelay: Duration = .milliseconds(250),
        voice: (any AidenComposerVoiceCapture)? = nil
    ) {
        session = AidenComposerSession(voice: voice)
        let defaults = defaults ?? Self.appDefaults
        self.store = store
        self.defaults = defaults
        self.saveDelay = saveDelay
        folders = defaults.dictionary(forKey: Self.foldersKey) as? [String: String] ?? [:]
        restoring = Task { [weak self] in await self?.restore() }
    }

    /// The folder chosen on the machine: nil for Just chat.
    func folder(on instanceId: String?) -> String? {
        instanceId.flatMap { folders[$0] }
    }

    /// Chooses where the machine's next chat starts: a folder's id, or nil
    /// for Just chat. Picking any checkout (including re-picking the current
    /// main folder) clears "New worktree".
    func choose(folder workspaceId: String?, on instanceId: String) {
        startsInNewWorktree = false
        guard folders[instanceId] != workspaceId else { return }
        folders[instanceId] = workspaceId
        defaults.set(folders, forKey: Self.foldersKey)
    }

    /// The folder Send uses on the machine: the chosen one while the machine
    /// still lists it, otherwise Just chat.
    func sendFolder(on instanceId: String?, using flow: AidenNewWorkChatFlow) -> AidenWorkspace? {
        guard let id = folder(on: instanceId) else { return nil }
        return flow.homeFolders(on: instanceId).first { $0.id == id }
    }

    /// Finished once the saved draft, if any, is back in the field.
    func restored() async { await restoring?.value }

    /// Finished once the latest edit is saved.
    func saved() async { await saving?.value }

    /// The machine Home last started a chat on.
    var lastMachine: String? { defaults.string(forKey: Self.lastMachineKey) }

    /// How many sends are still on their way.
    var pendingSends: Int { sending.inFlight.count }

    /// What the saved draft holds: the words of sends still on their way,
    /// which stay until their chat exists, then the field.
    private var durableText: String {
        sending.inFlight.reversed().reduce(session.text) { current, send in
            AidenDraftSendReconciliation.failedDraft(submitted: send.prompt, current: current)
        }
    }

    private func restore() async {
        let session = await store.beginSession(instanceId: Self.draftInstanceId, chatId: Self.draftChatId)
        storeSession = session
        let editsBefore = edits
        guard let saved = await store.load(session: session), !saved.isEmpty,
              edits == editsBefore, session == storeSession, self.session.text.isEmpty else { return }
        write(saved)
    }

    /// The field changed. The person typing clears the notice; either way
    /// the draft is saved shortly.
    func textChanged() {
        let typed = ownWrite != session.text
        ownWrite = nil
        guard typed else { return }
        edits &+= 1
        if !session.text.isEmpty { tell(.typed) }
        scheduleSave()
    }

    /// Puts text in the field on the model's own behalf.
    private func write(_ text: String) {
        ownWrite = text == session.text ? nil : text
        session.text = text
        edits &+= 1
        scheduleSave()
    }

    /// `immediately` skips the typing debounce: once a chat exists on the Mac
    /// its words must leave the saved draft at once, so a kill right after
    /// can't bring them back and start the same chat twice.
    private func scheduleSave(immediately: Bool = false) {
        let text = durableText
        saving?.cancel()
        let delay = immediately ? .zero : saveDelay
        saving = Task { [weak self] in
            if delay > .zero { try? await Task.sleep(for: delay) }
            guard !Task.isCancelled, let self else { return }
            await self.restoring?.value
            guard !Task.isCancelled, let session = self.storeSession, self.durableText == text else { return }
            _ = try? await self.store.save(text, session: session)
        }
    }

    /// The machine Home's chip starts on: the last one Home used while it
    /// can still take a chat, otherwise the picker's own default. A machine
    /// picked by hand stays picked.
    func aim(_ picker: AidenNewWorkPicker) {
        // Dictation in Paired computer mode turns words into text on the
        // computer the chip shows.
        session.macTranscriber = { [weak picker] pcm16 in
            guard let picker else { throw AidenComposerSession.noComputerToTranscribe }
            return try await picker.transcribeSpeech(pcm16)
        }
        for effect in aiming.handle(.looked(AidenHomeAimMachine.Look(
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

    /// Send: hands the field's words to a new chat on exactly the machine the
    /// chip shows, and empties the field.
    func send(using flow: AidenNewWorkChatFlow) {
        let prompt = session.text
        guard !prompt.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty else { return }
        let picker = flow.homePicker
        if picker.target == nil { aim(picker) }
        guard let target = picker.target else {
            tell(.foundNoComputer)
            return
        }
        // Exactly what the chip shows: a folder the machine no longer lists
        // reads as Just chat there, and goes as one.
        let workspaceId = sendFolder(on: target.instanceId, using: flow)?.id
        let worktree = startsInNewWorktree && flow.homeOffersNewWorktree(in: workspaceId, on: target.instanceId)
        startsInNewWorktree = false
        let send = AidenHomeSendMachine.Send(id: UUID(), prompt: prompt, machine: picker.pickedMachine?.label.name)
        tell(.sent(send))
        write("")
        // It outlives this screen: the chat is made wherever the person goes next.
        Task { [weak self] in
            let outcome = await flow.startChat(sending: prompt, on: target, in: workspaceId, inNewWorktree: worktree)
            self?.finish(send.id, on: target, outcome: outcome)
        }
    }

    /// Opens the chat a Send made while the person was elsewhere.
    func openReadyChat() {
        guard readyChat != nil else { return }
        tell(.openedReady)
    }

    private func finish(_ id: UUID, on target: AidenNewWorkTarget, outcome: AidenHomeSendOutcome) {
        switch outcome {
        case .started(let chat):
            defaults.set(target.instanceId, forKey: Self.lastMachineKey)
            tell(.started(id, chat, isOnHome: place.isOnHome()))
        case .needsChoice:
            tell(.refused(id, .needsChoice))
        case .failed(let reason):
            tell(.refused(id, .failed(reason)))
        }
    }

    private func tell(_ event: AidenHomeSendMachine.Event) {
        let effects = sending.handle(event)
        show()
        for effect in effects {
            switch effect {
            case .open(let chat):
                place.open(chat)
            case .giveBack(let send):
                // Ahead of anything typed since Send.
                write(AidenDraftSendReconciliation.failedDraft(submitted: send.prompt, current: session.text))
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
            String(localized: "That computer can’t start a chat on its own yet. Use New chat to choose a workspace.")
        case .gaveBack(.failed(let reason)):
            reason ?? String(localized: "The chat didn’t start. Your words are back in the field.")
        case .ready: String(localized: "Chat started. Tap to open it.")
        }
        let readyChat: AidenHostObjectID? = if case .ready(let chat) = sending.state { chat } else { nil }
        if status != self.status { self.status = status }
        if notice != self.notice { self.notice = notice }
        if readyChat != self.readyChat { self.readyChat = readyChat }
    }
}
