import Foundation
import Observation

protocol AidenBotOpenWorkTransport: Sendable {
    func botOpenWork(botId: String) async throws -> AidenOpenWorkSnapshot
    func mutateBotOpenWork(botId: String, mutation: AidenOpenWorkMutation) async throws -> AidenOpenWorkResult
    func botOpenWorkEvidence(botId: String, itemId: String, kind: AidenOpenWorkEvidenceKind) async throws -> AidenOpenWorkEvidence
}
extension AidenRemoteClient: AidenBotOpenWorkTransport {}

struct AidenOpenWorkDraft: Codable, Equatable {
    var title = ""
    var note = ""
    var state: AidenOpenWorkState = .open
    var waitingReason = ""
    init() {}
    init(item: AidenOpenWorkItem) {
        title = item.title; note = item.note; state = item.state; waitingReason = item.waitingReason ?? ""
    }
    var patch: AidenOpenWorkPatch {
        .init(title: title.trimmingCharacters(in: .whitespacesAndNewlines), note: note, state: state,
              waitingReason: state == .waiting ? waitingReason.trimmingCharacters(in: .whitespacesAndNewlines) : nil)
    }
    var valid: Bool { (try? patch.validate()) != nil }
}

struct AidenOpenWorkAttempt: Codable, Equatable {
    let mutation: AidenOpenWorkMutation
    let itemID: String?
    let consumesDraft: Bool
    let createdAt: Date
}

extension AidenOpenWorkAttempt: AidenDurablePendingAttempt {
    var pendingAttemptID: UUID? { mutation.mutationId }
    var pendingAttemptCreatedAt: Date { createdAt }
}

protocol AidenBotDraftedItem: Equatable, Identifiable, Sendable where ID == String {
    var revision: String { get }
}
extension AidenOpenWorkItem: AidenBotDraftedItem {}

/// What an unsaved draft is for, and whether the Mac's copy is still the one it
/// started from. Shared by Open work and Watches. Every list the Mac sends is
/// compared again, so a review ends by itself when the copies match. The
/// draft's text stays with the owner, which has one unless this is `none`.
struct AidenBotItemDraftMachine<Item: AidenBotDraftedItem>: Equatable, Sendable {
    enum Standing: Equatable, Sendable {
        case current
        case changed(Item)
        case removed
    }

    enum State: Equatable, Sendable {
        case none
        /// A new item. Open work adds to a revision of its list; Watches don't.
        case adding(listRevision: String?, needsReview: Bool)
        case editing(Item, Standing)
    }

    enum Event: Equatable, Sendable {
        case began(Item?, listRevision: String?)
        case listed([Item], revision: String?)
        /// An add was refused because the list had moved on.
        case addRefused
        /// The person keeps their draft on the Mac's latest copy.
        case keptWithLatest(listRevision: String?)
        /// A change to an item, made outside its draft, was saved over `revision`.
        case itemSaved(Item, over: String)
        /// Discarded, saved, or its item was deleted from here.
        case ended
    }

    enum Effect: Equatable, Sendable {
        case persist
    }

    private(set) var state: State

    init(restoring item: Item?, listRevision: String?, hasDraft: Bool) {
        state = if !hasDraft { .none } else { Self.start(item, listRevision: listRevision) }
    }

    var base: Item? {
        if case .editing(let item, _) = state { return item }
        return nil
    }

    /// The revision a save is sent against.
    var revision: String? {
        switch state {
        case .none: nil
        case .adding(let listRevision, _): listRevision
        case .editing(let item, _): item.revision
        }
    }

    var conflict: Item? {
        if case .editing(_, .changed(let latest)) = state { return latest }
        return nil
    }

    var wasRemoved: Bool {
        if case .editing(_, .removed) = state { return true }
        return false
    }

    var addNeedsReview: Bool {
        if case .adding(_, needsReview: true) = state { return true }
        return false
    }

    mutating func handle(_ event: Event) -> [Effect] {
        switch (event, state) {
        case (.began(let item, let listRevision), _):
            state = Self.start(item, listRevision: listRevision)
            return []

        case (.listed, .none):
            return []
        case (.listed(_, let latest), .adding(let listRevision, _)):
            state = .adding(listRevision: listRevision, needsReview: latest != listRevision)
            return []
        case (.listed(let items, _), .editing(let item, _)):
            let latest = items.first { $0.id == item.id }
            // Other facts about an item can change at the same revision.
            state = switch latest {
            case nil: .editing(item, .removed)
            case let latest? where latest.revision == item.revision: .editing(latest, .current)
            case let latest?: .editing(item, .changed(latest))
            }
            return []

        case (.addRefused, .adding(let listRevision, _)):
            state = .adding(listRevision: listRevision, needsReview: true)
            return []

        case (.keptWithLatest(let listRevision), .adding):
            state = .adding(listRevision: listRevision, needsReview: false)
            return [.persist]
        case (.keptWithLatest, .editing(_, .changed(let latest))):
            state = .editing(latest, .current)
            return [.persist]

        case (.itemSaved(let saved, let revision), .editing(let item, let standing)):
            guard saved.id == item.id else { return [] }
            state = switch standing {
            // Saved over another copy than the draft's, so it carries changes
            // the person hasn't reviewed.
            case _ where revision != item.revision: .editing(item, .changed(saved))
            case .current: .editing(saved, .current)
            // A list can show the change before its own answer comes, or what
            // came after it.
            case .changed(let latest) where latest.revision == saved.revision: .editing(saved, .current)
            case .changed, .removed: .editing(saved, standing)
            }
            return []
        case (.itemSaved, .none), (.itemSaved, .adding):
            return []

        case (.ended, _):
            state = .none
            return []

        case (.addRefused, .none), (.addRefused, .editing),
             (.keptWithLatest, .none), (.keptWithLatest, .editing(_, .current)), (.keptWithLatest, .editing(_, .removed)):
            AidenMachineTrace.refused(event, in: state, by: Self.self)
            return []
        }
    }

    private static func start(_ item: Item?, listRevision: String?) -> State {
        item.map { .editing($0, .current) } ?? .adding(listRevision: listRevision, needsReview: false)
    }
}

@MainActor
@Observable
final class AidenBotOpenWorkModel {
    let botID: String
    private let transport: any AidenBotOpenWorkTransport
    private let isCurrent: @MainActor () -> Bool
    private let mayWrite: @MainActor () -> Bool
    private let store: AidenBotOpenWorkDraftStore?
    private let scope: AidenBotOpenWorkDraftStore.Scope?
    private var mutation: AidenDurablePendingMutation<AidenOpenWorkAttempt>
    private(set) var snapshot: AidenOpenWorkSnapshot?
    private(set) var isLoading = false
    private var isSending = false
    private(set) var loadError: String?
    /// Something the person has to know before they go on.
    var message: String?
    /// The last change the computer confirmed.
    private(set) var confirmation: AidenBotConfirmation?
    var draft: AidenOpenWorkDraft? { get { shownDraft } set { shownDraft = newValue; persistDraft() } }
    private var shownDraft: AidenOpenWorkDraft?
    private(set) var baseline: AidenOpenWorkItem?
    private(set) var draftRevision: String?
    private(set) var conflict: AidenOpenWorkItem?
    private(set) var wasRemoved = false
    private(set) var addNeedsReview = false
    private(set) var evidence: AidenOpenWorkEvidence?
    private(set) var evidenceError: String?
    private(set) var isLoadingEvidence = false
    @ObservationIgnored private var review: AidenBotItemDraftMachine<AidenOpenWorkItem>
    /// The list itself is `snapshot`, which a change's answer also updates.
    @ObservationIgnored private var listRead = AidenReadPhase<Void>()
    @ObservationIgnored private var evidenceRead = AidenReadPhase<AidenOpenWorkEvidence>()

    var isBusy: Bool { isSending || mutation.isInFlight }
    var uncertain: Bool { mutation.isUncertain }

    init(botID: String, transport: any AidenBotOpenWorkTransport,
         isCurrent: @escaping @MainActor () -> Bool = { true }, mayWrite: @escaping @MainActor () -> Bool = { true },
         store: AidenBotOpenWorkDraftStore? = nil, scope: AidenBotOpenWorkDraftStore.Scope? = nil) {
        self.botID = botID; self.transport = transport; self.isCurrent = isCurrent; self.mayWrite = mayWrite
        self.store = store; self.scope = scope
        let restored = aidenRestoreBotControl(
            load: { try store.flatMap { s in try scope.flatMap { try s.load($0) } } },
            attempt: { $0.attempt },
            readErrorMessage: "This phone couldn’t read its saved Open work request. Inspect the computer before making changes."
        )
        self.mutation = restored.mutation
        let retained = restored.state
        self.review = AidenBotItemDraftMachine(restoring: retained?.baseline, listRevision: retained?.draftRevision, hasDraft: retained?.draft != nil)
        shownDraft = retained?.draft; baseline = review.base; draftRevision = review.revision
        if let readErrorMessage = restored.message { message = readErrorMessage }
    }

    var canWrite: Bool { isCurrent() && mayWrite() && snapshot != nil && mutation.canWrite }
    var canMutate: Bool { canWrite && !isBusy && !uncertain }
    var canEditDraft: Bool { canMutate }
    var canSave: Bool {
        canEditDraft && draft?.valid == true && draftRevision != nil && conflict == nil && !wasRemoved && !addNeedsReview
            && baseline?.hasPendingStop != true
    }
    var isCheckingStop: Bool { uncertain && mutation.pending?.mutation.action.isStop == true }
    /// Close enough to the computer's limits to mention them.
    var isNearLimit: Bool {
        let items = snapshot?.items ?? []
        let active = items.filter { $0.state.isActive }.count
        return active >= 50 || items.count - active >= 110
    }
    var countSummary: String {
        let count = snapshot?.items.filter { $0.state.isActive }.count ?? 0
        return count == 1 ? "1 active item" : "\(count) active items"
    }

    func load() async {
        guard isCurrent() else { return }
        let read = listRead.begin()
        publishListRead()
        defer { listRead.cancel(read); publishListRead() }
        do {
            let loaded = try await transport.botOpenWork(botId: botID)
            guard isCurrent(), loaded.botId == botID, listRead.finish(read, ()) else { return }
            apply(loaded)
        } catch {
            guard isCurrent() else { return }
            listRead.fail(read, "Open work couldn’t be loaded. Connect to your paired computer and try again.")
        }
    }

    private func publishListRead() {
        if isLoading != listRead.isLoading { isLoading = listRead.isLoading }
        if loadError != listRead.failure { loadError = listRead.failure }
    }

    private func apply(_ loaded: AidenOpenWorkSnapshot) {
        // Revisions describe stored metadata; execution can change at equal revision.
        snapshot = loaded
        send(.listed(loaded.items, revision: loaded.revision))
        reconcile(loaded)
    }

    private func send(_ event: AidenBotItemDraftMachine<AidenOpenWorkItem>.Event) {
        let effects = review.handle(event)
        if baseline != review.base { baseline = review.base }
        if draftRevision != review.revision { draftRevision = review.revision }
        if conflict != review.conflict { conflict = review.conflict }
        if wasRemoved != review.wasRemoved { wasRemoved = review.wasRemoved }
        if addNeedsReview != review.addNeedsReview { addNeedsReview = review.addNeedsReview }
        for effect in effects {
            switch effect {
            case .persist: persistDraft()
            }
        }
    }

    func begin(item: AidenOpenWorkItem? = nil) {
        guard !isBusy, !uncertain, let snapshot else { return }
        send(.began(item, listRevision: snapshot.revision))
        draft = item.map(AidenOpenWorkDraft.init) ?? AidenOpenWorkDraft()
    }

    /// Whether the draft holds anything Back should keep.
    var hasChanges: Bool {
        guard let draft else { return false }
        return draft != (baseline.map(AidenOpenWorkDraft.init) ?? AidenOpenWorkDraft())
    }

    /// The editor closed. A draft nobody changed is not worth keeping.
    func leave() {
        if !hasChanges, conflict == nil { discardDraft() }
    }

    func discardDraft() {
        guard !isBusy, !uncertain else { return }
        send(.ended)
        draft = nil
    }

    func useLatestRevision() {
        guard canEditDraft, let snapshot else { return }
        send(.keptWithLatest(listRevision: snapshot.revision))
    }

    func saveDraft() async {
        guard canSave, let draft, let draftRevision else { return }
        let mutationRequest: AidenOpenWorkMutation
        do {
            if let baseline {
                mutationRequest = try .init(action: .edit, expectedRevision: draftRevision, id: baseline.id, patch: draft.patch)
            } else {
                mutationRequest = try .init(action: .add, expectedRevision: draftRevision, title: draft.patch.title, note: draft.note)
            }
        } catch { return }
        await beginNew(.init(mutation: mutationRequest, itemID: baseline?.id, consumesDraft: true, createdAt: Date()))
    }

    func setState(_ item: AidenOpenWorkItem, _ state: AidenOpenWorkState) async {
        guard canMutate, !item.hasPendingStop, state != .waiting,
              let mutationRequest = try? AidenOpenWorkMutation(action: .edit, expectedRevision: item.revision, id: item.id,
                patch: .init(state: state)) else { return }
        await beginNew(.init(mutation: mutationRequest, itemID: item.id, consumesDraft: false, createdAt: Date()))
    }

    func act(_ action: AidenOpenWorkMutation.Action, on item: AidenOpenWorkItem) async {
        guard canMutate, !item.hasPendingStop, action == .dismiss || action.isStop,
              !action.isStop || item.execution.canStop,
              let mutationRequest = try? AidenOpenWorkMutation(action: action, expectedRevision: item.revision, id: item.id) else { return }
        await beginNew(.init(mutation: mutationRequest, itemID: item.id, consumesDraft: false, createdAt: Date()))
    }

    func undo(_ option: AidenOpenWorkUndo, now: Date = Date()) async {
        guard canMutate, option.isAvailable(at: now), snapshot?.undo.contains(option) == true,
              let item = snapshot?.items.first(where: { $0.id == option.itemId }), !item.hasPendingStop,
              let mutationRequest = try? AidenOpenWorkMutation(action: .undo, expectedRevision: option.expectedRevision, undoOf: option.mutationId) else { return }
        await beginNew(.init(mutation: mutationRequest, itemID: option.itemId, consumesDraft: false, createdAt: Date()))
    }

    func retryPending(now: Date = Date()) async {
        guard canWrite, !isBusy, let attempt = mutation.pending else { return }
        let policy: AidenDurablePendingMutation<AidenOpenWorkAttempt>.ReplayPolicy =
            attempt.mutation.action.isStop ? .unrestricted : .bounded()
        switch mutation.beginRetry(now: now, policy: policy, persist: { persistStore(attempt: $0) }) {
        case let .started(command):
            await dispatch(command)
        case .expired:
            message = "This request’s outcome is still unknown. Inspect Open work on your computer before making another change."
        case .storageBlocked:
            message = "This phone couldn’t safely retain the request. No new request was sent."
        case .unavailable, .rejectedBeforeWrite:
            return
        }
    }

    private func beginNew(_ command: AidenOpenWorkAttempt) async {
        guard canWrite, !isBusy else { return }
        switch mutation.begin(command, persist: { persistStore(attempt: $0) }) {
        case .started:
            confirmation = nil
            await dispatch(command)
        case .storageBlocked:
            message = "This phone couldn’t safely retain the request. No new request was sent."
        case .unavailable, .rejectedBeforeWrite:
            return
        }
    }

    private func dispatch(_ command: AidenOpenWorkAttempt) async {
        let nonce = command.mutation.mutationId
        isSending = true
        // A list read sent before the change says nothing about it.
        listRead.void()
        publishListRead()
        defer {
            mutation.abandonInFlightIfUnsettled(matching: nonce)
            isSending = false
        }
        do {
            let result = try await transport.mutateBotOpenWork(botId: botID, mutation: command.mutation)
            guard isCurrent(), mutation.isCurrentInFlight(matching: nonce) else { return }
            guard result.snapshot == nil || result.snapshot?.botId == botID else { throw AidenRemoteClientError.invalidResponse }
            switch result {
            case let .accepted(receipt):
                guard receipt.mutationId == nonce,
                      receipt.itemId == nil || command.itemID == nil || receipt.itemId == command.itemID,
                      receipt.stop == nil || command.mutation.action.isStop else { throw AidenRemoteClientError.invalidResponse }
                if command.mutation.action.isStop {
                    if let stop = receipt.stop, stop.state.isTerminal {
                        if settle(command) { said(stop, asked: true) }
                    } else {
                        mutation.markUncertain(matching: nonce)
                        message = receipt.stop?.description ?? "Stop is awaiting acknowledgement. Check the same request to confirm its outcome."
                    }
                } else {
                    if settle(command) { confirm(command) }
                }
                apply(receipt.snapshot)
            case let .rejected(refusal):
                let resolution = mutation.resolveRejection(matching: nonce, isUncertainOutcome: refusal.code == .unavailable) { settlingID in
                    persistStore(attempt: nil, settling: settlingID)
                }
                guard resolution != .superseded else { return }
                if case let .clearedDefiniteRefusal(blocked) = resolution {
                    if refusal.code == .stale, command.mutation.action == .add { send(.addRefused) }
                    if !blocked { message = refusal.code.explanation }
                } else {
                    message = refusal.code.explanation
                }
                if let snapshot = refusal.snapshot { apply(snapshot) }
            }
        } catch {
            guard isCurrent() else { return }
            let resolution = mutation.resolveFailure(matching: nonce, error: error) { settlingID in
                persistStore(attempt: nil, settling: settlingID)
            }
            switch resolution {
            case .superseded:
                return
            case .retainedUncertain:
                message = "The computer may have accepted this request. Check its state or retry the exact same request. Your draft is kept."
            case let .clearedDefiniteRefusal(blocked):
                if !blocked {
                    message = "This change wasn’t confirmed. Refresh and review Open work before trying again. Your draft is kept."
                }
            }
        }
        await load()
    }

    /// A Stop that was refused leaves the item as it was, which is a problem to
    /// read; any other answer is done.
    private func said(_ stop: AidenOpenWorkStop, asked: Bool) {
        if stop.state == .blocked {
            message = stop.description
        } else {
            confirmation = AidenBotConfirmation(words: stop.description, haptic: asked ? .actionStopped : nil)
        }
    }

    private func confirm(_ command: AidenOpenWorkAttempt) {
        let finishes = command.mutation.patch?.state == .done
        confirmation = switch command.mutation.action {
        case .undo: AidenBotConfirmation(words: "Change undone.", haptic: .soft)
        case .add: AidenBotConfirmation(words: "Open work saved.", haptic: .success)
        case .edit where finishes || command.consumesDraft: AidenBotConfirmation(words: "Open work saved.", haptic: .success)
        case .edit, .dismiss, .stop, .stopAndDismiss: AidenBotConfirmation(words: "Open work saved.", haptic: .soft)
        }
    }

    @discardableResult
    private func settle(_ command: AidenOpenWorkAttempt, consumeDraft: Bool = true) -> Bool {
        if consumeDraft && command.consumesDraft {
            send(.ended)
            shownDraft = nil
        }
        return mutation.settle(matching: command.mutation.mutationId) { settlingID in
            persistStore(attempt: nil, settling: settlingID)
        }
    }

    private func reconcile(_ loaded: AidenOpenWorkSnapshot) {
        guard mutation.isUncertain, let attempt = mutation.pending else { return }
        if attempt.mutation.action.isReversible,
           let option = loaded.undo.first(where: { $0.mutationId == attempt.mutation.mutationId }),
           attempt.itemID == nil || option.itemId == attempt.itemID {
            if settle(attempt) { confirmation = AidenBotConfirmation(words: "Change saved on your computer.", haptic: nil) }
        } else if attempt.mutation.action.isStop,
                  let item = loaded.items.first(where: { $0.id == attempt.itemID }),
                  let stop = item.lastStop, stop.mutationId == attempt.mutation.mutationId, stop.state.isTerminal {
            if settle(attempt) { said(stop, asked: false) }
        }
        // Undo disappearance and matching text/revisions prove no mutation identity.
    }

    private func persistDraft() {
        let currentAttempt = mutation.pending
        if persistStore(attempt: currentAttempt) == .storageFailed {
            mutation.recordStorageFailure()
        }
    }

    private func persistStore(attempt: AidenOpenWorkAttempt?, settling mutationID: UUID? = nil) -> AidenDurablePendingMutation<AidenOpenWorkAttempt>.PersistOutcome {
        guard isCurrent() else { return .rejectedBeforeWrite }
        guard let store, let scope else { return .saved }
        do {
            try store.save(.init(draft: draft, baseline: baseline, draftRevision: draftRevision, attempt: attempt), scope: scope, settling: mutationID)
            return .saved
        } catch {
            message = "This phone couldn’t retain the Open work draft safely. Inspect the computer before making changes."
            return .storageFailed
        }
    }

    func loadEvidence(item: AidenOpenWorkItem, kind: AidenOpenWorkEvidenceKind) async {
        guard isCurrent() else { return }
        // Another item's evidence, or an earlier failure, goes as soon as this opens.
        evidenceRead.clear()
        let read = evidenceRead.begin()
        publishEvidence()
        defer { evidenceRead.cancel(read); publishEvidence() }
        do {
            let value = try await transport.botOpenWorkEvidence(botId: botID, itemId: item.id, kind: kind)
            guard isCurrent(), evidenceRead.isCurrent(read) else { return }
            guard value.itemId == item.id, value.kind == kind else { throw AidenRemoteClientError.invalidResponse }
            let link = item.links.first { $0.kind.rawValue == kind.rawValue }
            let expectedSubmission = kind == .source ? item.source.submissionId ?? link?.submissionId : item.completion?.result?.submissionId ?? link?.submissionId
            let expectedEntry = kind == .source ? item.source.entryId ?? link?.entryId : item.completion?.result?.entryId ?? link?.entryId
            guard expectedSubmission == nil || value.submissionId == expectedSubmission,
                  expectedEntry == nil || value.entryId == expectedEntry else { throw AidenRemoteClientError.invalidResponse }
            evidenceRead.finish(read, value)
        } catch {
            guard isCurrent() else { return }
            evidenceRead.fail(read, "This retained source or result isn’t available from your computer.")
        }
    }

    func closeEvidence() {
        evidenceRead.clear()
        publishEvidence()
    }

    private func publishEvidence() {
        if evidence != evidenceRead.value { evidence = evidenceRead.value }
        if evidenceError != evidenceRead.failure { evidenceError = evidenceRead.failure }
        if isLoadingEvidence != evidenceRead.isLoading { isLoadingEvidence = evidenceRead.isLoading }
    }
}
