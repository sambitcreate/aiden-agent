import Foundation
import Observation

/// Where the Inbox's prompt cards read and answer, one machine at a time. The
/// live source goes through the row's own machine; tests pass their own.
@MainActor
struct AidenPendingPromptSource {
    var access: @MainActor (AidenHostObjectID) -> AidenPendingPromptAccess
    /// The row's current run, from its start or the host's checkpoint.
    var events: @MainActor (AidenHostObjectID) throws -> AsyncThrowingStream<AidenRemoteRunEvent, Error>
    /// Revision 73 (`runs:prompt-snapshot`): returns a direct JSON prompt
    /// snapshot fetch when the row's host holds `.runsPromptSnapshot`, or `nil`
    /// on revision <= 72 hosts so `read(_:)` uses `events` instead.
    var snapshot: @MainActor (AidenHostObjectID) throws -> (@Sendable () async throws -> AidenCurrentRunPendingPrompt)? = { _ in nil }
    var respondToApproval: @MainActor (AidenHostObjectID, AidenPendingApprovalPrompt, AidenPendingPromptChoice) async throws -> Void
    var respondToQuestion: @MainActor (AidenHostObjectID, AidenPendingQuestionPrompt, AidenPendingQuestionReply, UUID) async throws -> Void
    /// The machine took an answer on `id` (or someone else's came first):
    /// the row's machine is read again so the row moves on.
    var answered: @MainActor (AidenHostObjectID) -> Void = { _ in }
    /// How an answer settled, for the row's Live Activity: the same update a
    /// notification action's answer makes.
    var settled: @MainActor (AidenHostObjectID, AidenPendingPromptSettlement) async -> Void = { _, _ in }
}

/// What an answer from a prompt card did, as the Live Activity needs it.
enum AidenPendingPromptSettlement: Equatable, Sendable {
    /// `decision` is this phone's answer when the machine took it, or the
    /// winner's when someone answered first (nil when it doesn't say).
    case approval(approvalID: String, decision: AgentRunApprovalAnswer?)
    /// `landed` is false when someone else answered first.
    case question(landed: Bool)
}

extension AidenPendingPromptSource {
    /// Each row over the machine the Inbox store reads it from. A row whose
    /// machine is gone, or a pairing that changed, reads nothing.
    static func live(
        _ store: AidenUnifiedInboxStore,
        liveActivities: AidenRemoteLiveActivityManager = .shared
    ) -> Self {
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
            snapshot: { id in
                guard let connection = store.promptHost(for: id),
                      connection.installation.hasNegotiatedAccess(to: .runsPromptSnapshot) else {
                    return nil
                }
                let remoteClient = try client(id)
                let chatId = id.objectId
                return { try await remoteClient.currentRunPendingPrompt(chatId: chatId) }
            },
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
            },
            answered: { id in store.refreshMachine(of: id) },
            settled: { id, settlement in
                switch settlement {
                case let .approval(approvalID, decision):
                    await liveActivities.approvalAnswered(approvalID: approvalID, decision: decision)
                case let .question(landed):
                    await liveActivities.questionAnswered(
                        instanceID: id.instanceId,
                        chatID: id.objectId,
                        landed: landed
                    )
                }
            }
        )
    }
}

/// The Inbox's prompt cards: for each Needs you row that waits on an approval
/// or a question, the prompt itself, read from the row's run while the row is
/// on screen, and answered in place.
///
/// Reads start when a card appears and stop when it goes; at most
/// `maxConcurrentReads` run at once and the rest wait their turn. A read
/// follows the run until it goes quiet, so a prompt the replay shows as
/// resolved never lands, and closes once it knows what is still open. A newer
/// read, or an answer, retires an older one, so a late reply never lands over
/// newer state. An answer shows at once and comes back if the machine
/// doesn't take it.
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
    /// The version of each row its card's prompt was read for.
    private var promptVersions: [AidenHostObjectID: String] = [:]

    @ObservationIgnored private let source: AidenPendingPromptSource
    @ObservationIgnored private let readTimeout: Duration
    @ObservationIgnored private let settleDelay: Duration
    @ObservationIgnored private var reads: [AidenHostObjectID: Task<Void, Never>] = [:]
    @ObservationIgnored private var waiting: [AidenHostObjectID] = []
    @ObservationIgnored private var keys: [AidenHostObjectID: String] = [:]
    @ObservationIgnored private var tokens: [AidenHostObjectID: UUID] = [:]
    @ObservationIgnored private var answers: [AidenHostObjectID: Task<Void, Never>] = [:]
    /// A newer version of a row seen while its answer was out, read once it lands.
    @ObservationIgnored private var deferredKeys: [AidenHostObjectID: String] = [:]

    /// `settleDelay` is how long a run must go quiet before what it has said
    /// so far counts as its open prompt.
    init(source: AidenPendingPromptSource, readTimeout: Duration = .seconds(8), settleDelay: Duration = .milliseconds(250)) {
        self.source = source
        self.readTimeout = readTimeout
        self.settleDelay = settleDelay
    }

    /// The version of a row the card was read for: a new turn, prompt or state
    /// on the row reads it again.
    static func key(for summary: AidenChatSummary) -> String { summary.inboxPromptVersion }

    func entry(for id: AidenHostObjectID) -> Entry? { entries[id] }

    /// Rows answered from their card, sent or confirmed. The Inbox counts them
    /// as handled until the machine's next list catches up.
    var answeredIDs: Set<AidenHostObjectID> {
        Set(entries.compactMap { id, entry in
            switch entry {
            case .answering, .answered: id
            case .loading, .loaded, .unavailable: nil
            }
        })
    }

    /// The rows in `answeredIDs`, each with the version of the row its answer
    /// was for. The Inbox counts a row as handled only while its machine still
    /// lists that version, so a new prompt on the same chat counts again.
    var answeredVersions: [AidenHostObjectID: String] {
        entries.reduce(into: [:]) { versions, pair in
            switch pair.value {
            case .answering, .answered:
                if let version = promptVersions[pair.key] { versions[pair.key] = version }
            case .loading, .loaded, .unavailable:
                break
            }
        }
    }

    /// Whether this phone may read runs on `id`'s machine right now. A card
    /// whose machine was briefly out of reach reads again once this turns true.
    func canRead(_ id: AidenHostObjectID) -> Bool { source.access(id).canObserve }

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
        // A prompt or an answer already on the card stays while it reads again.
        switch entries[id] {
        case nil, .unavailable, .loading: entries[id] = .loading
        case .loaded, .answering, .answered: break
        }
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
            promptVersions[id] = nil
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
            // The machine is out of reach for now, not empty: the row shows
            // plain, and reads again when it comes back or shows again.
            tokens[id] = nil
            keys[id] = nil
            if entries[id] == .loading { entries[id] = nil }
            startWaitingReads()
            return
        }
        let version = keys[id]
        let snapshotFetch: (@Sendable () async throws -> AidenCurrentRunPendingPrompt)?
        do {
            snapshotFetch = try source.snapshot(id)
        } catch {
            keys[id] = nil
            settle(id, token: token, version: nil, with: .unavailable)
            return
        }
        if let snapshotFetch {
            let timeout = readTimeout
            reads[id] = Task { [weak self] in
                let outcome = await Self.openPrompt(from: snapshotFetch, access: access, timeout: timeout)
                guard let self, !Task.isCancelled else { return }
                switch outcome {
                case .cancelled:
                    return
                case .prompt(let prompt):
                    self.settle(id, token: token, version: version, with: prompt.map(Entry.loaded) ?? .unavailable)
                case .nothing:
                    self.settle(id, token: token, version: version, with: .unavailable, readsAgain: true)
                case .fallbackToStream:
                    guard self.tokens[id] == token else { return }
                    self.startStreamRead(id, token: token, version: version, access: access)
                }
            }
            return
        }
        startStreamRead(id, token: token, version: version, access: access)
    }

    private func startStreamRead(
        _ id: AidenHostObjectID,
        token: UUID,
        version: String?,
        access: AidenPendingPromptAccess
    ) {
        let stream: AsyncThrowingStream<AidenRemoteRunEvent, Error>
        do {
            stream = try source.events(id)
        } catch {
            // The next appearance tries again.
            keys[id] = nil
            settle(id, token: token, version: nil, with: .unavailable)
            return
        }
        let timeout = readTimeout
        let settleDelay = settleDelay
        reads[id] = Task { [weak self] in
            let outcome = await Self.openPrompt(in: stream, access: access, timeout: timeout, settleDelay: settleDelay)
            guard let self, !Task.isCancelled else { return }
            switch outcome {
            case .cancelled:
                return
            case .prompt(let prompt):
                self.settle(id, token: token, version: version, with: prompt.map(Entry.loaded) ?? .unavailable)
            case .nothing, .fallbackToStream:
                self.settle(id, token: token, version: version, with: .unavailable, readsAgain: true)
            }
        }
    }

    /// `version` is the row's version the read was for. `readsAgain` for a
    /// read that failed: it says nothing of the run, so the next appearance tries again.
    private func settle(
        _ id: AidenHostObjectID,
        token: UUID,
        version: String?,
        with entry: Entry,
        readsAgain: Bool = false
    ) {
        guard tokens[id] == token else { return }
        if readsAgain { keys[id] = nil }
        tokens[id] = nil
        reads[id] = nil
        // A card this phone answered keeps saying so when the run has
        // nothing left open, now for this version too; the row leaves once
        // its machine's list says so.
        if entry == .unavailable, case .answered = entries[id] {
            if let version { promptVersions[id] = version }
            startWaitingReads()
            return
        }
        if case .loaded = entry { promptVersions[id] = version }
        entries[id] = entry
        startWaitingReads()
    }

    enum ReadOutcome: Equatable, Sendable {
        /// The run's open prompt, or nil when the run has none.
        case prompt(AidenPendingPrompt?)
        /// The run ended, failed, or said nothing in time.
        case nothing
        /// The direct JSON snapshot exceeded the host's response cap (HTTP 413); fall back to SSE.
        case fallbackToStream
        case cancelled
    }

    /// Revision 73 (`runs:prompt-snapshot`): reads a chat's current pending
    /// approval or question in a single JSON call with no SSE stream and no
    /// settle delay, using the same `AidenPendingPrompt` projection as SSE.
    nonisolated static func openPrompt(
        from fetch: @escaping @Sendable () async throws -> AidenCurrentRunPendingPrompt,
        access: AidenPendingPromptAccess,
        timeout: Duration
    ) async -> ReadOutcome {
        await withTaskGroup(of: ReadOutcome.self) { group in
            group.addTask {
                do {
                    let snapshot = try await fetch()
                    if Task.isCancelled { return .cancelled }
                    guard let runId = snapshot.runId else { return .prompt(nil) }
                    return .prompt(AidenPendingPrompt.make(
                        runId: runId,
                        approvals: snapshot.approvals,
                        questions: snapshot.questions,
                        access: access
                    ))
                } catch {
                    if Task.isCancelled || aidenIsCancellation(error) { return .cancelled }
                    if case AidenRemoteClientError.server(413, _) = error { return .fallbackToStream }
                    if case AidenRemoteClientError.unexpectedStatus(413) = error { return .fallbackToStream }
                    return .nothing
                }
            }
            group.addTask {
                do { try await Task.sleep(for: timeout) } catch { return .cancelled }
                return .nothing
            }
            let first = await group.next() ?? .cancelled
            group.cancelAll()
            return first
        }
    }

    /// Reads a run until it goes quiet, then names what is still open. The
    /// host replays a run from its start or a checkpoint, so a prompt can be
    /// asked and answered before the replay catches up: a resolution removes
    /// it, and only what is open once the run stops talking for `settleDelay`
    /// counts. The run ending means nothing is open. A run that never goes
    /// quiet names what it has open at `timeout`; one that said nothing, or
    /// failed, has nothing to show.
    nonisolated static func openPrompt(
        in stream: AsyncThrowingStream<AidenRemoteRunEvent, Error>,
        access: AidenPendingPromptAccess,
        timeout: Duration,
        settleDelay: Duration
    ) async -> ReadOutcome {
        let heard = AidenOpenRunPromptsHeard()
        return await withTaskGroup(of: ReadOutcome.self) { group in
            group.addTask {
                do {
                    for try await event in stream {
                        if await heard.apply(event) {
                            return .prompt(nil)
                        }
                    }
                    if Task.isCancelled { return .cancelled }
                    return await heard.outcome(access: access)
                } catch {
                    return Task.isCancelled || aidenIsCancellation(error) ? .cancelled : .nothing
                }
            }
            group.addTask {
                var last = 0
                while true {
                    do { try await Task.sleep(for: settleDelay) } catch { return .cancelled }
                    let count = await heard.count
                    if count > 0, count == last { return await heard.outcome(access: access) }
                    last = count
                }
            }
            group.addTask {
                do { try await Task.sleep(for: timeout) } catch { return .cancelled }
                return await heard.outcome(access: access)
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
        let taken = AidenPendingPromptSettlement.approval(
            approvalID: prompt.approvalId,
            decision: choice.decision == .allow ? .allow : .deny
        )
        send(id, prompt: .approval(prompt), line: choice.answered, taken: taken) { [source] in
            try await source.respondToApproval(id, prompt, choice)
        }
    }

    /// Sends a quick reply to a question, as `answer` does.
    func reply(_ id: AidenHostObjectID, with reply: AidenPendingQuestionReply) {
        guard answers[id] == nil, case .loaded(.question(let prompt)) = entries[id],
              prompt.replies.contains(reply) else { return }
        let key = UUID()
        send(
            id,
            prompt: .question(prompt),
            line: String(localized: "Answered: \(reply.text)"),
            taken: .question(landed: true)
        ) { [source] in
            try await source.respondToQuestion(id, prompt, reply, key)
        }
    }

    private func send(
        _ id: AidenHostObjectID,
        prompt: AidenPendingPrompt,
        line: String,
        taken: AidenPendingPromptSettlement,
        request: @escaping @MainActor () async throws -> Void
    ) {
        // An answer retires any read in flight: its result would be older.
        // The version that read was for is read again once the answer lands.
        if reads[id] != nil || waiting.contains(id), let key = keys[id] {
            deferredKeys[id] = deferredKeys[id] ?? key
            keys[id] = nil
        }
        cancelRead(id)
        failures[id] = nil
        entries[id] = .answering(prompt, line: line)
        answers[id] = Task { [weak self] in
            let outcome: Result<Void, Error>
            do {
                try await request()
                outcome = .success(())
            } catch {
                outcome = .failure(error)
            }
            guard let self else { return }
            self.answers[id] = nil
            // Whatever happened, a version seen meanwhile is read now.
            defer { self.readDeferred(id) }
            // The row may have left the list meanwhile. Its machine and its
            // Live Activity hear how the answer went either way.
            var isShown = false
            if case .answering = self.entries[id] { isShown = true }
            switch outcome {
            case .success:
                if isShown { self.entries[id] = .answered(line) }
                self.source.answered(id)
                await self.source.settled(id, taken)
            case .failure(let error):
                if let loser = AidenForeignRunResolution.loser(from: error) {
                    // Someone answered first: the card says so, and stays answered.
                    if isShown { self.entries[id] = .answered(loser.notice) }
                    self.source.answered(id)
                    await self.source.settled(id, Self.settlement(lost: loser, prompt: prompt))
                    return
                }
                guard isShown else { return }
                self.entries[id] = .loaded(prompt)
                if !aidenIsCancellation(error) {
                    self.failures[id] = switch prompt {
                    case .approval: String(localized: "Your answer wasn’t sent. Try again.")
                    case .question: String(localized: "Your reply wasn’t sent. Try again.")
                    }
                }
            }
        }
        startWaitingReads()
    }

    /// The Live Activity update for an answer someone else's beat.
    private static func settlement(
        lost loser: AidenForeignRunResolution,
        prompt: AidenPendingPrompt
    ) -> AidenPendingPromptSettlement {
        switch prompt {
        case .approval(let approval):
            let winner: AgentRunApprovalAnswer? = switch loser.prompt {
            case .approval(.allow?): .allow
            case .approval(.deny?): .deny
            case .approval(nil), .question: nil
            }
            return .approval(approvalID: approval.approvalId, decision: winner)
        case .question:
            return .question(landed: false)
        }
    }

    /// The row changed while its answer was out: read it now.
    private func readDeferred(_ id: AidenHostObjectID) {
        guard let key = deferredKeys.removeValue(forKey: id) else { return }
        appear(id, key: key)
    }
}

/// What a run has said so far: how many events, and which prompts are still
/// open after the resolutions among them.
private actor AidenOpenRunPromptsHeard {
    private(set) var count = 0
    private var runId: String?
    private var approvals: [AidenRemoteRunApproval] = []
    private var questions: [AidenRemoteRunQuestion] = []

    /// Takes one event; true once the run has ended, so nothing is open.
    func apply(_ event: AidenRemoteRunEvent) -> Bool {
        count += 1
        if runId != event.runId {
            runId = event.runId
            approvals = []
            questions = []
        }
        switch event.kind {
        case .snapshot(let snapshot):
            runId = snapshot.runId
            approvals = snapshot.approvals
            questions = snapshot.questions
        case .approvalRequired(let approval):
            approvals.removeAll { $0.approvalId == approval.approvalId }
            approvals.append(approval)
        case .approvalResolved(let approvalId, _):
            approvals.removeAll { $0.approvalId == approvalId }
        case .questionRequired(let question):
            questions.removeAll { $0.promptId == question.promptId }
            questions.append(question)
        case .questionResolved(let promptId, _):
            questions.removeAll { $0.promptId == promptId }
        case .ended:
            approvals = []
            questions = []
            return true
        case .started, .content:
            break
        }
        return false
    }

    /// The open prompt once the run said something; nothing to show otherwise.
    func outcome(access: AidenPendingPromptAccess) -> AidenPendingPromptLoader.ReadOutcome {
        guard count > 0, let runId else { return .nothing }
        return .prompt(AidenPendingPrompt.make(runId: runId, approvals: approvals, questions: questions, access: access))
    }
}
