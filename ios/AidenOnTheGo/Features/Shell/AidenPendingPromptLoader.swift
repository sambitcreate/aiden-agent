import Foundation
import Observation

/// Where the Inbox's prompt cards read and answer, one machine at a time. The
/// live source goes through the row's own machine; tests pass their own.
@MainActor
struct AidenPendingPromptSource {
    var access: @MainActor (AidenHostObjectID) -> AidenPendingPromptAccess
    /// The row's current run, from its start or the host's checkpoint.
    var events: @MainActor (AidenHostObjectID) throws -> AsyncThrowingStream<AidenRemoteRunEvent, Error>
    var respondToApproval: @MainActor (AidenHostObjectID, AidenPendingApprovalPrompt, AidenPendingPromptChoice) async throws -> Void
    var respondToQuestion: @MainActor (AidenHostObjectID, AidenPendingQuestionPrompt, AidenPendingQuestionReply, UUID) async throws -> Void
}

extension AidenPendingPromptSource {
    /// Each row over the machine the Inbox store reads it from. A row whose
    /// machine is gone, or a pairing that changed, reads nothing.
    static func live(_ store: AidenUnifiedInboxStore) -> Self {
        @MainActor func client(_ id: AidenHostObjectID) throws -> AidenRemoteClient {
            guard let connection = store.promptHost(for: id) else { throw AidenRemoteClientError.installationChanged }
            return try connection.homeClient(for: connection.homeContext())
        }
        return Self(
            access: { id in
                guard let connection = store.promptHost(for: id) else { return .none }
                return AidenPendingPromptAccess(installation: connection.installation, server: connection.server)
            },
            events: { id in try client(id).currentRunEvents(chatId: id.objectId) },
            respondToApproval: { id, prompt, choice in
                _ = try await client(id).respondToRunApproval(
                    runId: prompt.runId,
                    approvalId: prompt.approvalId,
                    decision: choice.decision,
                    scope: choice.scope
                )
            },
            respondToQuestion: { id, prompt, reply, key in
                _ = try await client(id).respondToRunQuestion(
                    runId: prompt.runId,
                    promptId: prompt.promptId,
                    request: AidenPendingPrompt.request(for: reply),
                    idempotencyKey: key
                )
            }
        )
    }
}

/// The Inbox's prompt cards: for each Needs you row that waits on an approval
/// or a question, the prompt itself, read from the row's run while the row is
/// on screen, and answered in place.
///
/// Reads start when a card appears and stop when it goes; at most
/// `maxConcurrentReads` run at once and the rest wait their turn. Each read
/// closes once it has the prompt. A newer read, or an answer, retires an
/// older one, so a late reply never lands over newer state. An answer shows
/// at once and comes back if the machine doesn't take it.
@MainActor
@Observable
final class AidenPendingPromptLoader {
    enum Entry: Equatable {
        /// The first read is out: the card shows its skeleton.
        case loading
        case loaded(AidenPendingPrompt)
        /// Sent, not yet confirmed. The card already reads as answered.
        case answering(AidenPendingPrompt, line: String)
        case answered(String)
        /// Nothing this phone can answer here: the row keeps its plain look.
        case unavailable

        var prompt: AidenPendingPrompt? {
            switch self {
            case .loaded(let prompt), .answering(let prompt, _): prompt
            case .loading, .answered, .unavailable: nil
            }
        }
    }

    static let maxConcurrentReads = 3

    private(set) var entries: [AidenHostObjectID: Entry] = [:]
    /// Why the last answer on a row didn't go through. Cleared by the next one.
    private(set) var failures: [AidenHostObjectID: String] = [:]

    @ObservationIgnored private let source: AidenPendingPromptSource
    @ObservationIgnored private let readTimeout: Duration
    @ObservationIgnored private var reads: [AidenHostObjectID: Task<Void, Never>] = [:]
    @ObservationIgnored private var waiting: [AidenHostObjectID] = []
    @ObservationIgnored private var keys: [AidenHostObjectID: String] = [:]
    @ObservationIgnored private var tokens: [AidenHostObjectID: UUID] = [:]
    @ObservationIgnored private var answers: [AidenHostObjectID: Task<Void, Never>] = [:]
    /// A newer version of a row seen while its answer was out, read once it lands.
    @ObservationIgnored private var deferredKeys: [AidenHostObjectID: String] = [:]

    init(source: AidenPendingPromptSource, readTimeout: Duration = .seconds(8)) {
        self.source = source
        self.readTimeout = readTimeout
    }

    /// The version of a row the card was read for: a new turn, prompt or state
    /// on the row reads it again.
    static func key(for summary: AidenChatSummary) -> String {
        "\(summary.revision)|\(summary.displayRowState.rawValue)|\(summary.updatedAt.timeIntervalSince1970)"
    }

    func entry(for id: AidenHostObjectID) -> Entry? { entries[id] }

    /// Whether a card shows for `id` at all: not once its run turned out to
    /// have nothing to answer here, nor on a machine this phone can't read runs on.
    func showsCard(for id: AidenHostObjectID) -> Bool {
        switch entries[id] {
        case .unavailable: false
        case nil: source.access(id).canObserve
        case .loading, .loaded, .answering, .answered: true
        }
    }

    /// The Needs you rows that can carry a card: a chat on a machine that's
    /// online, waiting on an approval or a question.
    static func asks(_ row: AidenUnifiedInboxRow) -> AidenChatSummary? {
        guard row.isOnline, case .chat(let summary, _) = row.content,
              summary.displayRowState == .needsApproval || summary.displayRowState == .needsInput else { return nil }
        return summary
    }

    // MARK: Reading

    /// A card came on screen for `id` at version `key`.
    func appear(_ id: AidenHostObjectID, key: String) {
        if answers[id] != nil {
            if keys[id] != key { deferredKeys[id] = key }
            return
        }
        if keys[id] == key, let entry = entries[id], entry != .loading { return }
        if keys[id] == key, reads[id] != nil || waiting.contains(id) { return }
        keys[id] = key
        cancelRead(id)
        if entries[id]?.prompt == nil { entries[id] = .loading }
        waiting.append(id)
        startWaitingReads()
    }

    /// The card went off screen: its read stops. A prompt already read stays.
    func disappear(_ id: AidenHostObjectID) {
        forgetRead(id)
        startWaitingReads()
    }

    /// Rows that left the list take their cards with them.
    func retain(_ ids: Set<AidenHostObjectID>) {
        for id in Set(entries.keys).union(keys.keys) where !ids.contains(id) {
            cancelRead(id)
            entries[id] = nil
            keys[id] = nil
            failures[id] = nil
            deferredKeys[id] = nil
        }
        startWaitingReads()
    }

    /// The list went away: every read stops. Answers already sent finish.
    func stopReading() {
        for id in Array(reads.keys) + waiting { forgetRead(id) }
    }

    /// Stops a read and forgets its version, so the card reads again when it
    /// shows again. A prompt it already had stays on the card meanwhile.
    private func forgetRead(_ id: AidenHostObjectID) {
        guard reads[id] != nil || waiting.contains(id) else { return }
        cancelRead(id)
        keys[id] = nil
        if entries[id] == .loading { entries[id] = nil }
    }

    private func cancelRead(_ id: AidenHostObjectID) {
        reads.removeValue(forKey: id)?.cancel()
        waiting.removeAll { $0 == id }
        tokens[id] = nil
    }

    private func startWaitingReads() {
        while reads.count < Self.maxConcurrentReads, !waiting.isEmpty {
            read(waiting.removeFirst())
        }
    }

    private func read(_ id: AidenHostObjectID) {
        let token = UUID()
        tokens[id] = token
        let access = source.access(id)
        guard access.canObserve else {
            settle(id, token: token, with: .unavailable)
            return
        }
        let stream: AsyncThrowingStream<AidenRemoteRunEvent, Error>
        do {
            stream = try source.events(id)
        } catch {
            settle(id, token: token, with: .unavailable)
            return
        }
        let timeout = readTimeout
        reads[id] = Task { [weak self] in
            let outcome = await Self.firstPrompt(in: stream, access: access, timeout: timeout)
            guard let self, !Task.isCancelled else { return }
            switch outcome {
            case .cancelled:
                return
            case .prompt(let prompt):
                self.settle(id, token: token, with: prompt.map(Entry.loaded) ?? .unavailable)
            case .nothing:
                self.settle(id, token: token, with: .unavailable)
            }
        }
    }

    private func settle(_ id: AidenHostObjectID, token: UUID, with entry: Entry) {
        guard tokens[id] == token else { return }
        tokens[id] = nil
        reads[id] = nil
        entries[id] = entry
        startWaitingReads()
    }

    enum ReadOutcome: Equatable, Sendable {
        /// The run's open prompt, or nil when the run has none.
        case prompt(AidenPendingPrompt?)
        /// The run ended, failed, or said nothing in time.
        case nothing
        case cancelled
    }

    /// Reads a run until it names its open prompt. A checkpoint snapshot says
    /// it outright; otherwise the first approval or question still open wins.
    /// The run ending, an error, or the timeout means there's nothing to show.
    nonisolated static func firstPrompt(
        in stream: AsyncThrowingStream<AidenRemoteRunEvent, Error>,
        access: AidenPendingPromptAccess,
        timeout: Duration
    ) async -> ReadOutcome {
        await withTaskGroup(of: ReadOutcome.self) { group in
            group.addTask {
                do {
                    for try await event in stream {
                        switch event.kind {
                        case .snapshot(let snapshot):
                            return .prompt(AidenPendingPrompt.make(
                                runId: snapshot.runId, approvals: snapshot.approvals,
                                questions: snapshot.questions, access: access
                            ))
                        case .approvalRequired(let approval):
                            return .prompt(.approval(AidenPendingPrompt.approvalPrompt(approval, runId: event.runId, access: access)))
                        case .questionRequired(let question):
                            return .prompt(.question(AidenPendingPrompt.questionPrompt(question, runId: event.runId, access: access)))
                        case .ended:
                            return .prompt(nil)
                        case .started, .content, .approvalResolved, .questionResolved:
                            continue
                        }
                    }
                    return Task.isCancelled ? .cancelled : .nothing
                } catch {
                    return Task.isCancelled || aidenIsCancellation(error) ? .cancelled : .nothing
                }
            }
            group.addTask {
                do {
                    try await Task.sleep(for: timeout)
                    return .nothing
                } catch {
                    return .cancelled
                }
            }
            let first = await group.next() ?? .cancelled
            group.cancelAll()
            return first
        }
    }

    // MARK: Answering

    /// Sends an approval answer. The card reads as answered at once; if the
    /// machine doesn't take it, the card comes back with why.
    func answer(_ id: AidenHostObjectID, choice: AidenPendingPromptChoice) {
        guard answers[id] == nil, case .loaded(.approval(let prompt)) = entries[id],
              prompt.choices.contains(choice) || prompt.moreChoices.contains(choice) else { return }
        send(id, prompt: .approval(prompt), line: choice.answered) { [source] in
            try await source.respondToApproval(id, prompt, choice)
        }
    }

    /// Sends a quick reply to a question, as `answer` does.
    func reply(_ id: AidenHostObjectID, with reply: AidenPendingQuestionReply) {
        guard answers[id] == nil, case .loaded(.question(let prompt)) = entries[id],
              prompt.replies.contains(reply) else { return }
        let key = UUID()
        send(id, prompt: .question(prompt), line: String(localized: "Answered: \(reply.text)")) { [source] in
            try await source.respondToQuestion(id, prompt, reply, key)
        }
    }

    private func send(
        _ id: AidenHostObjectID,
        prompt: AidenPendingPrompt,
        line: String,
        request: @escaping @MainActor () async throws -> Void
    ) {
        // An answer retires any read in flight: its result would be older.
        cancelRead(id)
        failures[id] = nil
        entries[id] = .answering(prompt, line: line)
        answers[id] = Task { [weak self] in
            do {
                try await request()
                guard let self else { return }
                self.answers[id] = nil
                guard case .answering = self.entries[id] else { return }
                self.entries[id] = .answered(line)
                self.readDeferred(id)
            } catch {
                guard let self else { return }
                self.answers[id] = nil
                guard case .answering = self.entries[id] else { return }
                if let loser = AidenForeignRunResolution.loser(from: error) {
                    // Someone answered first: the card says so, and stays answered.
                    self.entries[id] = .answered(loser.notice)
                    self.readDeferred(id)
                    return
                }
                self.entries[id] = .loaded(prompt)
                if !aidenIsCancellation(error) {
                    self.failures[id] = switch prompt {
                    case .approval: String(localized: "Your answer wasn’t sent. Try again.")
                    case .question: String(localized: "Your reply wasn’t sent. Try again.")
                    }
                }
                self.readDeferred(id)
            }
        }
        startWaitingReads()
    }

    /// The row changed while its answer was out: read it now.
    private func readDeferred(_ id: AidenHostObjectID) {
        guard let key = deferredKeys.removeValue(forKey: id) else { return }
        appear(id, key: key)
    }
}
