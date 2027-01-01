import Foundation
import Observation

protocol AidenBotPeersTransport: Sendable {
    func botPeerSettings(botId: String) async throws -> AidenPeerSettings
    func botPeerCatalog(botId: String) async throws -> AidenPeerCatalog
    func mutateBotPeers(_ request: AidenPeerMutation) async throws -> AidenPeerMutationResult
    func botPeerExchanges(botId: String) async throws -> AidenPeerExchangeList
    func botPeerExchange(botId: String, exchangeId: String) async throws -> AidenPeerExchangeDetail
    func stopBotPeerExchange(_ request: AidenPeerStopMutation) async throws -> AidenPeerStopResult
    func botPeerEvidence(botId: String, exchangeId: String, kind: AidenOpenWorkEvidenceKind) async throws -> AidenPeerEvidence
}
extension AidenRemoteClient: AidenBotPeersTransport {}

extension AidenPeerAttempt: AidenDurablePendingAttempt {
    var pendingAttemptID: UUID? { nonce }
    var pendingAttemptCreatedAt: Date { createdAt }
}

/// Unknown typed outcomes, malformed replies and transport loss may follow publication.
/// Reuse the conservative code-aware control classifier, never HTTP status alone.
func aidenPeerFailureIsAmbiguous(_ error: Error) -> Bool {
    AidenRemoteFailureClassification.isAmbiguous(error, policy: .beforeEffectRefusal())
}

/// Whether a page is in front, and the read going on while it is. Shared by
/// Bot peers, one exchange and Resume, which hold no task to cancel: a reply
/// that comes back to another visit, or after a newer read, is dropped.
struct AidenBotVisitMachine: Equatable, Sendable {
    typealias Token = Int

    enum State: Equatable, Sendable {
        case away
        case visiting(Token, reading: Token?)
    }

    enum Event: Equatable, Sendable {
        case cameToFront
        case left
        case readBegan
        case readEnded(Token)
    }

    /// A page starts in front.
    private(set) var state: State = .visiting(1, reading: nil)
    private var newest: Token = 1

    var visit: Token? {
        if case .visiting(let visit, _) = state { return visit }
        return nil
    }

    var read: Token? {
        if case .visiting(_, let read) = state { return read }
        return nil
    }

    mutating func handle(_ event: Event) {
        switch (event, state) {
        case (.cameToFront, .away):
            state = .visiting(next(), reading: nil)
        case (.left, .visiting):
            _ = next()
            state = .away
        case (.cameToFront, .visiting), (.left, .away):
            break
        case (.readBegan, .visiting(let visit, _)):
            state = .visiting(visit, reading: next())
        case (.readEnded(let token), .visiting(let visit, let read)) where read == token:
            state = .visiting(visit, reading: nil)
        case (.readEnded, .visiting), (.readEnded, .away):
            break
        case (.readBegan, .away):
            AidenMachineTrace.refused(event, in: state, by: Self.self)
        }
    }

    private mutating func next() -> Token {
        newest += 1
        return newest
    }
}

protocol AidenBotReviewedSettings: Equatable, Sendable {
    var revision: String { get }
}
extension AidenPeerSettings: AidenBotReviewedSettings {}

/// Saved settings a person is editing: what the Mac has now, against the copy
/// their draft started from. Shared by Bot peers and a routine's models. A
/// review stays until the person chooses or a change of theirs is saved, even
/// if the Mac goes back to the copy they started from. The draft itself stays
/// with the owner.
struct AidenBotSettingsReviewMachine<Saved: AidenBotReviewedSettings>: Equatable, Sendable {
    /// Which answers to a change a read could have seen.
    typealias ReadMark = Int

    enum State: Equatable, Sendable {
        /// Nothing read yet. A draft kept from last time has the copy it started from.
        case unread(base: Saved?)
        /// Both are the same revision.
        case inStep(Saved, base: Saved)
        /// No `latest` when a kept change was refused before anything was read.
        case needsReview(latest: Saved?, base: Saved?)
    }

    enum Event: Equatable, Sendable {
        /// A read's answer, with the mark from when it went out. One from before
        /// a change was answered can be older than that answer, so it is dropped.
        case read(Saved, sentAt: ReadMark)
        /// What a refused change said the settings are now.
        case refused(with: Saved)
        /// A change was refused because the settings had moved on.
        case conflicted
        /// A change was saved. When it didn't hold the person's draft and that
        /// draft is over someone else's words, the draft is reviewed.
        case saved(Saved, reviewsDraft: Bool)
        case keptDraft
        case usedSaved
    }

    enum Effect: Equatable, Sendable {
        case showDraft(of: Saved)
        case persist
    }

    private(set) var state: State
    /// Taken before a read goes out, and given back with its answer.
    private(set) var readMark: ReadMark = 0

    init(base: Saved? = nil) {
        state = .unread(base: base)
    }

    var latest: Saved? {
        switch state {
        case .unread: nil
        case .inStep(let latest, _): latest
        case .needsReview(let latest, _): latest
        }
    }

    var base: Saved? {
        switch state {
        case .unread(let base), .needsReview(_, let base): base
        case .inStep(_, let base): base
        }
    }

    var needsReview: Bool {
        if case .needsReview = state { return true }
        return false
    }

    mutating func handle(_ event: Event) -> [Effect] {
        switch (event, state) {
        case (.read(let latest, let mark), _):
            return mark == readMark ? adopt(latest) : []
        case (.refused(let latest), _):
            readMark += 1
            return adopt(latest)

        case (.conflicted, _):
            state = .needsReview(latest: latest, base: base)
            return []

        case (.saved(let latest, reviewsDraft: true), _):
            readMark += 1
            state = .needsReview(latest: latest, base: base)
            return []
        case (.saved(let latest, reviewsDraft: false), _):
            readMark += 1
            state = .inStep(latest, base: latest)
            return []

        case (.keptDraft, .inStep(let latest, _)), (.keptDraft, .needsReview(let latest?, _)):
            state = .inStep(latest, base: latest)
            return [.persist]
        case (.usedSaved, .inStep(let latest, _)), (.usedSaved, .needsReview(let latest?, _)):
            state = .inStep(latest, base: latest)
            return [.showDraft(of: latest), .persist]
        case (.keptDraft, .unread), (.keptDraft, .needsReview(latest: nil, _)),
             (.usedSaved, .unread), (.usedSaved, .needsReview(latest: nil, _)):
            AidenMachineTrace.refused(event, in: state, by: Self.self)
            return []
        }
    }

    private mutating func adopt(_ latest: Saved) -> [Effect] {
        let base = base ?? latest
        let isFirst = self.base == nil
        state = needsReview || latest.revision != base.revision
            ? .needsReview(latest: latest, base: base)
            : .inStep(latest, base: base)
        return isFirst ? [.showDraft(of: latest), .persist] : []
    }
}

@MainActor @Observable
final class AidenBotPeersModel {
    let botID: String
    private let transport: any AidenBotPeersTransport
    private let isCurrent: @MainActor () -> Bool; private let mayWrite: @MainActor () -> Bool
    private let mayReadExchanges: @MainActor () -> Bool
    private let store: AidenBotPeerControlStore?; private let scope: AidenBotPeerControlStore.Scope?; private let storageGeneration: String?
    private var mutation: AidenDurablePendingMutation<AidenPeerAttempt>
    private(set) var settings: AidenPeerSettings?; private(set) var baseline: AidenPeerSettings?
    var draft: String { get { shownDraft } set { shownDraft = newValue; persistDraft() } }
    private var shownDraft = ""
    private(set) var catalog: AidenPeerCatalog?; private(set) var exchanges: [AidenPeerExchangeSummary] = []
    private(set) var loading = false
    private(set) var needsReview = false; var message: String?
    @ObservationIgnored private(set) var persistenceFailure: String?
    @ObservationIgnored private var review: AidenBotSettingsReviewMachine<AidenPeerSettings>
    private var active = true
    @ObservationIgnored private var page = AidenBotVisitMachine()

    var pending: AidenPeerAttempt? { mutation.pending }
    var busy: Bool { mutation.isInFlight }

    init(botID: String, transport: any AidenBotPeersTransport, isCurrent: @escaping @MainActor () -> Bool = { true }, mayWrite: @escaping @MainActor () -> Bool = { true }, mayReadExchanges: @escaping @MainActor () -> Bool = { true }, store: AidenBotPeerControlStore? = nil, scope: AidenBotPeerControlStore.Scope? = nil) {
        self.botID = botID; self.transport = transport; self.isCurrent = isCurrent; self.mayWrite = mayWrite; self.mayReadExchanges = mayReadExchanges
        self.store = store; self.scope = scope
        let storageGen = scope.flatMap { store?.generation(for: $0) }
        self.storageGeneration = storageGen
        let restored = aidenRestoreBotControl(
            load: { try store.flatMap { s in try scope.flatMap { try s.load($0) } } },
            attempt: { $0.attempt },
            storageGeneration: storageGen,
            currentStorageGeneration: scope.flatMap { capturedScope in
                store.map { capturedStore in { capturedStore.generation(for: capturedScope) } }
            },
            readErrorMessage: "This phone couldn’t read its saved peer change. Inspect the computer before making changes."
        )
        self.mutation = restored.mutation
        self.review = AidenBotSettingsReviewMachine(base: restored.state?.baseline)
        baseline = restored.state?.baseline; shownDraft = restored.state?.draft ?? ""
        if let readErrorMessage = restored.message { message = readErrorMessage }
    }

    private var current: Bool { active && isCurrent() && mutation.storageIsCurrent }
    /// The visit a confirmation was opened in. No visit is 0.
    var visitToken: Int { page.visit ?? 0 }
    var canReadExchanges: Bool { mayReadExchanges() }
    var canWrite: Bool { current && mayWrite() && mutation.canWrite }
    var canEdit: Bool { canWrite && settings != nil && pending == nil && !busy }
    var canSaveDescription: Bool { canEdit && !needsReview && baseline != nil && draft != baseline?.routingDescription && (try? AidenPeerWire.text(draft, scalars: 1000, bytes: 2048, empty: true)) != nil }
    func setActive(_ value: Bool) { track(value ? .cameToFront : .left) }
    private func track(_ event: AidenBotVisitMachine.Event) {
        page.handle(event)
        if active != (page.visit != nil) { active = page.visit != nil }
        if loading != (page.read != nil) { loading = page.read != nil }
    }

    func load() async {
        guard current else { return }; track(.readBegan)
        guard let read = page.read else { return }
        defer { track(.readEnded(read)) }
        do {
            let mark = review.readMark
            let snapshot = try await transport.botPeerSettings(botId: botID)
            guard current, page.read == read else { return }; try apply(snapshot, as: .read(snapshot, sentAt: mark))
            let offered = try await transport.botPeerCatalog(botId: botID)
            guard current, page.read == read, offered.botId == botID else { return }; catalog = offered
            if mayReadExchanges() {
                let list = try await transport.botPeerExchanges(botId: botID)
                guard current, page.read == read, mayReadExchanges(), list.botId == botID else { return }; exchanges = list.exchanges
            } else { exchanges = [] }
        } catch { if current, page.read == read { message = "Peers couldn’t be loaded. Your draft and pending change are kept." } }
    }

    private func apply(_ snapshot: AidenPeerSettings, as event: AidenBotSettingsReviewMachine<AidenPeerSettings>.Event) throws {
        guard snapshot.botId == botID else { throw AidenRemoteClientError.invalidResponse }
        if let nonce = pending?.nonce, snapshot.lastMutationId == nonce { settle(snapshot, nonce: nonce) }
        else { send(event) }
    }

    private func send(_ event: AidenBotSettingsReviewMachine<AidenPeerSettings>.Event) {
        let effects = review.handle(event)
        if settings != review.latest { settings = review.latest }
        if baseline != review.base { baseline = review.base }
        if needsReview != review.needsReview { needsReview = review.needsReview }
        for effect in effects {
            switch effect {
            case .showDraft(let saved): shownDraft = saved.routingDescription
            case .persist: persistDraft()
            }
        }
    }

    func keepDraft() { if canEdit { send(.keptDraft) } }
    func useSaved() { if canEdit { send(.usedSaved) } }
    func describe() async {
        guard canSaveDescription, let baseline else { return }
        await begin(.init(action: .describe, botId: botID, expectedRevision: baseline.revision, routingDescription: draft.trimmingCharacters(in: .whitespacesAndNewlines)))
    }
    func canApprove(_ choice: AidenPeerCatalog.Bot) -> Bool {
        canEdit && !needsReview && choice.available && catalog?.bots.contains(choice) == true && settings?.pairs.contains(where: { $0.peer.botId == choice.botId }) == false
    }
    /// The UI confirms current names; catalog identity/revision is rechecked at this action.
    func approve(_ choice: AidenPeerCatalog.Bot, catalogRevision: String, visit: Int) async {
        guard visit == visitToken, canApprove(choice), let baseline, catalog?.revision == catalogRevision else { return }
        await begin(.init(action: .approve, botId: botID, expectedRevision: baseline.revision, catalogRevision: catalogRevision, peerBotId: choice.botId))
    }
    func revoke(_ pair: AidenPeerPair, visit: Int) async {
        guard visit == visitToken, canEdit, !needsReview, let baseline, settings?.pairs.contains(pair) == true else { return }
        await begin(.init(action: .revoke, botId: botID, expectedRevision: baseline.revision, pairId: pair.id, pairRevision: pair.revision))
    }

    private func begin(_ request: AidenPeerMutation) async {
        guard canEdit, (try? request.validate()) != nil else { return }
        let attempt = AidenPeerAttempt(mutation: request, createdAt: Date())
        guard mutation.begin(attempt, persist: { persistStore(pending: $0) }) == .started else { return }
        await send(attempt)
    }

    func retry(now: Date = Date()) async {
        guard canWrite, !busy else { return }
        switch mutation.beginRetry(now: now) {
        case let .started(attempt):
            await send(attempt)
        case .expired:
            message = "This change is too old to replay safely. Its outcome remains unknown. Refresh the computer; no new request has been created."
        case .unavailable, .rejectedBeforeWrite, .storageBlocked:
            return
        }
    }

    private func send(_ attempt: AidenPeerAttempt) async {
        guard let request = attempt.mutation else {
            mutation.abandonInFlightIfUnsettled(matching: attempt.nonce)
            return
        }
        let visit = visitToken
        defer { mutation.abandonInFlightIfUnsettled(matching: request.mutationId) }
        do {
            let result = try await aidenBotWithin(.seconds(12)) { [transport] in try await transport.mutateBotPeers(request) }
            guard current, visit == visitToken, mutation.isCurrentInFlight(attempt) else { return }
            if let snapshot = result.snapshot { guard snapshot.botId == botID else { throw AidenRemoteClientError.invalidResponse } }
            switch result {
            case let .accepted(snapshot, nonce, _):
                guard nonce == request.mutationId else { throw AidenRemoteClientError.invalidResponse }; settle(snapshot, nonce: nonce)
            case let .rejected(code, _, snapshot):
                if let snapshot { try apply(snapshot, as: .refused(with: snapshot)) }
                let resolution = mutation.resolveRejection(matching: request.mutationId, isUncertainOutcome: code == .unavailable) { settlingID in
                    persistStore(pending: nil, settling: settlingID)
                }
                guard resolution != .superseded else { return }
                if code == .conflict { send(.conflicted) }
                if case .clearedDefiniteRefusal(let storageBlocked) = resolution, storageBlocked { return }
                message = resolution == .retainedUncertain
                    ? "The computer may have saved this change. Refresh or retry the same request before making another change."
                    : "This change wasn’t saved. Refresh and review the current settings. Your draft is kept."
            }
        } catch {
            guard current, visit == visitToken else { return }
            let resolution = mutation.resolveFailure(matching: request.mutationId, error: error) { settlingID in
                persistStore(pending: nil, settling: settlingID)
            }
            switch resolution {
            case .superseded:
                return
            case let .clearedDefiniteRefusal(storageBlocked):
                if !storageBlocked {
                    message = "This change wasn’t saved. Your draft is kept."
                }
            case .retainedUncertain:
                message = "The outcome is unknown. Your exact change is kept for refresh or same-request retry."
            }
        }
    }

    private func settle(_ snapshot: AidenPeerSettings, nonce: UUID) {
        // Pair changes do not save the separately authored routing description.
        // Capture the action before clearing its durable receipt, including GET recovery.
        let descriptionWasSaved = pending?.mutation?.action == .describe
        let hasDraft = baseline.map { draft != $0.routingDescription } ?? false
        let overlappingDescription = !descriptionWasSaved && hasDraft && baseline?.routingDescription != snapshot.routingDescription
        send(.saved(snapshot, reviewsDraft: overlappingDescription))
        if descriptionWasSaved || !hasDraft { shownDraft = snapshot.routingDescription }
        _ = mutation.settle(matching: nonce) { settlingID in
            persistStore(pending: nil, settling: settlingID)
        }
    }

    private func persistDraft() {
        let currentPending = mutation.pending
        if persistStore(pending: currentPending) == .storageFailed {
            mutation.recordStorageFailure()
        }
    }

    private func persistStore(pending: AidenPeerAttempt?, settling nonce: UUID? = nil) -> AidenDurablePendingMutation<AidenPeerAttempt>.PersistOutcome {
        guard let store, let scope else { return .saved }
        // Invalid drafts stay in memory; they never replace a valid durable draft.
        guard (try? AidenPeerWire.text(draft, scalars: 1000, bytes: 2048, empty: true)) != nil else { return .rejectedBeforeWrite }
        do {
            try store.save(.init(baseline: baseline, draft: baseline == nil ? nil : draft, attempt: pending), scope: scope, settling: nonce, generation: storageGeneration)
            return .saved
        } catch {
            let failure = error as NSError; persistenceFailure = "\(failure.domain):\(failure.code)"
            message = "This phone couldn’t safely retain the change. New changes are blocked until its saved state is recovered."
            return .storageFailed
        }
    }
}

@MainActor @Observable
final class AidenBotPeerExchangeModel {
    let botID: String; let exchangeID: String
    private let transport: any AidenBotPeersTransport
    private let isCurrent: @MainActor () -> Bool; private let mayWrite: @MainActor () -> Bool
    private let store: AidenBotPeerControlStore?; private let scope: AidenBotPeerControlStore.Scope?; private let storageGeneration: String?
    private var mutation: AidenDurablePendingMutation<AidenPeerAttempt>
    private(set) var detail: AidenPeerExchangeDetail?; private(set) var evidence: AidenPeerEvidence?
    private(set) var loading = false; private(set) var needsRefresh = false; var message: String?
    private var active = true
    @ObservationIgnored private var page = AidenBotVisitMachine()
    @ObservationIgnored private var evidenceRead = AidenReadPhase<AidenPeerEvidence>()
    @ObservationIgnored private(set) var persistenceFailure: String?
    /// A protected pending receipt must have been observed in this foreground visit.
    private var protectedPendingNonce: UUID?

    var pending: AidenPeerAttempt? { mutation.pending }
    var busy: Bool { mutation.isInFlight }

    init(botID: String, exchangeID: String, transport: any AidenBotPeersTransport, isCurrent: @escaping @MainActor () -> Bool = { true }, mayWrite: @escaping @MainActor () -> Bool = { true }, store: AidenBotPeerControlStore? = nil, scope: AidenBotPeerControlStore.Scope? = nil) {
        self.botID = botID; self.exchangeID = exchangeID; self.transport = transport; self.isCurrent = isCurrent; self.mayWrite = mayWrite
        self.store = store; self.scope = scope
        let storageGen = scope.flatMap { store?.generation(for: $0) }
        self.storageGeneration = storageGen
        var restored: AidenPeerAttempt?
        var readFailed = false
        var readErrorMessage: String?
        if let store, let scope {
            do { restored = try store.load(scope)?.attempt }
            catch { readFailed = true; readErrorMessage = "This phone couldn’t read its saved Stop. Inspect the computer before making changes." }
        }
        self.mutation = AidenDurablePendingMutation(
            restoredAttempt: restored,
            storageReadFailed: readFailed,
            storageGeneration: storageGen,
            currentStorageGeneration: scope.flatMap { capturedScope in
                store.map { capturedStore in { capturedStore.generation(for: capturedScope) } }
            }
        )
        if let readErrorMessage { message = readErrorMessage }
    }

    private var current: Bool { active && isCurrent() && mutation.storageIsCurrent }
    var canWrite: Bool { current && mayWrite() && mutation.canWrite }
    var hasHostPendingStop: Bool {
        detail?.summary.state == .stopping || detail?.summary.lastStop.map { !$0.state.terminal } == true
    }
    var canStop: Bool { canWrite && !busy && !needsRefresh && pending == nil && !hasHostPendingStop && detail?.summary.canStop == true }
    func setActive(_ value: Bool) {
        guard value != active else { return }
        track(value ? .cameToFront : .left)
        clearEvidence(); protectedPendingNonce = nil
    }
    private func track(_ event: AidenBotVisitMachine.Event) {
        page.handle(event)
        if active != (page.visit != nil) { active = page.visit != nil }
        if loading != (page.read != nil) { loading = page.read != nil }
    }

    func load() async {
        guard current else { return }; track(.readBegan)
        guard let read = page.read else { return }
        defer { track(.readEnded(read)) }
        do { let value = try await transport.botPeerExchange(botId: botID, exchangeId: exchangeID); guard current, page.read == read else { return }; try apply(value, authoritative: true) }
        catch { if current, page.read == read { message = "The exchange couldn’t be loaded. Any pending Stop is kept." } }
    }

    private func apply(_ value: AidenPeerExchangeDetail, authoritative: Bool) throws {
        guard value.id == exchangeID, AidenPeerWire.owns(value.summary, botID: botID) else { throw AidenRemoteClientError.invalidResponse }
        detail = value
        if authoritative { needsRefresh = false }
        guard let nonce = pending?.nonce, let receipt = value.summary.lastStop, receipt.mutationId == nonce else { protectedPendingNonce = nil; return }
        if receipt.state.terminal {
            protectedPendingNonce = nil
            let settled = mutation.settle(matching: nonce) { settlingID in
                persistStore(pending: nil, settling: settlingID)
            }
            if settled {
                message = receipt.state == .blocked ? "Stop was blocked. This exchange remains unfinished; effects have not been undone." : receipt.state == .notRunning ? "No linked work was running." : "The computer acknowledged Stop."
            }
        } else {
            if authoritative { protectedPendingNonce = nonce }
            else { mutation.markUncertain(matching: nonce) }
            message = receipt.state == .requested ? "Stop requested. Waiting for the computer to acknowledge the linked work." : "Stop is uncertain. The exchange has not been reported as cancelled."
        }
    }

    func stop() async {
        guard canStop, let detail else { return }
        let attempt = AidenPeerAttempt(stop: .init(botId: botID, exchangeId: exchangeID, expectedRevision: detail.summary.revision), createdAt: Date())
        guard mutation.begin(attempt, persist: { persistStore(pending: $0) }) == .started else { return }
        await send(attempt)
    }

    func retry(now: Date = Date()) async {
        guard canWrite, !busy, let pending else { return }
        let age = now.timeIntervalSince(pending.createdAt)
        if age >= AidenDurablePendingMutation<AidenPeerAttempt>.defaultMaxReplayAge {
            protectedPendingNonce = nil
            await load()
        }
        guard self.pending == pending else { return }
        let policy: AidenDurablePendingMutation<AidenPeerAttempt>.ReplayPolicy =
            protectedPendingNonce == pending.nonce ? .nonNegativeAgeOnly : .bounded()
        switch mutation.beginRetry(now: now, policy: policy) {
        case let .started(attempt):
            await send(attempt)
        case .expired:
            message = "This Stop is too old to replay without the computer’s matching pending receipt. Its outcome remains unknown; no new Stop was sent."
        case .unavailable, .rejectedBeforeWrite, .storageBlocked:
            return
        }
    }

    private func send(_ attempt: AidenPeerAttempt) async {
        guard let request = attempt.stop else {
            mutation.abandonInFlightIfUnsettled(matching: attempt.nonce)
            return
        }
        let visit = page.visit
        defer { mutation.abandonInFlightIfUnsettled(matching: request.mutationId) }
        do {
            let result = try await aidenBotWithin(.seconds(12)) { [transport] in try await transport.stopBotPeerExchange(request) }
            guard current, page.visit == visit, mutation.isCurrentInFlight(attempt) else { return }
            if let exchange = result.exchange { guard exchange.id == exchangeID, AidenPeerWire.owns(exchange.summary, botID: botID) else { throw AidenRemoteClientError.invalidResponse } }
            switch result {
            case let .accepted(exchange, nonce, _):
                guard nonce == request.mutationId, exchange.summary.lastStop?.mutationId == nonce else { throw AidenRemoteClientError.invalidResponse }
                try apply(exchange, authoritative: false)
            case let .rejected(code, _, exchange):
                needsRefresh = true
                if let exchange { try apply(exchange, authoritative: false) }
                let resolution = mutation.resolveRejection(matching: request.mutationId, isUncertainOutcome: code == .unavailable) { settlingID in
                    persistStore(pending: nil, settling: settlingID)
                }
                guard resolution != .superseded else { return }
                if case .clearedDefiniteRefusal(let storageBlocked) = resolution, storageBlocked { return }
                message = resolution == .retainedUncertain
                    ? "Stop may have been accepted. Refresh or check the same Stop; its original identity is kept."
                    : "Stop wasn’t accepted. Refresh the exchange before trying again."
            }
        } catch {
            guard current, page.visit == visit else { return }
            let resolution = mutation.resolveFailure(matching: request.mutationId, error: error) { settlingID in
                persistStore(pending: nil, settling: settlingID)
            }
            switch resolution {
            case .superseded:
                return
            case let .clearedDefiniteRefusal(storageBlocked):
                if !storageBlocked {
                    message = "Stop wasn’t accepted."
                }
            case .retainedUncertain:
                message = "The Stop outcome is unknown. Refresh or check the same Stop before another action."
            }
        }
    }

    func loadEvidence(_ kind: AidenOpenWorkEvidenceKind) async {
        guard current else { return }
        evidenceRead.clear()
        let read = evidenceRead.begin()
        publishEvidence()
        do {
            let value = try await transport.botPeerEvidence(botId: botID, exchangeId: exchangeID, kind: kind)
            guard current, evidenceRead.isCurrent(read) else { return }
            guard value.exchangeId == exchangeID, value.kind == kind, let detail,
                  value.botId == (kind == .source ? detail.summary.sender.botId : detail.summary.recipient.botId) else { throw AidenRemoteClientError.invalidResponse }
            evidenceRead.finish(read, value)
            publishEvidence()
        } catch {
            let failure = "The computer couldn’t provide this evidence. It may no longer be retained."
            if current, evidenceRead.fail(read, failure) { message = failure }
        }
    }
    func clearEvidence() { evidenceRead.clear(); publishEvidence() }
    private func publishEvidence() { if evidence != evidenceRead.value { evidence = evidenceRead.value } }

    private func persistStore(pending: AidenPeerAttempt?, settling nonce: UUID? = nil) -> AidenDurablePendingMutation<AidenPeerAttempt>.PersistOutcome {
        guard let store, let scope else { return .saved }
        do {
            try store.save(pending == nil ? nil : .init(attempt: pending), scope: scope, settling: nonce, generation: storageGeneration)
            return .saved
        } catch {
            let failure = error as NSError; persistenceFailure = "\(failure.domain):\(failure.code)"
            message = "This phone couldn’t safely retain Stop. New changes are blocked until its saved state is recovered."
            return .storageFailed
        }
    }
}
