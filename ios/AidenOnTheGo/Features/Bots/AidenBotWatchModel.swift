import Foundation
import Observation

protocol AidenBotWatchTransport: Sendable {
    func botWatches(botId: String) async throws -> AidenBotWatchList
    func discoverBotWatchSources(botId: String) async throws -> AidenBotWatchSources
    func saveBotWatch(botId: String, id: String?, request: AidenBotWatchSaveRequest) async throws -> AidenBotWatch
    func setBotWatchEnabled(botId: String, id: String, request: AidenBotWatchActionRequest) async throws -> AidenBotWatch
    func removeBotWatch(botId: String, id: String, request: AidenBotWatchActionRequest) async throws -> AidenBotWatchRemoval
    func testBotWatch(botId: String, request: AidenBotWatchTestRequest) async throws -> AidenBotWatchTestResult
    func runBotWatch(botId: String, id: String, request: AidenBotWatchActionRequest) async throws -> AidenBotWatchRunResult
}
extension AidenRemoteClient: AidenBotWatchTransport {}

struct AidenBotWatchDraft: Codable, Equatable {
    var name = ""
    var prompt = ""
    var templateID: AidenBotWatchTemplateID = .mailMessages
    var sourceChoiceID: String?
    var everyMinutes = 30
    var sender = ""
    var subject = ""
    var unreadOnly = false
    var lookAheadMinutes = 60
    var timezone = TimeZone.current.identifier

    init() {}
    init(watch: AidenBotWatch) {
        name = watch.name
        prompt = watch.prompt
        templateID = watch.templateId
        everyMinutes = watch.everyMinutes
        switch watch.condition {
        case let .email(sender, subject, unread):
            self.sender = sender ?? ""
            self.subject = subject ?? ""
            unreadOnly = unread
        case let .calendar(minutes, zone):
            lookAheadMinutes = minutes
            timezone = zone
        }
    }
    var condition: AidenBotWatchCondition {
        if templateID == .mailMessages {
            return .email(sender: trimmed(sender), subject: trimmed(subject), unreadOnly: unreadOnly)
        }
        return .calendar(lookAheadMinutes: lookAheadMinutes, timezone: timezone)
    }
    var valid: Bool {
        (try? request(revision: nil, mutationID: UUID(), requireSource: false)) != nil
    }
    func request(revision: String?, mutationID: UUID, requireSource: Bool = true) throws -> AidenBotWatchSaveRequest {
        let request = AidenBotWatchSaveRequest(name: name.trimmingCharacters(in: .whitespacesAndNewlines),
            prompt: prompt.trimmingCharacters(in: .whitespacesAndNewlines), condition: condition,
            everyMinutes: everyMinutes, sourceChoiceId: sourceChoiceID, expectedRevision: revision, mutationId: mutationID)
        // A draft without a source can still be edited before foreground discovery.
        try AidenBotWatchWire.text(request.name, "name", limit: 120)
        try AidenBotWatchWire.text(request.prompt, "prompt", limit: 32_768)
        try condition.validate()
        guard AidenBotWatchWire.intervals.contains(everyMinutes), !requireSource || revision != nil || sourceChoiceID != nil else {
            throw AidenBotContractError.invalidField("source")
        }
        return request
    }
    private func trimmed(_ value: String) -> String? {
        let value = value.trimmingCharacters(in: .whitespacesAndNewlines)
        return value.isEmpty ? nil : value
    }
}

/// A frozen command survives an unknown outcome. It can only be replayed with
/// the original mutation identity, revision and fields, never an edited draft.
enum AidenBotWatchMutation: Codable, Equatable {
    case save(id: String?, request: AidenBotWatchSaveRequest)
    case enabled(id: String, request: AidenBotWatchActionRequest)
    case remove(id: String, request: AidenBotWatchActionRequest)
    case run(id: String, request: AidenBotWatchActionRequest)
    var mutationID: UUID {
        switch self {
        case let .save(_, request): request.mutationId
        case let .enabled(_, request), let .remove(_, request), let .run(_, request): request.mutationId
        }
    }
}

private struct AidenBotWatchAttempt: AidenDurablePendingAttempt {
    let mutation: AidenBotWatchMutation
    let createdAt: Date

    var pendingAttemptID: UUID? { mutation.mutationID }
    var pendingAttemptCreatedAt: Date { createdAt }
}

extension AidenBotWatch: AidenBotDraftedItem {}

@MainActor
@Observable
final class AidenBotWatchModel {
    let botID: String
    private let transport: any AidenBotWatchTransport
    private let isCurrent: @MainActor () -> Bool
    private let mayWrite: @MainActor () -> Bool
    private var mutation: AidenDurablePendingMutation<AidenBotWatchAttempt>
    private(set) var list: AidenBotWatchList?
    private(set) var sources: AidenBotWatchSources?
    private(set) var isLoading = false
    /// Finding sources, a test, or a change through the read that follows it.
    /// One at a time, and no draft begins or ends until it is over.
    private var auxiliaryBusy = false
    private(set) var loadError: String?
    /// Something the person has to know before they go on.
    var message: String?
    /// The last change the computer confirmed.
    private(set) var confirmation: AidenBotConfirmation?
    var draft: AidenBotWatchDraft? { get { shownDraft } set { shownDraft = newValue; persistDraft() } }
    private var shownDraft: AidenBotWatchDraft?
    private(set) var baseline: AidenBotWatch?
    private(set) var conflict: AidenBotWatch?
    private(set) var wasRemoved = false
    private(set) var testResult: AidenBotWatchTestResult?
    @ObservationIgnored private var review: AidenBotItemDraftMachine<AidenBotWatch>
    private let draftStore: AidenBotWatchDraftStore?
    private let draftScope: AidenBotWatchDraftStore.Scope?
    @ObservationIgnored private var listRead = AidenReadPhase<AidenBotWatchList>()

    var isBusy: Bool { auxiliaryBusy || mutation.isInFlight }
    var uncertain: Bool { mutation.isUncertain }

    init(botID: String, transport: any AidenBotWatchTransport,
         isCurrent: @escaping @MainActor () -> Bool = { true },
         mayWrite: @escaping @MainActor () -> Bool = { true },
         draftStore: AidenBotWatchDraftStore? = nil, draftScope: AidenBotWatchDraftStore.Scope? = nil) {
        self.botID = botID
        self.transport = transport
        self.isCurrent = isCurrent
        self.mayWrite = mayWrite
        self.draftStore = draftStore
        self.draftScope = draftScope
        let restored = aidenRestoreBotControl(
            load: { try draftStore.flatMap { store in try draftScope.flatMap { try store.load($0) } } },
            attempt: { loaded -> AidenBotWatchAttempt? in
                guard let pending = loaded.pending, let pendingSince = loaded.pendingSince else { return nil }
                return AidenBotWatchAttempt(mutation: pending, createdAt: pendingSince)
            },
            readErrorMessage: "The saved watch draft couldn’t be read. Inspect watches on your computer before making changes."
        )
        self.mutation = restored.mutation
        self.review = AidenBotItemDraftMachine(restoring: restored.state?.baseline, listRevision: nil, hasDraft: restored.state?.draft != nil)
        shownDraft = restored.state?.draft
        baseline = review.base
        if let readErrorMessage = restored.message { message = readErrorMessage }
    }

    var canWrite: Bool { mutation.canWrite && isCurrent() && mayWrite() && list?.supported == true }
    var canEditDraft: Bool { canWrite && !isBusy && !uncertain }
    var selectedTemplate: AidenBotWatchTemplate? { list?.templates.first { $0.id == draft?.templateID } }
    var eligibleSources: [AidenBotWatchSourceChoice] { sources?.choices.filter { $0.templateId == draft?.templateID } ?? [] }
    var canSave: Bool {
        canEditDraft && conflict == nil && !wasRemoved && draft?.valid == true
            && selectedTemplate?.available == true
            && (draft?.sourceChoiceID != nil || baseline?.templateId == draft?.templateID)
            && selectedTemplate?.intervals.contains(draft?.everyMinutes ?? 0) == true
            && (draft?.sourceChoiceID == nil || eligibleSources.contains { $0.id == draft?.sourceChoiceID && $0.available })
    }
    var canTestDraft: Bool {
        canEditDraft && conflict == nil && !wasRemoved && selectedTemplate?.available == true
            && (draft?.sourceChoiceID != nil || baseline?.condition == draft?.condition)
    }

    func load() async {
        guard isCurrent() else { return }
        let read = listRead.begin()
        publishListRead()
        defer { listRead.cancel(read); publishListRead() }
        do {
            let loaded = try await transport.botWatches(botId: botID)
            guard isCurrent(), loaded.watches.allSatisfy({ $0.botId == botID }), listRead.finish(read, loaded) else { return }
            publishListRead()
            send(.listed(loaded.watches, revision: nil))
            reconcile(loaded)
        } catch {
            guard isCurrent() else { return }
            listRead.fail(read, "Watches couldn’t be loaded. Connect to your paired computer and try again.")
        }
    }

    private func send(_ event: AidenBotItemDraftMachine<AidenBotWatch>.Event) {
        let effects = review.handle(event)
        if baseline != review.base { baseline = review.base }
        if conflict != review.conflict { conflict = review.conflict }
        if wasRemoved != review.wasRemoved { wasRemoved = review.wasRemoved }
        for effect in effects {
            switch effect {
            case .persist: persistDraft()
            }
        }
    }

    /// For a settled change, which saves the draft's absence with its own.
    private func endDraft() {
        send(.ended)
        shownDraft = nil
        newDraftBaseline = nil
    }

    @ObservationIgnored private var newDraftBaseline: AidenBotWatchDraft?

    private func defaultNewDraft() -> AidenBotWatchDraft {
        var started = AidenBotWatchDraft()
        if let first = list?.templates.first(where: \.available) {
            started.templateID = first.id
            started.everyMinutes = first.intervals.first ?? 30
        }
        return started
    }

    private func publishListRead() {
        if list != listRead.value { list = listRead.value }
        if isLoading != listRead.isLoading { isLoading = listRead.isLoading }
        if loadError != listRead.failure { loadError = listRead.failure }
    }

    func begin(watch: AidenBotWatch? = nil) {
        guard !isBusy, !uncertain else { return }
        send(.began(watch, listRevision: nil))
        testResult = nil
        if let watch {
            newDraftBaseline = nil
            draft = AidenBotWatchDraft(watch: watch)
        } else {
            let started = defaultNewDraft()
            newDraftBaseline = started
            draft = started
        }
    }

    /// Opens a watch to look at or change. False when it can't be opened now.
    /// A draft kept from before is carried on with, never replaced.
    func open(_ watch: AidenBotWatch) -> Bool {
        if hasChanges {
            guard baseline?.id != watch.id else { return true }
            message = "Continue or discard your saved draft before opening another watch."
            return false
        }
        guard !isBusy, !uncertain else { return false }
        begin(watch: watch)
        return draft != nil
    }

    /// Whether the draft holds anything Back should keep.
    var hasChanges: Bool {
        guard let draft else { return false }
        if let baseline { return draft != AidenBotWatchDraft(watch: baseline) }
        return draft != (newDraftBaseline ?? defaultNewDraft())
    }

    /// The editor closed. A draft nobody changed is not worth keeping.
    func leave() {
        if !hasChanges, conflict == nil { discardDraft() }
    }

    /// The draft remains in this model when the page closes or connectivity changes.
    func discardDraft() {
        guard !isBusy, !uncertain else { return }
        send(.ended)
        draft = nil
        newDraftBaseline = nil
        testResult = nil
    }

    func selectTemplate(_ id: AidenBotWatchTemplateID) {
        guard canEditDraft else { return }
        draft?.templateID = id
        draft?.sourceChoiceID = nil
        let interval = selectedTemplate?.intervals.first ?? 30
        draft?.everyMinutes = interval
        testResult = nil
    }

    func useLatestRevision() {
        guard canEditDraft, conflict != nil else { return }
        testResult = nil
        send(.keptWithLatest(listRevision: nil))
    }

    func discover() async {
        guard canEditDraft, selectedTemplate?.available == true else { return }
        auxiliaryBusy = true
        defer { auxiliaryBusy = false }
        do {
            let loaded = try await transport.discoverBotWatchSources(botId: botID)
            guard isCurrent() else { return }
            sources = loaded
            if let selected = draft?.sourceChoiceID, !loaded.choices.contains(where: { $0.id == selected && $0.available }) {
                draft?.sourceChoiceID = nil
            }
        } catch {
            if isCurrent() {
                message = "Sources couldn’t be found. Connect the provider or grant access on your computer, then try again."
            }
        }
    }

    func saveDraft() async {
        guard canSave, let draft, let request = try? draft.request(revision: baseline?.revision, mutationID: UUID()) else { return }
        await performNew(.save(id: baseline?.id, request: request))
    }

    func setEnabled(_ watch: AidenBotWatch, _ enabled: Bool) async {
        guard canWrite, !isBusy, !uncertain else { return }
        await performNew(.enabled(id: watch.id, request: .init(expectedRevision: watch.revision, mutationId: UUID(), enabled: enabled)))
    }

    func remove(_ watch: AidenBotWatch) async {
        guard canWrite, !isBusy, !uncertain else { return }
        await performNew(.remove(id: watch.id, request: .init(expectedRevision: watch.revision, mutationId: UUID())))
    }

    func run(_ watch: AidenBotWatch) async {
        guard canWrite, !isBusy, !uncertain else { return }
        await performNew(.run(id: watch.id, request: .init(expectedRevision: watch.revision, mutationId: UUID())))
    }

    func testDraft() async {
        guard canTestDraft, let draft else { return }
        let request: AidenBotWatchTestRequest
        if let source = draft.sourceChoiceID {
            request = .draft(sourceChoiceId: source, condition: draft.condition)
        } else if let baseline {
            request = .saved(id: baseline.id, expectedRevision: baseline.revision)
        } else { return }
        await test(request)
    }

    func testSaved(_ watch: AidenBotWatch) async {
        guard canWrite, !isBusy, !uncertain else { return }
        await test(.saved(id: watch.id, expectedRevision: watch.revision))
    }

    private func test(_ request: AidenBotWatchTestRequest) async {
        auxiliaryBusy = true
        defer { auxiliaryBusy = false }
        do {
            let result = try await transport.testBotWatch(botId: botID, request: request)
            guard isCurrent() else { return }
            testResult = result
            confirm("The test check finished.", .success)
        } catch {
            guard isCurrent() else { return }
            message = "The test check couldn’t finish. It didn’t run the Bot or change the saved baseline."
            await load()
        }
    }

    func retryPending(now: Date = Date()) async {
        guard canWrite, !isBusy else { return }
        switch mutation.beginRetry(now: now, persist: { persistStore(pending: $0) }) {
        case let .started(attempt):
            await dispatch(attempt)
        case .expired:
            message = "This outcome is still unknown. Inspect the watch on your computer before making another change."
        case .storageBlocked:
            message = "The request couldn’t be saved safely on this phone. No new request was sent."
        case .unavailable, .rejectedBeforeWrite:
            return
        }
    }

    private func performNew(_ command: AidenBotWatchMutation) async {
        guard isCurrent(), mayWrite(), !isBusy else { return }
        let attempt = AidenBotWatchAttempt(mutation: command, createdAt: Date())
        switch mutation.begin(attempt, persist: { persistStore(pending: $0) }) {
        case .started:
            confirmation = nil
            await dispatch(attempt)
        case .storageBlocked:
            message = "The request couldn’t be saved safely on this phone. No new request was sent."
        case .unavailable, .rejectedBeforeWrite:
            return
        }
    }

    private func dispatch(_ attempt: AidenBotWatchAttempt) async {
        let command = attempt.mutation
        let nonce = command.mutationID
        auxiliaryBusy = true
        // Reject loads begun before the write. A fresh GET follows every outcome.
        listRead.void()
        publishListRead()
        defer {
            mutation.abandonInFlightIfUnsettled(matching: nonce)
            auxiliaryBusy = false
        }
        do {
            switch command {
            case let .save(id, request):
                let updated = try await transport.saveBotWatch(botId: botID, id: id, request: request)
                guard isCurrent(), updated.botId == botID else { return }
                endDraft()
                if settlePending(matching: nonce) { confirm("Watch saved.", .success) }
            case let .enabled(id, request):
                let updated = try await transport.setBotWatchEnabled(botId: botID, id: id, request: request)
                guard isCurrent(), updated.botId == botID, updated.id == id else { return }
                send(.itemSaved(updated, over: request.expectedRevision))
                if settlePending(matching: nonce) {
                    confirm(updated.enabled ? "Watch resumed." : "Watch paused.", .soft)
                }
            case let .remove(id, request):
                let result = try await transport.removeBotWatch(botId: botID, id: id, request: request)
                guard isCurrent(), result.id == id else { return }
                if result.removed, baseline?.id == id { endDraft() }
                if settlePending(matching: nonce) {
                    if result.removed {
                        confirm("Watch deleted.", .firm)
                    } else {
                        message = "The watch wasn’t deleted. Refresh and try again."
                    }
                }
            case let .run(id, request):
                let result = try await transport.runBotWatch(botId: botID, id: id, request: request)
                guard isCurrent(), result.id == id else { return }
                if settlePending(matching: nonce) {
                    if result.admitted {
                        confirm("Run requested on your computer.", .actionStarted, showsWords: true)
                    } else {
                        message = "Run was not started. Check the Bot’s current policy and limits on your computer."
                    }
                }
            }
        } catch {
            guard isCurrent() else { return }
            // A concurrent authoritative read may already have settled this
            // command. Its late retry failure cannot make it unknown again.
            let resolution = mutation.resolveFailure(matching: nonce, error: error) { settlingID in
                persistStore(pending: nil, settling: settlingID)
            }
            switch resolution {
            case .superseded:
                return
            case .retainedUncertain:
                message = "The computer may have accepted this change. Refresh to check, or retry the same request. Your draft is kept."
            case let .clearedDefiniteRefusal(blocked):
                if !blocked {
                    if case let AidenRemoteClientError.server(status, _) = error, status == 409 {
                        message = "This watch changed on your computer. Your draft is kept. Review the latest saved version before saving again."
                    } else {
                        message = "That change wasn’t confirmed. Refresh and review the watch before trying again. Your draft is kept."
                    }
                }
            }
        }
        await load()
    }

    private func confirm(_ words: String, _ haptic: AidenHapticEvent?, showsWords: Bool = false) {
        confirmation = AidenBotConfirmation(words: words, haptic: haptic, showsWords: showsWords)
    }

    @discardableResult
    private func settlePending(matching id: UUID) -> Bool {
        mutation.settle(matching: id) { settlingID in
            persistStore(pending: nil, settling: settlingID)
        }
    }

    private func persistDraft() {
        let currentAttempt = mutation.pending
        if persistStore(pending: currentAttempt) == .storageFailed {
            mutation.recordStorageFailure()
        }
    }

    private func persistStore(pending: AidenBotWatchAttempt?, settling mutationID: UUID? = nil) -> AidenDurablePendingMutation<AidenBotWatchAttempt>.PersistOutcome {
        guard isCurrent() else { return .rejectedBeforeWrite }
        guard let draftStore, let draftScope else { return .saved }
        do {
            try draftStore.save(.init(draft: draft, baseline: baseline, pending: pending?.mutation, pendingSince: pending?.createdAt), scope: draftScope, settling: mutationID)
            return .saved
        } catch {
            message = "This phone couldn’t retain the watch draft safely. Inspect the watch on your computer before making changes."
            return .storageFailed
        }
    }

    private func reconcile(_ loaded: AidenBotWatchList) {
        guard mutation.isUncertain, let pending = mutation.pending?.mutation else { return }
        switch pending {
        case let .save(nil, request):
            // Creation uses its mutation UUID as the resource ID. Never match by labels or text.
            if loaded.watches.contains(where: { UUID(uuidString: $0.id) == request.mutationId }) {
                endDraft()
                if settlePending(matching: request.mutationId) {
                    confirm("Watch saved on your computer.", nil)
                }
            }
        case let .remove(id, request):
            if !loaded.watches.contains(where: { $0.id == id }) {
                if baseline?.id == id { endDraft() }
                if settlePending(matching: request.mutationId) {
                    confirm("Watch deleted on your computer.", nil)
                }
            }
        case .save, .enabled, .run:
            // Another client can publish the same values at a newer revision.
            // Only the frozen command's successful response/replay settles it.
            break
        }
    }
}
