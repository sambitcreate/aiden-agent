import Foundation
import Observation

/// The message the Mac hasn't confirmed, and why the phone still holds it.
/// What is on disk, and its `Idempotency-Key`, stay with the coordinator.
struct AidenPendingSendMachine: Equatable, Sendable {
    typealias PendingSend = AidenChatDraftStore.PendingSend
    /// Never reused, so a wait that was called off resends nothing.
    typealias WaitID = Int

    enum Hold: Equatable, Sendable {
        /// It may have reached the Mac.
        case unconfirmed
        /// Refused as busy; it goes out again when the wait ends.
        case waiting(WaitID)
        /// Refused as busy, and not on its way again.
        case refusedBusy
    }

    enum State: Equatable, Sendable {
        case none
        case held(PendingSend, Hold)
    }

    enum Event: Equatable, Sendable {
        case loaded(PendingSend?)
        /// On disk, and about to leave.
        case saved(PendingSend)
        /// `fresh` replaces the refused one. Without a delay only the person can
        /// send it again: the pairing that authorized it is gone.
        case refusedAsBusy(fresh: PendingSend, resendAfter: Duration?)
        case delayPassed(WaitID)
        /// A person's own send, Retry or Dismiss replaces a scheduled resend.
        case personActed
        /// Accepted, refused for good, or dismissed.
        case settled
    }

    enum Effect: Equatable, Sendable {
        case startTimer(WaitID, Duration)
        case cancelTimer
        case resend
    }

    static let maxResends = 3

    private(set) var state: State = .none
    /// Resends in a row since the Mac last took or refused one for good, or the
    /// person stepped in.
    private(set) var resends = 0
    private var lastWaitID: WaitID = 0

    var pendingSend: PendingSend? {
        if case .held(let pending, _) = state { return pending }
        return nil
    }

    var waitID: WaitID? {
        if case .held(_, .waiting(let id)) = state { return id }
        return nil
    }

    var isRefusedBusy: Bool {
        if case .held(_, .refusedBusy) = state { return true }
        return false
    }

    mutating func handle(_ event: Event) -> [Effect] {
        switch (event, state) {
        case (.delayPassed(let id), .held(let pending, .waiting(let current))):
            guard id == current else { return [] }
            // The Mac refused this one, and the resend may find no connection to
            // leave by. Only saving it to go out again makes it unconfirmed.
            state = .held(pending, .refusedBusy)
            return [.resend]
        case (.delayPassed, .none), (.delayPassed, .held(_, .unconfirmed)), (.delayPassed, .held(_, .refusedBusy)):
            return []
        case (.loaded(let pending), .none), (.loaded(let pending), .held):
            return move(to: pending.map { .held($0, .unconfirmed) } ?? .none)
        case (.saved(let pending), .none), (.saved(let pending), .held):
            return move(to: .held(pending, .unconfirmed))
        case (.refusedAsBusy(let fresh, let delay), .none), (.refusedAsBusy(let fresh, let delay), .held):
            guard let delay, resends < Self.maxResends else { return move(to: .held(fresh, .refusedBusy)) }
            resends += 1
            lastWaitID += 1
            return move(to: .held(fresh, .waiting(lastWaitID))) + [.startTimer(lastWaitID, delay)]
        case (.personActed, .none):
            resends = 0
            return []
        case (.personActed, .held(let pending, _)):
            resends = 0
            return move(to: .held(pending, .unconfirmed))
        case (.settled, .none), (.settled, .held):
            resends = 0
            return move(to: .none)
        }
    }

    private mutating func move(to next: State) -> [Effect] {
        let wasWaiting = waitID != nil
        state = next
        return wasWaiting ? [.cancelTimer] : []
    }
}

/// Coordinates durable pending-send recovery and automatic 429 retry backoff
/// with `AidenChatDraftStore`.
///
/// Extracted from `AidenChatViewModel.swift` so the 9-term `canRetrySend`
/// predicate, bounded automatic 429 retry budget (`maxRateLimitedSendRetries`),
/// recovery copy, and draft-store settlement are isolated in one observable
/// sub-machine.
@MainActor
@Observable
final class AidenPendingSendCoordinator {
    /// A send the Mac refused with a retryable 429 is sent again on its own
    /// after the server's delay, this many times in a row before Retry is
    /// left to the person.
    static let maxRateLimitedSendRetries = AidenPendingSendMachine.maxResends

    /// All host-side gates combined with `pendingSend` to form the 9-term
    /// `canRetrySend` predicate.
    struct RetryEligibilityInputs: Equatable, Sendable {
        let isConnected: Bool
        let isOwnerLive: Bool
        let isStarting: Bool
        let isSubmittingRunInput: Bool
        let isRestoringStream: Bool
        let hasActiveStream: Bool
        let isStreaming: Bool
    }

    private let draftStore: AidenChatDraftStore
    private(set) var pendingSend: AidenChatDraftStore.PendingSend?
    private(set) var sendRecoveryError: String?
    /// The Mac was busy and the saved send will go out again on its own.
    private(set) var isWaitingToRetryRateLimitedSend = false
    /// The Mac refused the saved send with a retryable 429 and no automatic
    /// resend is coming. Nothing was appended, so Retry is safe.
    private(set) var isPendingSendRefusedBecauseBusy = false

    @ObservationIgnored private var turnAttempts = AidenTurnAttemptTracker()
    @ObservationIgnored private var machine = AidenPendingSendMachine()
    @ObservationIgnored private var resendTimer = AidenTaskSlot<AidenPendingSendMachine.WaitID>()
    @ObservationIgnored private var onResend: (@MainActor () async -> Void)?
    var rateLimitedSendRetries: Int { machine.resends }

    /// Waits out a retryable 429 before sending again; tests shorten it.
    @ObservationIgnored var rateLimitedSendRetrySleep: @Sendable (Duration) async throws -> Void = {
        try await Task.sleep(for: $0)
    }

    init(draftStore: AidenChatDraftStore) {
        self.draftStore = draftStore
    }

    deinit {
        resendTimer.task?.cancel()
    }

    /// Returns whether the saved send goes out again now.
    @discardableResult
    private func handle(_ event: AidenPendingSendMachine.Event) -> Bool {
        let effects = machine.handle(event)
        if pendingSend != machine.pendingSend { pendingSend = machine.pendingSend }
        let isWaiting = machine.waitID != nil
        if isWaitingToRetryRateLimitedSend != isWaiting { isWaitingToRetryRateLimitedSend = isWaiting }
        if isPendingSendRefusedBecauseBusy != machine.isRefusedBusy { isPendingSendRefusedBecauseBusy = machine.isRefusedBusy }
        for effect in effects {
            switch effect {
            case .cancelTimer:
                resendTimer.cancel()
            case .startTimer(let id, let delay):
                let sleep = rateLimitedSendRetrySleep
                resendTimer.start(id) { [weak self] in
                    do { try await sleep(delay) } catch { return }
                    await self?.delayPassed(id)
                }
            case .resend:
                break
            }
        }
        return effects.contains(.resend)
    }

    private func delayPassed(_ id: AidenPendingSendMachine.WaitID) async {
        guard !Task.isCancelled, resendTimer.finish(id), handle(.delayPassed(id)) else { return }
        await onResend?()
    }

    /// The 9-term retry eligibility predicate:
    /// 1. `pendingSend != nil`
    /// 2. `pendingSend.canRetry(at: now)`
    /// 3. `isConnected`
    /// 4. `isOwnerLive`
    /// 5. `!isStarting`
    /// 6. `!isSubmittingRunInput`
    /// 7. `!isRestoringStream`
    /// 8. `pendingSend.streamId != nil || !hasActiveStream`
    /// 9. `pendingSend.streamId != nil || !isStreaming`
    func canRetry(inputs: RetryEligibilityInputs, now: Date = Date()) -> Bool {
        guard let pendingSend, pendingSend.canRetry(at: now) else { return false }
        return inputs.isConnected
            && inputs.isOwnerLive
            && !inputs.isStarting
            && !inputs.isSubmittingRunInput
            && !inputs.isRestoringStream
            && (pendingSend.streamId != nil || (!inputs.hasActiveStream && !inputs.isStreaming))
    }

    func recoveryMessage(
        isStarting: Bool,
        isSubmittingRunInput: Bool,
        now: Date = Date()
    ) -> String? {
        if let sendRecoveryError { return sendRecoveryError }
        guard let pendingSend, !isStarting, !isSubmittingRunInput else { return nil }
        if isWaitingToRetryRateLimitedSend {
            return "Aiden Agent is busy. Your message will be sent again in a moment."
        }
        if isPendingSendRefusedBecauseBusy, pendingSend.canRetry(at: now) {
            return "Aiden Agent is still busy. Your message wasn’t sent; try again in a moment."
        }
        return pendingSend.canRetry(at: now)
            ? "Couldn’t confirm delivery. Retry uses the same saved request within its safe retry window."
            : "Couldn’t confirm delivery. The retry window has ended. Check the conversation on your computer before sending another message."
    }

    /// Restores any persisted pending send for `session` and `deviceId`.
    func load(session: AidenChatDraftStore.Session, deviceId: String) async {
        do {
            handle(.loaded(try await draftStore.loadPendingSend(session: session, deviceId: deviceId)))
        } catch {
            sendRecoveryError = "The saved send could not be read. Check the conversation on your computer before dismissing it and sending again."
        }
    }

    /// Mints or reuses a stable `Idempotency-Key` for a fresh turn send. The
    /// Agent Slider fields record, once, what the send asks the chat to keep.
    func makeTurnAttempt(
        deviceId: String,
        request: AidenTurnStart,
        attachments: [AidenAttachmentReference],
        keepsSelection: Bool? = nil,
        startsWhereNewChatsStart: Bool? = nil,
        newChatStart: AidenChatModelSelection? = nil,
        now: Date = Date()
    ) -> AidenChatDraftStore.PendingSend {
        AidenChatDraftStore.PendingSend(
            deviceId: deviceId,
            request: request,
            key: turnAttempts.key(for: request),
            createdAt: now,
            attachments: attachments,
            keepsSelection: keepsSelection,
            startsWhereNewChatsStart: startsWhereNewChatsStart,
            newChatStart: newChatStart
        )
    }

    /// Persists `attempt` before transmission. Does not adopt `attempt` into
    /// `pendingSend` until the caller verifies the owner is still live.
    func persistBeforeSend(
        _ attempt: AidenChatDraftStore.PendingSend,
        session: AidenChatDraftStore.Session
    ) async throws {
        try await draftStore.savePendingSend(attempt, session: session)
    }

    /// Adopts a persisted attempt as the active pending send and clears any
    /// prior busy-exhausted banner.
    func adoptPersistedAttempt(_ attempt: AidenChatDraftStore.PendingSend) {
        handle(.saved(attempt))
    }

    /// Called when a person manually starts a send or Retry, superseding any
    /// scheduled automatic resend.
    func cancelAutomaticRetryForManualAction() {
        handle(.personActed)
    }

    /// Clears pending state once the Mac accepted the turn or run input.
    func markAccepted(resetTurnAttempts: Bool = true) {
        handle(.settled)
        if resetTurnAttempts { turnAttempts.reset() }
    }

    /// Settles and clears a pending send after a definitive server refusal.
    func settleDefinitiveRefusal(
        key: UUID,
        session: AidenChatDraftStore.Session
    ) async {
        await draftStore.settlePendingSend(key: key, session: session)
        handle(.settled)
        turnAttempts.reset()
    }

    /// Settles and clears a pending send after the machine's credential was revoked.
    func clearAfterRevocation(
        key: UUID,
        session: AidenChatDraftStore.Session?
    ) async {
        if let session {
            await draftStore.settlePendingSend(key: key, session: session)
        }
        handle(.settled)
    }

    /// Discards the saved pending send from disk and clears recovery state.
    func discard(session: AidenChatDraftStore.Session) async throws {
        handle(.personActed)
        try await draftStore.savePendingSend(nil, session: session)
        handle(.settled)
        sendRecoveryError = nil
        turnAttempts.reset()
    }

    /// The Mac refused `attempt` with a retryable 429 before running it, and
    /// settled its Idempotency-Key as rejected, so that key cannot be sent
    /// again. The same request is saved again under a fresh key, keeping what
    /// the send asked the chat to keep, and sent once the server's delay has
    /// passed. `onReplaced` hears the fresh key as soon as it is minted.
    /// Returns `false` when the fresh attempt could not be saved, leaving the
    /// failure terminal.
    func scheduleRateLimitedSendRetry(
        replacing attempt: AidenChatDraftStore.PendingSend,
        error: AidenRemoteClientError,
        session: AidenChatDraftStore.Session,
        isContextLive: @MainActor () -> Bool,
        now: Date = Date(),
        onReplaced: @MainActor (_ freshKey: UUID) -> Void = { _ in },
        onRetry: @escaping @MainActor () async -> Void
    ) async -> Bool {
        await draftStore.settlePendingSend(key: attempt.key, session: session)
        turnAttempts.reset()
        let fresh = AidenChatDraftStore.PendingSend(
            deviceId: attempt.deviceId,
            request: attempt.request,
            key: turnAttempts.key(for: attempt.request),
            createdAt: now,
            attachments: attempt.attachments,
            keepsSelection: attempt.keepsSelection,
            startsWhereNewChatsStart: attempt.startsWhereNewChatsStart,
            newChatStart: attempt.newChatStart
        )
        onReplaced(fresh.key)
        do {
            try await draftStore.savePendingSend(fresh, session: session)
        } catch {
            turnAttempts.reset()
            return false
        }
        onResend = onRetry
        let delay: Duration = error.serverRetryAfterSeconds.map { .seconds($0) }
            ?? .milliseconds(AidenTerminalReconciliation.retryDelayMilliseconds(attempt: machine.resends))
        // The resend belongs to the pairing that authorized this message; a
        // re-pair while the record was being saved leaves Retry to the person.
        handle(.refusedAsBusy(fresh: fresh, resendAfter: isContextLive() ? delay : nil))
        return true
    }
}
