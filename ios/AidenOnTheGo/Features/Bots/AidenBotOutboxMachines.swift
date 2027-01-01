import Foundation

// MARK: - The restore

/// The one read of what an earlier launch left unsent. Nothing is written to
/// disk until it has been merged, or its file would be replaced unread.
struct AidenBotOutboxRestoreMachine: Equatable, Sendable {
    typealias Token = Int

    enum State: Equatable, Sendable {
        case unread
        case reading(Token)
        case done
        /// The owner was gone when the read came back. It never returns, so
        /// this chat writes nothing to disk again.
        case ownerGone
    }

    enum Event: Equatable, Sendable {
        case needed
        /// What was read is in the outbox, still unwritten.
        case merged(Token)
        case ownerGone(Token)
        /// Access ended: nothing on disk is to be waited for.
        case purged
    }

    enum Effect: Equatable, Sendable {
        case read(Token)
        case cancelRead
    }

    private(set) var state: State = .unread
    private var lastToken: Token = 0

    func isReading(_ token: Token) -> Bool { state == .reading(token) }

    mutating func handle(_ event: Event) -> [Effect] {
        switch (event, state) {
        case (.needed, .unread):
            lastToken += 1
            state = .reading(lastToken)
            return [.read(lastToken)]
        case (.needed, .reading), (.needed, .done), (.needed, .ownerGone):
            return []

        case (.merged(let token), .reading(let current)):
            if token == current { state = .done }
            return []
        case (.ownerGone(let token), .reading(let current)):
            if token == current { state = .ownerGone }
            return []
        case (.merged, .unread), (.merged, .done), (.merged, .ownerGone),
             (.ownerGone, .unread), (.ownerGone, .done), (.ownerGone, .ownerGone):
            return []

        case (.purged, .reading):
            state = .done
            return [.cancelRead]
        case (.purged, .unread), (.purged, .done), (.purged, .ownerGone):
            state = .done
            return []
        }
    }
}

// MARK: - One message

/// A message the person sent that the Mac's transcript doesn't show yet (R14).
/// It shows at once and is replaced by the Mac's own entry or Queued bubble.
struct AidenBotOutgoingMessage: Equatable, Identifiable, Sendable {
    enum Phase: Equatable, Sendable {
        /// Unsent, or on its way. Deferred, it waits for the next connection or
        /// backoff before trying again. An earlier try may have reached the Mac.
        case waiting(isDeferred: Bool, mayHaveArrived: Bool)
        /// The Mac took it; its transcript entry or Queued bubble is on the way.
        /// `unheldSince` is when a snapshot first showed nothing on the Mac
        /// holding it (FR-m5). The queued list caps at 20 and the Mac leaves out
        /// inputs it can't classify, so one snapshot is not proof: it goes only
        /// after a grace period. Taken on an earlier visit or launch, its entry
        /// may sit beyond the transcript window a snapshot carries, so it never
        /// draws as its own bubble while nothing on the Mac shows it.
        case taken(submissionID: String, unheldSince: Date?, onEarlierVisit: Bool)
        /// It didn't reach the Mac: "Couldn’t send · Try again".
        case failed(Failure)
    }

    enum Failure: Equatable, Sendable {
        /// Try again keeps the key, so the Mac replays its receipt.
        case mayHaveArrived
        /// Never sent, or turned down without running: Try again is a new request.
        case refused
        /// The Mac no longer holds its staged uploads (they expire after ten minutes).
        case uploadsGone
    }

    /// `phase` without its detail, as the chat draws it.
    enum Status: Equatable, Sendable {
        case sending
        case sent(submissionId: String)
        case failed
    }

    /// A transcript entry that stands for a message whose request is unsettled.
    /// The message stays (hidden) until the receipt or failure settles it.
    struct Echo: Equatable, Sendable {
        let entryID: String
        /// The submission that entry names, if any: only a receipt with that id settles it.
        let submissionID: String?
    }

    enum Event: Equatable, Sendable {
        /// The first try under this key goes out with this body and these entries on screen.
        case frozen(AidenBotMessageRequest, baseline: Set<String>)
        /// It can't go now: the Bot takes nothing, or it waited a day.
        case gaveUp
        /// Never sent, and its uploads are gone from the Mac.
        case uploadsLapsed
        case took(key: UUID, submissionID: String)
        case failed(key: UUID, isAmbiguous: Bool, lostUpload: Bool, maxAttempts: Int)
        case woken
        case echoed(Echo)
        case queued(submissionID: String)
        /// Neither the Mac's queue nor its transcript has it.
        case notShown(at: Date, isSnapshot: Bool, grace: TimeInterval)
        case retried(newKey: UUID, at: Date)
        /// Another visit left it.
        case revisited(at: Date)
    }

    enum Effect: Equatable, Sendable {
        /// The entry it waited on is free to stand for another message.
        case releaseEntry(String)
        case retryLater(attempts: Int)
        /// The Mac shows it, or nothing there ever will: it leaves the outbox.
        case remove
    }

    /// The Idempotency-Key. Every attempt of one message uses it, unless the Mac
    /// definitely refused it; then Try again is a new request with a new key.
    private(set) var key: UUID
    let text: String
    /// Steer or Queue, when it was sent while the Bot worked on a Mac that offers them.
    let mode: AidenStreamInputMode?
    /// Sent while the Bot worked: it reads as Queued until the turn takes it in.
    let enqueuedWhileRunning: Bool
    /// The failed turn this message sends again (R18), or nil.
    let retryOf: String?
    private(set) var createdAt: Date
    private(set) var phase: Phase
    /// Revision 33: the photos and files it carries, staged on the Mac before it was sent.
    let attachments: [AidenAttachmentReference]
    /// The request body of the first attempt; later attempts with the same key resend it unchanged.
    private(set) var request: AidenBotMessageRequest?
    /// Entry ids the transcript held at the first attempt: the Mac's echo is a newer entry.
    private(set) var baseline: Set<String>
    private(set) var connectionAttempts: Int
    /// Submissions known not to be this message: entries naming them never settle it.
    private(set) var foreignSubmissionIDs: Set<String>
    private(set) var echo: Echo?
    /// The Mac's Queued bubble for it; while that shows, this copy is hidden. It can beat the receipt.
    private(set) var queuedID: String?

    init(
        key: UUID,
        text: String,
        mode: AidenStreamInputMode?,
        enqueuedWhileRunning: Bool,
        retryOf: String?,
        createdAt: Date,
        phase: Phase = .waiting(isDeferred: false, mayHaveArrived: false),
        attachments: [AidenAttachmentReference] = [],
        request: AidenBotMessageRequest? = nil,
        baseline: Set<String> = [],
        connectionAttempts: Int = 0,
        foreignSubmissionIDs: Set<String> = []
    ) {
        self.key = key
        self.text = text
        self.mode = mode
        self.enqueuedWhileRunning = enqueuedWhileRunning
        self.retryOf = retryOf
        self.createdAt = createdAt
        self.phase = phase
        self.attachments = attachments
        self.request = request
        self.baseline = baseline
        self.connectionAttempts = connectionAttempts
        self.foreignSubmissionIDs = foreignSubmissionIDs
    }

    var id: String { "outgoing:\(key.uuidString)" }

    var status: Status {
        switch phase {
        case .waiting: .sending
        case .taken(let id, _, _): .sent(submissionId: id)
        case .failed: .failed
        }
    }

    var submissionId: String? {
        if case .taken(let id, _, _) = phase { return id }
        return nil
    }

    var isDeferred: Bool {
        if case .waiting(isDeferred: true, _) = phase { return true }
        return false
    }

    /// Whether the next try goes again under the same key.
    var keepsKey: Bool {
        switch phase {
        case .waiting(_, let mayHaveArrived): mayHaveArrived
        case .taken: false
        case .failed(let failure): failure == .mayHaveArrived
        }
    }

    /// Whether the Mac may hold it, so its echo can stand in for it.
    var mayHaveReachedMac: Bool {
        guard request != nil else { return false }
        if case .failed(let failure) = phase { return failure == .mayHaveArrived }
        return true
    }

    /// Taken on an earlier visit, and nothing on the Mac shows it now.
    var isHiddenUntilShown: Bool {
        if case .taken(_, .some, onEarlierVisit: true) = phase { return true }
        return false
    }

    func isExpired(at now: Date) -> Bool {
        now.timeIntervalSince(createdAt) >= AidenBotOutboxStore.lifetime
    }

    @discardableResult
    mutating func handle(_ event: Event) -> [Effect] {
        switch (event, phase) {
        case (.frozen(let request, let baseline), .waiting):
            guard self.request == nil else { return refuse(event) }
            self.request = request
            self.baseline = baseline
            return []
        case (.gaveUp, .waiting):
            return giveUp()
        case (.uploadsLapsed, .waiting):
            guard request == nil else { return refuse(event) }
            phase = .failed(.uploadsGone)
            return releaseEcho()

        case (.took(let key, let submissionID), .waiting), (.took(let key, let submissionID), .failed):
            guard key == self.key else { return [] }
            // The entry it waited on was another submission's: give it back.
            let released = echo?.submissionID.map { $0 != submissionID } == true ? releaseEcho() : []
            phase = .taken(submissionID: submissionID, unheldSince: nil, onEarlierVisit: false)
            return echo == nil ? released : [.remove]
        case (.failed(let key, let isAmbiguous, let lostUpload, let maxAttempts), .waiting):
            guard key == self.key else { return [] }
            let step = aidenBotOutboxFailureStep(
                ambiguous: isAmbiguous,
                lostAttachment: lostUpload,
                attempts: connectionAttempts,
                maxAttempts: maxAttempts,
                echoed: echo != nil,
                echoNamesSubmission: echo?.submissionID != nil
            )
            if step.keepsKey { connectionAttempts += 1 }
            switch step {
            case .refused(let attachmentsGone):
                // Refused outright (R22): the Mac answered this key without running it,
                // and replays that answer for as long as it keeps the key, so Try again
                // is a new request with a new key, as on Android.
                phase = .failed(attachmentsGone ? .uploadsGone : .refused)
                return releaseEcho()
            case .retryLater:
                // It keeps its place and key: the next connection, or a short wait while
                // connected, tries again. Nothing behind it overtakes it.
                phase = .waiting(isDeferred: true, mayHaveArrived: true)
                return [.retryLater(attempts: connectionAttempts)]
            case .settledByEcho:
                // The Mac's transcript already shows it.
                return [.remove]
            case .outOfTries:
                // An entry naming another submission isn't this one: it says
                // "Couldn’t send", and Try again keeps the key.
                phase = .failed(.mayHaveArrived)
                return releaseEcho()
            }

        case (.took(let key, _), .taken), (.failed(let key, _, _, _), .taken), (.failed(let key, _, _, _), .failed):
            return key == self.key ? refuse(event) : []

        case (.woken, .waiting(_, let mayHaveArrived)):
            phase = .waiting(isDeferred: false, mayHaveArrived: mayHaveArrived)
            return []
        case (.woken, .taken), (.woken, .failed):
            return []

        case (.echoed(let echo), .waiting):
            guard request != nil, self.echo == nil else { return refuse(event) }
            self.echo = echo
            return []
        case (.echoed, .taken), (.echoed, .failed(.mayHaveArrived)):
            return [.remove]

        case (.queued(let id), .waiting), (.queued(let id), .failed(.mayHaveArrived)):
            queuedID = id
            return []
        case (.queued(let id), .taken(let submissionID, _, let onEarlierVisit)):
            queuedID = id
            phase = .taken(submissionID: submissionID, unheldSince: nil, onEarlierVisit: onEarlierVisit)
            return []
        case (.notShown(let now, let isSnapshot, let grace), .taken(let submissionID, let unheldSince, let onEarlierVisit)):
            if let unheldSince { return now.timeIntervalSince(unheldSince) >= grace ? [.remove] : [] }
            if isSnapshot { phase = .taken(submissionID: submissionID, unheldSince: now, onEarlierVisit: onEarlierVisit) }
            return []

        case (.retried(let newKey, let now), .failed(let failure)):
            guard failure != .uploadsGone else { return refuse(event) }
            if failure == .refused {
                key = newKey
                request = nil
            }
            // Try again starts its day again.
            createdAt = now
            connectionAttempts = 0
            queuedID = nil
            phase = .waiting(isDeferred: false, mayHaveArrived: failure == .mayHaveArrived)
            return []

        case (.revisited(let now), _):
            // It keeps its key and body; what the other visit saw is stale.
            _ = releaseEcho()
            queuedID = nil
            switch phase {
            case .waiting(_, let mayHaveArrived):
                phase = .waiting(isDeferred: false, mayHaveArrived: mayHaveArrived)
                if isExpired(at: now) { _ = giveUp() }
            case .taken(let submissionID, let unheldSince, _):
                // Unheld when last seen stays hidden until the Mac shows it again; its grace starts over.
                phase = .taken(submissionID: submissionID, unheldSince: unheldSince.map { _ in now }, onEarlierVisit: true)
            case .failed:
                break
            }
            return []

        case (.frozen, .taken), (.frozen, .failed),
             (.gaveUp, .taken), (.gaveUp, .failed),
             (.uploadsLapsed, .taken), (.uploadsLapsed, .failed),
             (.echoed, .failed), (.queued, .failed),
             (.notShown, .waiting), (.notShown, .failed),
             (.retried, .waiting), (.retried, .taken):
            return refuse(event)
        }
    }

    /// "Couldn’t send · Try again", keeping the key if the Mac may hold it.
    private mutating func giveUp() -> [Effect] {
        phase = .failed(request != nil ? .mayHaveArrived : .refused)
        return releaseEcho()
    }

    /// Forgets the entry it waited on; one that names another submission stays foreign.
    private mutating func releaseEcho() -> [Effect] {
        guard let echo else { return [] }
        if let theirs = echo.submissionID { foreignSubmissionIDs.insert(theirs) }
        self.echo = nil
        return [.releaseEntry(echo.entryID)]
    }

    private func refuse(_ event: Event) -> [Effect] {
        AidenMachineTrace.refused(event, in: phase, by: Self.self)
        return []
    }
}

/// What a failed send does to a message in the outbox. Only a definite refusal
/// gives up the key: anything that may have reached the Mac keeps it, whatever
/// the bubble says, so a retry can never become a second request.
enum AidenBotOutboxFailureStep: Equatable {
    /// The Mac answered without running it; Try again is a new request.
    case refused(attachmentsGone: Bool)
    /// It keeps its place and key for the next connection or backoff.
    case retryLater
    /// Out of tries, but an entry with no submission id already shows it.
    case settledByEcho
    /// Out of tries: "Couldn’t send", and Try again keeps the key.
    case outOfTries

    var keepsKey: Bool {
        switch self {
        case .refused: false
        case .retryLater, .settledByEcho, .outOfTries: true
        }
    }
}

/// `attempts` counts the tries before this failure.
func aidenBotOutboxFailureStep(
    ambiguous: Bool,
    lostAttachment: Bool,
    attempts: Int,
    maxAttempts: Int,
    echoed: Bool,
    echoNamesSubmission: Bool
) -> AidenBotOutboxFailureStep {
    guard ambiguous else { return .refused(attachmentsGone: lostAttachment) }
    if attempts + 1 < maxAttempts { return .retryLater }
    return echoed && !echoNamesSubmission ? .settledByEcho : .outOfTries
}
