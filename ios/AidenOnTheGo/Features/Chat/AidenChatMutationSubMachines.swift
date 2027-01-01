import Foundation
import Observation

/// Explicit sub-machines extracted from `AidenChatViewModel` for chat-level
/// mutations and authority snapshot reads:
/// - `AidenWorktreeSetupMachine`: revision-53 worktree setup + cancel-after-finish guard
/// - `AidenChatForkAttemptMachine`: idempotent chat fork key retention
/// - `AidenContinueInNewChatAttemptMachine`: idempotent continue-in-new-chat key retention
/// - `AidenApprovalSnapshotFence` / `AidenQuestionSnapshotFence`: monotonic snapshot read fences
@MainActor
struct AidenChatMutationSubMachines {
    let worktreeSetup = AidenWorktreeSetupMachine()
    var forkAttempt = AidenChatForkAttemptMachine()
    var continueInNewChatAttempt = AidenContinueInNewChatAttemptMachine()
    var approvalSnapshots = AidenApprovalSnapshotFence()
    var questionSnapshots = AidenQuestionSnapshotFence()
}

// MARK: - Worktree Setup (contract revision 53)

/// Owns the first-message worktree setup task, its per-text idempotency key,
/// and the `worktreeSetupCanceled` cancel-after-finish guard.
@MainActor
@Observable
final class AidenWorktreeSetupMachine {
    struct Attempt: Equatable, Sendable {
        let text: String
        let idempotencyKey: UUID
    }

    enum Phase: Equatable, Sendable {
        case idle
        case settingUp(attempt: Attempt, canceled: Bool)
    }

    private(set) var phase: Phase = .idle
    @ObservationIgnored private(set) var retainedAttempt: Attempt?
    @ObservationIgnored private var setupTask: Task<AidenChatNewWorktree, Error>?

    deinit {
        setupTask?.cancel()
    }

    var isSettingUp: Bool {
        if case .settingUp = phase { return true }
        return false
    }

    /// True if Cancel was pressed during the active setup. A task that already
    /// finished ignores `Task.cancel()`, so the press is preserved here.
    var isCanceled: Bool {
        if case .settingUp(_, let canceled) = phase { return canceled }
        return false
    }

    /// Reuses the retained key when retrying the exact same prompt text, or
    /// mints a fresh key otherwise.
    @discardableResult
    func begin(for text: String, makeKey: () -> UUID = UUID.init) -> Attempt {
        let attempt: Attempt
        if let existing = retainedAttempt, existing.text == text {
            attempt = existing
        } else {
            attempt = Attempt(text: text, idempotencyKey: makeKey())
            retainedAttempt = attempt
        }
        phase = .settingUp(attempt: attempt, canceled: false)
        return attempt
    }

    /// Stops waiting for the worktree. Preserves the cancel signal even if the
    /// underlying task already resolved before cancellation propagated.
    func cancel() {
        guard case .settingUp(let attempt, _) = phase else { return }
        phase = .settingUp(attempt: attempt, canceled: true)
        setupTask?.cancel()
    }

    /// Evaluates the cancel-after-finish guard once setup completes.
    func shouldThrowCancellationAfterFinish(taskWasCancelled: Bool) -> Bool {
        taskWasCancelled || isCanceled
    }

    /// Records a failed worktree request, spending the retained key only when
    /// `AidenNewWorktreeRetry.spendsKey(_:)` proves the failure is terminal.
    func recordFailure(_ error: Error) {
        if AidenNewWorktreeRetry.spendsKey(error) {
            retainedAttempt = nil
        }
    }

    /// Clears the retained key after the chat has moved into the new worktree.
    func recordMoved() {
        retainedAttempt = nil
    }

    /// Ends the active setup phase without disturbing `retainedAttempt`.
    func endPhase() {
        phase = .idle
        setupTask = nil
    }

    /// Runs a worktree setup operation under this machine's lifecycle, applying
    /// `onMoved` before enforcing the cancel-after-finish guard so a worktree
    /// created just as Cancel was pressed is still adopted while the message
    /// stays unsent.
    ///
    /// Returns `false` if `onMoved` reported that the chat was removed or its
    /// owner context is no longer live (caller should stop immediately).
    func execute(
        text: String,
        makeKey: () -> UUID = UUID.init,
        operation: @escaping @MainActor (UUID) async throws -> AidenChatNewWorktree,
        onMoved: @MainActor (AidenChatNewWorktree) async -> Bool
    ) async throws -> Bool {
        let attempt = begin(for: text, makeKey: makeKey)
        let setup = Task { try await operation(attempt.idempotencyKey) }
        setupTask = setup
        defer { endPhase() }
        let moved: AidenChatNewWorktree
        do {
            moved = try await withTaskCancellationHandler {
                try await setup.value
            } onCancel: {
                setup.cancel()
            }
        } catch {
            recordFailure(error)
            throw error
        }
        let shouldContinue = await onMoved(moved)
        guard shouldContinue else { return false }
        recordMoved()
        if shouldThrowCancellationAfterFinish(taskWasCancelled: setup.isCancelled) {
            throw CancellationError()
        }
        return true
    }
}

// MARK: - Fork & Continue-in-New-Chat Attempt Retention

/// Explicit idempotency-key retention sub-machine for `fork(messageId:action:summaryFocus:)`.
struct AidenChatForkAttemptMachine: Equatable {
    var retained: AidenChatForkAttempt?

    mutating func begin(
        context: AidenRemoteRequestContext,
        request: AidenChatForkAttempt.Request,
        makeKey: () -> UUID = UUID.init
    ) -> AidenChatForkAttempt {
        let attempt = AidenChatForkAttempt.retaining(
            retained,
            context: context,
            request: request,
            makeKey: makeKey
        )
        retained = attempt
        return attempt
    }

    mutating func recordSuccess(_ attempt: AidenChatForkAttempt) {
        if retained == attempt {
            retained = nil
        }
    }

    mutating func recordFailure(_ error: Error, for attempt: AidenChatForkAttempt) {
        if aidenIsCancellation(error) {
            // A cancelled request may already have reached the Mac; keep the key.
            return
        }
        if retained == attempt, !AidenChatForkAttempt.outcomeIsUnknown(after: error) {
            retained = nil
        }
    }
}

/// Explicit idempotency-key retention sub-machine for `continueInNewChat(workspaceId:)`.
struct AidenContinueInNewChatAttemptMachine: Equatable {
    var retained: AidenContinueInNewChatAttempt?

    mutating func begin(
        context: AidenRemoteRequestContext,
        chatId: String,
        revision: String,
        workspaceId: String,
        makeKey: () -> UUID = UUID.init
    ) -> AidenContinueInNewChatAttempt {
        if let existing = retained,
           existing.context == context,
           existing.chatId == chatId,
           existing.revision == revision,
           existing.workspaceId == workspaceId {
            return existing
        }
        let attempt = AidenContinueInNewChatAttempt(
            context: context,
            chatId: chatId,
            revision: revision,
            workspaceId: workspaceId,
            idempotencyKey: makeKey()
        )
        retained = attempt
        return attempt
    }

    mutating func recordSuccess(_ attempt: AidenContinueInNewChatAttempt) {
        if retained == attempt {
            retained = nil
        }
    }

    mutating func recordFailure(_ error: Error, for attempt: AidenContinueInNewChatAttempt) {
        if aidenIsCancellation(error) {
            // A cancelled request may already have reached the computer; keep the key.
            return
        }
        if retained == attempt, !AidenChatForkAttempt.outcomeIsUnknown(after: error) {
            retained = nil
        }
    }
}

// MARK: - Approval Card

/// What stands where a run's approval goes: its card, or the line that says
/// how the person just answered it. An answer on its way to the Mac is not part
/// of this, because the run's next card can come up before that answer lands.
struct AidenApprovalCardMachine: Equatable, Sendable {
    enum State: Equatable, Sendable {
        case empty
        case waiting(AidenPendingApproval)
        case answered(AidenApprovalCardButton)
    }

    enum Event: Equatable, Sendable {
        case shown(AidenPendingApproval)
        case taken
        case answered(AidenApprovalCardButton)
        case answerUnconfirmed
        /// A run started or ended.
        case runChanged
    }

    private(set) var state: State = .empty

    var approval: AidenPendingApproval? {
        if case .waiting(let approval) = state { return approval }
        return nil
    }

    var answeredButton: AidenApprovalCardButton? {
        if case .answered(let button) = state { return button }
        return nil
    }

    mutating func handle(_ event: Event) {
        switch (event, state) {
        case (.shown(let approval), .empty), (.shown(let approval), .waiting), (.shown(let approval), .answered):
            state = .waiting(approval)
        case (.taken, .waiting), (.answerUnconfirmed, .answered), (.runChanged, .answered):
            state = .empty
        case (.answered(let button), .empty), (.answered(let button), .answered):
            state = .answered(button)
        // The run's next card is already up. The line would outlive it, and
        // then seem to say how that one was answered.
        case (.answered, .waiting),
             (.answerUnconfirmed, .empty), (.answerUnconfirmed, .waiting),
             (.runChanged, .empty), (.runChanged, .waiting),
             (.taken, .empty), (.taken, .answered):
            break
        }
    }
}

// MARK: - Approval & Question Snapshot Generation Fences

/// Monotonic fence for `restorePendingApproval` reads, including fallback
/// coalescing so a fallback read never duplicates an identical in-flight read.
struct AidenApprovalSnapshotFence: Equatable {
    struct Token: Equatable {
        let generation: UInt64
        let streamID: String
        let context: AidenRemoteRequestContext
        let expectedApproval: AidenPendingApproval?
        let expectedState: AidenStreamState?
    }

    private(set) var generation: UInt64 = 0
    private(set) var inFlight: Token?

    /// Starts a fenced approval snapshot read. Returns `nil` when `isFallback`
    /// is true and an identical live read is already in flight.
    mutating func begin(
        streamID: String,
        context: AidenRemoteRequestContext,
        pendingApproval: AidenPendingApproval?,
        streamState: AidenStreamState?,
        isFallback: Bool,
        isInFlightContextLive: Bool
    ) -> Token? {
        if isFallback,
           let read = inFlight,
           read.streamID == streamID,
           isInFlightContextLive,
           read.expectedApproval == pendingApproval,
           read.expectedState == streamState {
            return nil
        }
        generation &+= 1
        let token = Token(
            generation: generation,
            streamID: streamID,
            context: context,
            expectedApproval: pendingApproval,
            expectedState: streamState
        )
        inFlight = token
        return token
    }

    /// True only when the snapshot response still matches the current
    /// generation, active stream, expected approval/state, and live context.
    func accepts(
        _ token: Token,
        activeStreamID: String?,
        pendingApproval: AidenPendingApproval?,
        streamState: AidenStreamState?,
        isRemoved: Bool,
        isContextLive: Bool
    ) -> Bool {
        !isRemoved
            && isContextLive
            && activeStreamID == token.streamID
            && token.generation == generation
            && pendingApproval == token.expectedApproval
            && streamState == token.expectedState
    }

    mutating func finish(_ token: Token) {
        if token.generation == generation {
            inFlight = nil
        }
    }
}

/// Monotonic fence for `restorePendingQuestion` reads.
struct AidenQuestionSnapshotFence: Equatable {
    struct Token: Equatable {
        let generation: UInt64
        let streamID: String
        let expectedQuestion: AidenPendingQuestion?
        let expectedState: AidenStreamState?
    }

    private(set) var generation: UInt64 = 0

    mutating func begin(
        streamID: String,
        pendingQuestion: AidenPendingQuestion?,
        streamState: AidenStreamState?
    ) -> Token {
        generation &+= 1
        return Token(
            generation: generation,
            streamID: streamID,
            expectedQuestion: pendingQuestion,
            expectedState: streamState
        )
    }

    func accepts(
        _ token: Token,
        activeStreamID: String?,
        pendingQuestion: AidenPendingQuestion?,
        streamState: AidenStreamState?,
        isContextLive: Bool
    ) -> Bool {
        isContextLive
            && activeStreamID == token.streamID
            && token.generation == generation
            && pendingQuestion == token.expectedQuestion
            && streamState == token.expectedState
    }
}

// MARK: - Owned Stream

/// The run this phone is reading. Everything here belongs to that one run and
/// goes with it. What the run itself is doing is the chat's `streamState`.
struct AidenOwnedStreamMachine: Equatable, Sendable {
    typealias ReaderID = UUID

    /// What the chat stopped doing for a run because nobody was there to see
    /// it. The cached stream record stays, so a fresh model for this chat
    /// restores the run as it does after a relaunch.
    enum LeftBehindWork: Equatable, Sendable {
        case stream(AidenChatCache.ActiveStream, AidenStreamFeedbackPolicy)
        case reconciliation(streamID: String)

        var streamID: String {
            switch self {
            case .stream(let stream, _): stream.streamId
            case .reconciliation(let streamID): streamID
            }
        }
    }

    enum Work: Equatable, Sendable {
        /// Not read yet, or read to its end and waiting for its transcript.
        case idle
        case reading(ReaderID)
        case waitingForNetwork(ReaderID)
        case leftBehind(LeftBehindWork)
    }

    enum State: Equatable, Sendable {
        case none
        /// Once events were missed, what arrives is no longer the whole reply.
        case owned(String, missedEvents: Bool, Work)
    }

    enum Event: Equatable, Sendable {
        case streamChanged(String?)
        case readerStarted(ReaderID)
        case readerReturned(ReaderID)
        case networkLost(ReaderID)
        case networkReturned(ReaderID)
        case eventsMissed(streamID: String)
        case leftBehind(LeftBehindWork)
        case viewReturned
    }

    enum Effect: Equatable, Sendable {
        case showNetworkLost
        case resume(LeftBehindWork)
    }

    private(set) var state: State = .none

    var isWaitingForNetwork: Bool {
        if case .owned(_, _, .waitingForNetwork) = state { return true }
        return false
    }

    func missedEvents(of streamID: String) -> Bool {
        if case .owned(streamID, missedEvents: true, _) = state { return true }
        return false
    }

    mutating func handle(_ event: Event) -> [Effect] {
        guard !isStale(event) else { return [] }
        switch (event, state) {
        case (.streamChanged(nil), _):
            state = .none
            return []
        case (.streamChanged(let id?), .none):
            state = .owned(id, missedEvents: false, .idle)
            return []
        case (.streamChanged(let id?), .owned(let current, _, _)):
            if id != current { state = .owned(id, missedEvents: false, .idle) }
            return []
        // A new reader takes over from the last one, or from where it stopped.
        case (.readerStarted(let reader), .owned(let id, let missed, _)):
            state = .owned(id, missedEvents: missed, .reading(reader))
            return []
        case (.readerReturned, .owned(let id, let missed, _)):
            state = .owned(id, missedEvents: missed, .idle)
            return []
        case (.networkLost(let reader), .owned(let id, let missed, _)):
            state = .owned(id, missedEvents: missed, .waitingForNetwork(reader))
            return [.showNetworkLost]
        case (.networkReturned(let reader), .owned(let id, let missed, .waitingForNetwork)):
            state = .owned(id, missedEvents: missed, .reading(reader))
            return []
        case (.eventsMissed, .owned(let id, _, let work)):
            state = .owned(id, missedEvents: true, work)
            return []
        case (.leftBehind(let work), .owned(let id, let missed, _)):
            state = .owned(id, missedEvents: missed, .leftBehind(work))
            return []
        case (.viewReturned, .owned(let id, let missed, .leftBehind(let work))):
            state = .owned(id, missedEvents: missed, .idle)
            return [.resume(work)]
        case (.viewReturned, .none), (.viewReturned, .owned):
            return []
        case (.readerStarted, .none), (.readerReturned, .none), (.networkLost, .none),
             (.networkReturned, .none), (.networkReturned, .owned),
             (.eventsMissed, .none), (.leftBehind, .none):
            AidenMachineTrace.refused(event, in: state, by: Self.self)
            return []
        }
    }

    /// From a reader that was replaced or is done, or about another run.
    private func isStale(_ event: Event) -> Bool {
        switch event {
        case .streamChanged, .readerStarted, .viewReturned: false
        case .readerReturned(let reader), .networkLost(let reader), .networkReturned(let reader):
            switch state {
            case .owned(_, _, .reading(reader)), .owned(_, _, .waitingForNetwork(reader)): false
            case .none, .owned: true
            }
        case .eventsMissed(let streamID): !owns(streamID)
        case .leftBehind(let work): !owns(work.streamID)
        }
    }

    private func owns(_ streamID: String) -> Bool {
        if case .owned(streamID, _, _) = state { return true }
        return false
    }
}

// MARK: - Attachments on their way to the Mac

/// One pick of attachments goes to the Mac at a time. A stopped pick can still
/// be winding down while the next one runs.
struct AidenAttachmentStagingMachine: Equatable, Sendable {
    enum State: Equatable, Sendable {
        case idle
        case preparing(UUID)
        /// From the first upload on, also while a later item is prepared.
        case uploading(UUID)
        /// Every item is done and only the pick's caller is left to hear it.
        case ended(UUID)
    }

    enum Event: Equatable, Sendable {
        case picked(UUID)
        case uploadStarted(UUID)
        /// By Stop, or by leaving the chat.
        case stopped
        /// The chat is gone.
        case removed
        case workEnded(UUID)
        case pickEnded(UUID)
    }

    enum Effect: Equatable, Sendable {
        case cancelWork
        case clearCards
        case clearProgress
    }

    private(set) var state: State = .idle
    /// Stopped picks still winding down, and whether what they already put on
    /// the Mac stays ready to send.
    private var windingDown: [UUID: Bool] = [:]

    var isPreparing: Bool { state != .idle }

    var isUploading: Bool {
        if case .uploading = state { return true }
        return false
    }

    func isWorking(on pick: UUID) -> Bool {
        state == .preparing(pick) || state == .uploading(pick)
    }

    func keepsUploads(of pick: UUID) -> Bool { windingDown[pick] == true }

    mutating func handle(_ event: Event) -> [Effect] {
        guard !isStale(event) else { return [] }
        switch (event, state) {
        case (.picked(let pick), .idle):
            state = .preparing(pick)
            return []
        case (.uploadStarted(let pick), .preparing), (.uploadStarted(let pick), .uploading):
            state = .uploading(pick)
            return []
        case (.stopped, .preparing(let pick)), (.stopped, .uploading(let pick)):
            state = .idle
            windingDown[pick] = true
            return [.cancelWork, .clearProgress]
        case (.stopped, .ended):
            state = .idle
            return [.cancelWork]
        case (.stopped, .idle):
            return []
        case (.removed, .preparing(let pick)), (.removed, .uploading(let pick)):
            state = .idle
            windingDown[pick] = false
            dropUploads()
            return [.cancelWork, .clearProgress]
        case (.removed, .idle), (.removed, .ended):
            state = .idle
            dropUploads()
            return [.cancelWork]
        case (.workEnded(let pick), _) where windingDown[pick] != nil:
            windingDown[pick] = nil
            return []
        case (.workEnded(let pick), .preparing), (.workEnded(let pick), .uploading):
            state = .ended(pick)
            return [.clearCards, .clearProgress]
        case (.pickEnded, .ended):
            state = .idle
            return []
        case (.picked, .preparing), (.picked, .uploading), (.picked, .ended),
             (.uploadStarted, .idle), (.uploadStarted, .ended),
             (.workEnded, .idle), (.workEnded, .ended),
             (.pickEnded, .idle), (.pickEnded, .preparing), (.pickEnded, .uploading):
            AidenMachineTrace.refused(event, in: state, by: Self.self)
            return []
        }
    }

    private mutating func dropUploads() {
        for pick in windingDown.keys { windingDown[pick] = false }
    }

    /// From a pick that was stopped or is over.
    private func isStale(_ event: Event) -> Bool {
        switch event {
        case .picked, .stopped, .removed: false
        case .workEnded(let pick): current != pick && windingDown[pick] == nil
        case .uploadStarted(let pick), .pickEnded(let pick): current != pick
        }
    }

    private var current: UUID? {
        switch state {
        case .idle: nil
        case .preparing(let pick), .uploading(let pick), .ended(let pick): pick
        }
    }
}

// MARK: - The chat's model

/// Where the chat's model comes from. The person's pick beats anything worked
/// out for them, and is this phone's to keep until the Mac has it.
struct AidenModelPickMachine: Equatable, Sendable {
    enum State: Equatable, Sendable {
        /// From the chat, or from where new chats start.
        case derived
        case unsent(restored: Bool)
        case sent
    }

    enum Event: Equatable, Sendable {
        case picked
        /// An unsent pick came back from disk with the chat.
        case restored
        case sendBuilt(UUID)
        case sendRetried(UUID)
        /// A message the Mac was too busy for goes out again under a new key.
        case sendRekeyed(UUID, to: UUID)
        /// The Mac has the pick this send carried.
        case delivered(UUID)
        /// The send couldn't ask the Mac to keep its choice, so the chat does.
        case heldFromSend
    }

    private struct Send: Equatable, Sendable {
        var key: UUID
        var pickedSince: Bool
    }

    private(set) var state: State = .derived
    private var hasPickedSinceOpening = false
    private var send: Send?

    var isPicked: Bool { state != .derived }

    var isUnsent: Bool {
        if case .unsent = state { return true }
        return false
    }

    /// Whether the pick was made after this send was built. One restored from
    /// disk counts when the send carried none: a send that carried a pick was
    /// built after it, and its own pick is the one that came back.
    func isNewer(than key: UUID, carryingNoPick: Bool) -> Bool {
        (send?.key == key && send?.pickedSince == true) || (state == .unsent(restored: true) && carryingNoPick)
    }

    mutating func handle(_ event: Event) {
        switch (event, state) {
        case (.picked, _):
            state = .unsent(restored: false)
            hasPickedSinceOpening = true
            send?.pickedSince = true
        case (.restored, .derived):
            state = .unsent(restored: true)
        case (.heldFromSend, .derived), (.heldFromSend, .sent):
            state = .unsent(restored: false)
        case (.sendBuilt(let key), _):
            send = Send(key: key, pickedSince: false)
        case (.sendRetried(let key), _):
            // A send from before the chat opened is older than every pick here.
            if send?.key != key { send = Send(key: key, pickedSince: hasPickedSinceOpening) }
        case (.sendRekeyed(let old, let new), _):
            if send?.key == old { send?.key = new }
        case (.delivered(let key), .unsent):
            if send?.key == key { state = .sent }
        case (.delivered, .derived), (.delivered, .sent):
            break
        case (.restored, .unsent), (.restored, .sent), (.heldFromSend, .unsent):
            AidenMachineTrace.refused(event, in: state, by: Self.self)
        }
    }
}

// MARK: - Home's Send

/// The words Home handed this chat to send. They also sit in the stored draft
/// (seeded so a launch that ends early keeps them), so once there are any, the
/// stored draft must never come back into the composer over them.
struct AidenLaunchSendMachine: Equatable, Sendable {
    enum State: Equatable, Sendable {
        case none
        case waiting(String)
        /// Sent, or left to the person who changed them.
        case spent
    }

    enum Event: Equatable, Sendable {
        case queued(String)
        case chatCanSend(draft: String, hasAttachments: Bool)
    }

    enum Effect: Equatable, Sendable {
        case send
    }

    private(set) var state: State = .none

    mutating func handle(_ event: Event) -> [Effect] {
        switch (event, state) {
        case (.queued(let prompt), _):
            state = .waiting(prompt)
            return []
        case (.chatCanSend(let draft, let hasAttachments), .waiting(let prompt)):
            state = .spent
            let isUnchanged = draft.trimmingCharacters(in: .whitespacesAndNewlines)
                == prompt.trimmingCharacters(in: .whitespacesAndNewlines)
            return isUnchanged && !hasAttachments ? [.send] : []
        // The composer says so each time the chat becomes able to send.
        case (.chatCanSend, .none), (.chatCanSend, .spent):
            return []
        }
    }
}

// MARK: - Live progress

/// Something the Mac keeps telling this chat about. Once the phone stops
/// hearing of it, what it last heard stays, marked as last known.
struct AidenLiveProjection<Value: Equatable & Sendable>: Equatable, Sendable {
    enum State: Equatable, Sendable {
        case none
        case live(Value)
        case lastKnown(Value)
    }

    enum Event: Equatable, Sendable {
        case received(Value)
        /// What shows is what the Mac has now.
        case confirmed
        case lapsed
        /// Access ended, or the Mac is gone.
        case cleared
    }

    private(set) var state: State = .none

    var value: Value? {
        switch state {
        case .none: nil
        case .live(let value), .lastKnown(let value): value
        }
    }

    var isLastKnown: Bool {
        if case .lastKnown = state { return true }
        return false
    }

    mutating func handle(_ event: Event) {
        switch (event, state) {
        case (.received(let value), .none), (.received(let value), .live):
            state = .live(value)
        case (.received(let value), .lastKnown):
            state = .lastKnown(value)
        case (.confirmed, .lastKnown(let value)):
            state = .live(value)
        case (.lapsed, .live(let value)):
            state = .lastKnown(value)
        case (.cleared, _):
            state = .none
        case (.confirmed, .none), (.confirmed, .live), (.lapsed, .none), (.lapsed, .lastKnown):
            break
        }
    }
}

// MARK: - Composer suggestions

/// What the composer can suggest from the Mac.
enum AidenSuggestionSource: CaseIterable, Sendable {
    case skills, agents, files
}

/// One source's read: made once, when the palette first wants it. After a
/// failure it waits until the palette has closed and opens again. A chat that
/// moved to another workspace starts over.
struct AidenSuggestionLoadMachine: Equatable, Sendable {
    enum State: Equatable, Sendable {
        case due
        /// `closedSince` when the palette closed while this was being read, so
        /// the next time it opens is a new one.
        case reading(UUID, closedSince: Bool)
        case failed
        case loaded
    }

    enum Event: Equatable, Sendable {
        case wanted(UUID, workspaceId: String?)
        case paletteClosed
        case landed(UUID)
        case failed(UUID)
    }

    enum Effect: Equatable, Sendable {
        case read(UUID)
    }

    private(set) var state: State = .due
    private var workspaceId: String?

    func isReading(_ token: UUID) -> Bool {
        if case .reading(token, _) = state { return true }
        return false
    }

    @discardableResult
    mutating func handle(_ event: Event) -> [Effect] {
        switch event {
        case .wanted(let token, let workspaceId):
            guard state == .due || workspaceId != self.workspaceId else { return [] }
            self.workspaceId = workspaceId
            state = .reading(token, closedSince: false)
            return [.read(token)]
        case .paletteClosed:
            switch state {
            case .due, .loaded: break
            case .reading(let token, _): state = .reading(token, closedSince: true)
            case .failed: state = .due
            }
        case .landed(let token):
            guard isReading(token) else { return [] }
            state = .loaded
        case .failed(let token):
            guard case .reading(token, let closedSince) = state else { return [] }
            state = closedSince ? .due : .failed
        }
        return []
    }
}

// MARK: - The chat's alert

/// The one alert a chat shows, and whether it goes away by itself.
struct AidenChatAlertMachine: Equatable, Sendable {
    enum State: Equatable, Sendable {
        case none
        /// Something the person should read. It stays until they dismiss it.
        case error(String)
        /// The chat couldn't be read. It stays like any error, unless an outage
        /// turns out to be behind it: then it goes away with that.
        case unread(String)
        /// The chat can't reach its run and keeps trying.
        case recovering(String)
    }

    enum Event: Equatable, Sendable {
        case reported(String)
        case loadFailed(String)
        /// The person read it.
        case dismissed
        /// Something else the chat does takes its place.
        case cleared
        /// A new run, with outages of its own.
        case runStarted
        case recoveryFailed(String)
        /// The chat reached the Mac again, or no longer waits for it.
        case recovered
    }

    private(set) var state: State = .none
    private var lastWarning: String?
    /// The warning the person dismissed in this outage. Each retry fails with
    /// it again, and it isn't news.
    private var dismissedWarning: String?

    var message: String? {
        switch state {
        case .none: nil
        case .error(let message), .unread(let message), .recovering(let message): message
        }
    }

    mutating func handle(_ event: Event) {
        switch event {
        case .reported(let message):
            state = .error(message)
        case .loadFailed(let message):
            state = message == lastWarning ? .recovering(message) : .unread(message)
        case .dismissed:
            if case .recovering = state { dismissedWarning = lastWarning }
            state = .none
        case .cleared:
            state = .none
        case .runStarted:
            self = Self()
        case .recoveryFailed(let message):
            lastWarning = message
            let isNews = message != dismissedWarning
            switch state {
            case .none, .recovering: if isNews { state = .recovering(message) }
            case .unread(let shown): state = .recovering(isNews ? message : shown)
            // Not read yet. The next retry warns once it is.
            case .error: break
            }
        case .recovered:
            if case .recovering = state { state = .none }
            lastWarning = nil
            dismissedWarning = nil
        }
    }
}

// MARK: - Live reply reveal

/// Whether the live reply has a reveal tick running, and how that tick cuts.
/// The text itself stays with the owner.
struct AidenLiveRevealMachine: Equatable, Sendable {
    typealias Tick = UInt64

    enum State: Equatable, Sendable {
        /// Everything received is on screen.
        case idle
        /// `held` when the last tick kept a trailing fragment back; this one
        /// releases it even without new whitespace.
        case revealing(Tick, held: Bool)
        /// The run is done: what is left drains faster while the settled
        /// transcript is read.
        case finishing(Tick, held: Bool)
        /// Done and all on screen, until the settled reply replaces it.
        case drained
    }

    enum Event: Equatable, Sendable {
        case received
        case ticked(Tick, holdsText: Bool)
        /// Only with text still to reveal.
        case runDone
        /// Everything buffered is shown at once.
        case flushed
        /// The reply on screen is another one, or gone.
        case replaced
    }

    enum Effect: Equatable, Sendable {
        case startTick(Tick)
        case cancelTick
    }

    private(set) var state: State = .idle
    private var lastTick: Tick = 0

    var heldLastTick: Bool {
        switch state {
        case .revealing(_, let held), .finishing(_, let held): held
        case .idle, .drained: false
        }
    }

    var isFinishing: Bool {
        switch state {
        case .finishing, .drained: true
        case .idle, .revealing: false
        }
    }

    @discardableResult
    mutating func handle(_ event: Event) -> Effect? {
        switch (event, state) {
        case (.received, .idle):
            return start { .revealing($0, held: false) }
        case (.received, .drained):
            return start { .finishing($0, held: false) }
        case (.received, .revealing), (.received, .finishing):
            return nil
        case (.ticked(let tick, let holdsText), .revealing(let current, _)):
            guard tick == current else { return nil }
            if holdsText { return start { .revealing($0, held: true) } }
            state = .idle
            return nil
        case (.ticked(let tick, let holdsText), .finishing(let current, _)):
            guard tick == current else { return nil }
            if holdsText { return start { .finishing($0, held: true) } }
            state = .drained
            return nil
        // No tick runs here, so this one was cancelled.
        case (.ticked, .idle), (.ticked, .drained):
            return nil
        // A held fragment is final now; nothing more will complete it.
        case (.runDone, .revealing(let tick, _)), (.runDone, .finishing(let tick, _)):
            state = .finishing(tick, held: true)
            return nil
        case (.runDone, .idle), (.runDone, .drained):
            return start { .finishing($0, held: true) }
        case (.flushed, .revealing):
            state = .idle
            return .cancelTick
        case (.flushed, .finishing):
            state = .drained
            return .cancelTick
        case (.flushed, .idle), (.flushed, .drained):
            return nil
        case (.replaced, .revealing), (.replaced, .finishing):
            state = .idle
            return .cancelTick
        case (.replaced, .idle), (.replaced, .drained):
            state = .idle
            return nil
        }
    }

    private mutating func start(_ next: (Tick) -> State) -> Effect {
        lastTick &+= 1
        state = next(lastTick)
        return .startTick(lastTick)
    }
}
