import Foundation
import Observation

/// A computer's keep-awake route (contract revision 71).
protocol AidenKeepAwakeTransport: Sendable {
    func keepAwake() async throws -> AidenKeepAwakeStatus
    func updateKeepAwake(revision: String, enabled: Bool) async throws -> AidenKeepAwakeStatus
}

extension AidenRemoteClient: AidenKeepAwakeTransport {}

/// What is known of one computer's keep-awake setting. Every read, save and
/// change of computer takes the next token, so a token also says what came
/// first: an answer from before the last save or computer is dropped.
struct AidenKeepAwakeMachine: Equatable, Sendable {
    typealias Token = UInt64

    enum State: Equatable, Sendable {
        /// Nothing is known, and nothing is being asked.
        case unread
        /// Its first read is out. The token is the newest read's.
        case loading(Token)
        /// It has no route, or never answered: there is no switch to show.
        case unavailable
        case ready(AidenKeepAwakeStatus, note: String?)
        /// The switch already shows `to`; `from` is what the computer last held.
        case saving(from: AidenKeepAwakeStatus, to: Bool, Token)
    }

    enum Event: Equatable, Sendable {
        case computerChanged(Token)
        case readBegan(Token)
        /// What this phone saved, for a computer that hasn't answered yet.
        case foundSavedCopy(Token, AidenKeepAwakeStatus)
        case read(Token, AidenKeepAwakeStatus)
        case readFailed(Token)
        case readStopped(Token)
        case readFoundNoRoute(Token)
        /// The computer can't be asked.
        case outOfReach
        case flipped(Bool, Token)
        case flippedOutOfReach(Bool)
        case saved(Token, AidenKeepAwakeStatus)
        /// The computer turned the change down, so it kept what it had.
        case saveRefused(Token)
        /// The save's own answer says nothing of what the computer holds, so it
        /// was read again. `fresh` is nil when that failed too.
        case saveReread(Token, fresh: AidenKeepAwakeStatus?, note: String?)
        case saveFoundNoRoute(Token)
    }

    enum Effect: Equatable, Sendable {
        case save(Bool, over: AidenKeepAwakeStatus, Token)
        case keepCopy(AidenKeepAwakeStatus)
        case dropCopy
    }

    private(set) var state: State = .unread
    private var fence: Token = 0

    var status: AidenKeepAwakeStatus? {
        switch state {
        case .unread, .loading, .unavailable: nil
        case .ready(let status, _), .saving(let status, _, _): status
        }
    }

    var pendingEnabled: Bool? {
        if case .saving(_, let enabled, _) = state { return enabled }
        return nil
    }

    var note: String? {
        if case .ready(_, let note) = state { return note }
        return nil
    }

    var isLoading: Bool {
        if case .loading = state { return true }
        return false
    }

    var isUnavailable: Bool {
        switch state {
        case .unavailable: true
        case .ready(let status, _): !status.supported
        case .unread, .loading, .saving: false
        }
    }

    /// Whether what was asked at `token` still says something of this computer.
    func isCurrent(_ token: Token) -> Bool { token > fence }

    func isSaving(_ token: Token) -> Bool {
        if case .saving(_, _, token) = state { return true }
        return false
    }

    mutating func handle(_ event: Event) -> [Effect] {
        switch (state, event) {
        case (.unread, .computerChanged(let token)), (.loading, .computerChanged(let token)),
             (.unavailable, .computerChanged(let token)), (.ready, .computerChanged(let token)),
             (.saving, .computerChanged(let token)):
            fence = token
            state = .unread
            return []

        case (.unread, .readBegan(let token)), (.loading, .readBegan(let token)):
            state = .loading(token)
            return []
        // The row stays as it is until the read says otherwise.
        case (.unavailable, .readBegan), (.ready, .readBegan):
            return []
        // The computer may answer it before it takes the save.
        case (.saving, .readBegan(let token)):
            fence = token
            return []

        case (.unread, .foundSavedCopy(let token, let status)), (.loading, .foundSavedCopy(let token, let status)),
             (.unavailable, .foundSavedCopy(let token, let status)):
            if token > fence { state = .ready(status, note: nil) }
            return []
        case (.ready, .foundSavedCopy), (.saving, .foundSavedCopy):
            return []

        case (.unread, .read(let token, let status)), (.loading, .read(let token, let status)),
             (.unavailable, .read(let token, let status)), (.ready, .read(let token, let status)):
            guard token > fence else { return [] }
            state = .ready(status, note: nil)
            return [.keepCopy(status)]
        case (.unread, .readFoundNoRoute(let token)), (.loading, .readFoundNoRoute(let token)),
             (.unavailable, .readFoundNoRoute(let token)), (.ready, .readFoundNoRoute(let token)):
            guard token > fence else { return [] }
            state = .unavailable
            return [.dropCopy]
        // A read that lands during a save may be from before it.
        case (.saving, .read), (.saving, .readFoundNoRoute):
            return []

        case (.unread, .readFailed(let token)), (.loading, .readFailed(let token)):
            if token > fence { state = .unavailable }
            return []
        case (.loading(let newest), .readStopped(let token)):
            if token == newest { state = .unread }
            return []
        // A failed read keeps the value on screen, and a stopped one says nothing.
        case (.unavailable, .readFailed), (.ready, .readFailed), (.saving, .readFailed),
             (.unread, .readStopped), (.unavailable, .readStopped), (.ready, .readStopped), (.saving, .readStopped):
            return []

        case (.unread, .outOfReach), (.loading, .outOfReach):
            state = .unavailable
            return []
        case (.unavailable, .outOfReach), (.ready, .outOfReach), (.saving, .outOfReach):
            return []

        case (.ready(let status, _), .flipped(let enabled, let token)):
            guard status.supported, status.enabled != enabled else { return [] }
            fence = token
            state = .saving(from: status, to: enabled, token)
            return [.save(enabled, over: status, token)]
        case (.ready(let status, _), .flippedOutOfReach(let enabled)):
            guard status.supported, status.enabled != enabled else { return [] }
            state = .ready(status, note: AidenKeepAwakeModel.notConnected)
            return []
        case (.unread, .flipped), (.loading, .flipped), (.unavailable, .flipped), (.saving, .flipped),
             (.unread, .flippedOutOfReach), (.loading, .flippedOutOfReach), (.unavailable, .flippedOutOfReach),
             (.saving, .flippedOutOfReach):
            AidenMachineTrace.refused(event, in: state, by: Self.self)
            return []

        case (.saving(_, _, let current), .saved(let token, let status)):
            guard token == current else { return [] }
            state = .ready(status, note: nil)
            return [.keepCopy(status)]
        case (.saving(let before, _, let current), .saveRefused(let token)):
            guard token == current else { return [] }
            state = .ready(before, note: AidenKeepAwakeModel.couldNotSave)
            return []
        case (.saving(let before, _, let current), .saveReread(let token, let fresh, let note)):
            guard token == current else { return [] }
            state = .ready(fresh ?? before, note: note)
            return fresh.map { [.keepCopy($0)] } ?? []
        case (.saving(_, _, let current), .saveFoundNoRoute(let token)):
            guard token == current else { return [] }
            state = .unavailable
            return [.dropCopy]
        // The save was for the computer this page showed before.
        case (.unread, .saved), (.unread, .saveRefused), (.unread, .saveReread), (.unread, .saveFoundNoRoute),
             (.loading, .saved), (.loading, .saveRefused), (.loading, .saveReread), (.loading, .saveFoundNoRoute),
             (.unavailable, .saved), (.unavailable, .saveRefused), (.unavailable, .saveReread), (.unavailable, .saveFoundNoRoute),
             (.ready, .saved), (.ready, .saveRefused), (.ready, .saveReread), (.ready, .saveFoundNoRoute):
            return []
        }
    }
}

/// The Computer page's keep-awake switch (concept 22). It belongs to one
/// computer at a time: another computer starts from the loading switch. A
/// flip shows at once and is saved on a task the page doesn't own, so going
/// Back never cancels it; only the computer's refusal puts the switch back.
///
/// The switch shows only where the computer can keep itself awake. A host
/// older than revision 71 has no route, and `aiden serve` answers 404, so
/// both leave the row out instead of offering a switch that can't work.
@MainActor
@Observable
final class AidenKeepAwakeModel {
    private(set) var status: AidenKeepAwakeStatus?
    /// The value being saved, shown in place of `status` until the computer answers.
    private(set) var pendingEnabled: Bool?
    private(set) var errorMessage: String?
    /// A read is running and nothing is known yet.
    private(set) var isLoading = false
    /// The computer has no keep-awake route, or can't keep itself awake.
    private(set) var isUnavailable = false

    @ObservationIgnored private var computerId: String?
    @ObservationIgnored private var deviceId: String?
    @ObservationIgnored private let snapshotCache: AidenReadSnapshotCache?
    @ObservationIgnored private var hasComputer = false
    @ObservationIgnored private var machine = AidenKeepAwakeMachine()
    @ObservationIgnored private var lastToken: AidenKeepAwakeMachine.Token = 0
    @ObservationIgnored private var saveSlot = AidenTaskSlot<AidenKeepAwakeMachine.Token>()

    var saveTask: Task<Void, Never>? { saveSlot.task }

    init(snapshotCache: AidenReadSnapshotCache? = nil) {
        self.snapshotCache = snapshotCache
    }

    nonisolated static let couldNotSave = String(localized: "Couldn't change keep-awake. Try again.")
    static let changedElsewhere = String(localized: "Keep-awake changed on the computer. It shows the computer's setting now.")
    /// A conflict whose follow-up read failed: the switch may not match the computer.
    static let changedElsewhereUnread = String(localized: "Keep-awake changed on the computer. Open this page again to see it.")
    nonisolated static let notConnected = String(localized: "Connect to this computer to change keep-awake.")

    /// What the switch shows: the value being saved, else the computer's, else nil while loading.
    var isOn: Bool? { pendingEnabled ?? status?.enabled }

    /// The row is shown while the first read runs (as a loading switch) and
    /// once the computer says it can keep itself awake.
    var showsRow: Bool {
        if isUnavailable { return false }
        if let status { return status.supported }
        return isLoading
    }

    /// The computer is holding itself awake right now, when it can tell.
    var isHoldingAwake: Bool { status?.supported == true && status?.active == true }

    var isSaving: Bool { pendingEnabled != nil }

    /// Reads `computerId`'s setting. Nil transport means the computer can't be
    /// asked (offline, or a host that has no route): the row is left out unless
    /// a saved setting from an earlier read is already available.
    func load(
        computerId: String?,
        deviceId: String? = nil,
        transport: (any AidenKeepAwakeTransport)?
    ) async {
        adopt(computerId, deviceId: deviceId)
        // Taken first, so a save made while the saved copy is read back is newer.
        let token = nextToken()
        if machine.status == nil, let snapshotCache, let computerId, let deviceId,
           let cached = await snapshotCache.load(
               AidenKeepAwakeStatus.self,
               key: AidenReadSnapshotKey.keepAwake,
               instanceId: computerId,
               deviceId: deviceId
           ) {
            tell(.foundSavedCopy(token, cached.payload))
        }
        // The page moved to another computer, or a save went out, meanwhile.
        guard machine.isCurrent(token) else { return }
        guard let transport else {
            tell(.outOfReach)
            return
        }
        let read = nextToken()
        let copyFence = computerId.flatMap { snapshotCache?.currentFence(for: $0) }
        tell(.readBegan(read))
        do {
            let loaded = try await transport.keepAwake()
            tell(.read(read, loaded), copyFence: copyFence)
        } catch {
            if error is CancellationError || Task.isCancelled {
                tell(.readStopped(read))
            } else if Self.isMissingRoute(error) {
                // An older host or `aiden serve`: leave the row out.
                tell(.readFoundNoRoute(read))
            } else {
                tell(.readFailed(read))
            }
        }
    }

    /// Flips the switch at once and saves it. Returns the save, or nil when
    /// nothing was sent (no value yet, a save already running, no change).
    @discardableResult
    func setEnabled(_ enabled: Bool, transport: (any AidenKeepAwakeTransport)?) -> Task<Void, Never>? {
        guard let transport else {
            tell(.flippedOutOfReach(enabled))
            return nil
        }
        var started: Task<Void, Never>?
        for effect in handle(.flipped(enabled, nextToken())) {
            guard case .save(let enabled, let current, let token) = effect else { continue }
            // Not tied to the page: going Back must not cancel a change the
            // switch already shows.
            started = saveSlot.start(token) {
                await self.save(enabled, over: current, token: token, transport: transport)
            }
        }
        return started
    }

    private func nextToken() -> AidenKeepAwakeMachine.Token {
        lastToken += 1
        return lastToken
    }

    private func handle(_ event: AidenKeepAwakeMachine.Event) -> [AidenKeepAwakeMachine.Effect] {
        let effects = machine.handle(event)
        if status != machine.status { status = machine.status }
        if pendingEnabled != machine.pendingEnabled { pendingEnabled = machine.pendingEnabled }
        if errorMessage != machine.note { errorMessage = machine.note }
        if isLoading != machine.isLoading { isLoading = machine.isLoading }
        if isUnavailable != machine.isUnavailable { isUnavailable = machine.isUnavailable }
        return effects
    }

    /// `copyFence` is where the computer's saved copies stood when it was asked.
    private func tell(_ event: AidenKeepAwakeMachine.Event, copyFence: UInt64? = nil) {
        for effect in handle(event) {
            switch effect {
            case .keepCopy(let status):
                persistSnapshot(status, computerId: computerId, deviceId: deviceId, expectedFence: copyFence)
            case .dropCopy:
                removeSnapshot(computerId: computerId, deviceId: deviceId)
            case .save:
                break
            }
        }
    }

    private func save(
        _ enabled: Bool,
        over current: AidenKeepAwakeStatus,
        token: AidenKeepAwakeMachine.Token,
        transport: any AidenKeepAwakeTransport
    ) async {
        defer { saveSlot.finish(token) }
        let copyFence = computerId.flatMap { snapshotCache?.currentFence(for: $0) }
        do {
            let saved = try await transport.updateKeepAwake(revision: current.revision, enabled: enabled)
            tell(.saved(token, saved), copyFence: copyFence)
        } catch let error as AidenRemoteClientError where error.isRevisionConflict {
            // Changed on the computer since this page read it: show what the
            // computer holds now and say so, rather than overwrite it.
            let fresh = await reread(for: token, transport: transport)
            let note = fresh == nil ? Self.changedElsewhereUnread : Self.changedElsewhere
            tell(.saveReread(token, fresh: fresh, note: note), copyFence: copyFence)
        } catch where Self.isMissingRoute(error) {
            tell(.saveFoundNoRoute(token))
        } catch where Self.isRefusal(error) {
            tell(.saveRefused(token))
        } catch {
            // No answer (a timeout, a dropped connection, a stop): the write
            // may have landed. Ask the computer rather than guess, and say it
            // failed only when the computer doesn't hold the new value.
            let fresh = await reread(for: token, transport: transport)
            let note = fresh?.enabled == enabled ? nil : Self.couldNotSave
            tell(.saveReread(token, fresh: fresh, note: note), copyFence: copyFence)
        }
    }

    private func reread(
        for token: AidenKeepAwakeMachine.Token,
        transport: any AidenKeepAwakeTransport
    ) async -> AidenKeepAwakeStatus? {
        guard machine.isSaving(token) else { return nil }
        return try? await transport.keepAwake()
    }

    /// The computer answered with a status: it read the write and refused it.
    static func isRefusal(_ error: Error) -> Bool {
        switch error as? AidenRemoteClientError {
        case .server?, .unexpectedStatus?: true
        default: false
        }
    }

    /// A 404: the computer has no keep-awake route.
    static func isMissingRoute(_ error: Error) -> Bool {
        switch error as? AidenRemoteClientError {
        case .server(404, _)?, .unexpectedStatus(404)?: true
        default: false
        }
    }

    private func adopt(_ id: String?, deviceId: String?) {
        guard !hasComputer || id != computerId || deviceId != self.deviceId else { return }
        hasComputer = true
        computerId = id
        self.deviceId = deviceId
        tell(.computerChanged(nextToken()))
        // The save goes on over the computer it was made for.
        saveSlot = AidenTaskSlot()
    }

    private func persistSnapshot(
        _ status: AidenKeepAwakeStatus,
        computerId: String?,
        deviceId: String?,
        expectedFence: UInt64?
    ) {
        guard let snapshotCache, let computerId, let deviceId else { return }
        snapshotCache.enqueueSave(
            status,
            key: AidenReadSnapshotKey.keepAwake,
            instanceId: computerId,
            deviceId: deviceId,
            serverRevision: status.revision,
            expectedFence: expectedFence
        )
    }

    private func removeSnapshot(computerId: String?, deviceId: String?) {
        guard let snapshotCache, let computerId, let deviceId else { return }
        Task {
            await snapshotCache.remove(
                key: AidenReadSnapshotKey.keepAwake,
                instanceId: computerId,
                deviceId: deviceId
            )
        }
    }
}
