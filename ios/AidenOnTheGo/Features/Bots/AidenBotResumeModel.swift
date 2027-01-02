import Foundation
import Observation

protocol AidenBotResumeTransport: Sendable {
    func botRoutineResumeStatus(botId: String) async throws -> AidenBotResumeStatus
    func resumeBotSession(botId: String, idempotencyKey: UUID, acknowledgeUnknownCost: Bool, expectedSubmissionId: String?, expectedCostReceiptId: String?) async throws -> AidenBotSessionStateView
}
extension AidenRemoteClient: AidenBotResumeTransport {}

extension AidenBotResumeAttempt: AidenDurablePendingAttempt {
    var pendingAttemptID: UUID? { key }
    var pendingAttemptCreatedAt: Date { createdAt }
}

/// Only a recognized before-effect refusal may release a first Resume key.
/// Unknown/unfinished outcome codes (including a 409) preserve the exact body;
/// neither the HTTP status nor retryable flag proves an effect did not occur.
func aidenBotResumeFailureIsAmbiguous(_ error: Error) -> Bool {
    AidenRemoteFailureClassification.isAmbiguous(error, policy: .beforeEffectRefusal())
}

/// The check before a first Resume, and the consent an unconfirmed cost needs.
/// Both are for one visit and one version of the session. A request that has
/// gone out is the durable mutation's.
struct AidenBotResumeGateMachine: Equatable, Sendable {
    typealias Token = Int

    /// What the person is asked to accept: one interrupted request and its receipt.
    struct Terms: Equatable, Sendable {
        let submissionID: String
        let costReceiptID: String
    }

    enum State: Equatable, Sendable {
        case idle
        /// Once the person has left, its answer is dropped, but another check
        /// still waits for it.
        case checking(Token, version: String, hasLeft: Bool)
        case awaitingConsent(Terms, version: String)
    }

    enum Event: Equatable, Sendable {
        case asked(version: String)
        /// No terms when nothing has to be accepted.
        case checked(Token, Terms?, version: String)
        case checkFailed(Token)
        /// Resuming stopped being allowed while the check was out.
        case checkAbandoned(Token)
        case confirmed(version: String)
        case cancelled
        case left
    }

    enum Effect: Equatable, Sendable {
        case check(Token)
        case resume(Terms?)
        case explainFailedCheck
    }

    private(set) var state: State = .idle
    private var lastToken: Token = 0

    var isChecking: Bool {
        if case .checking = state { return true }
        return false
    }

    var needsConsent: Bool {
        if case .awaitingConsent = state { return true }
        return false
    }

    mutating func handle(_ event: Event) -> [Effect] {
        switch (event, state) {
        case (.asked(let version), .idle), (.asked(let version), .awaitingConsent):
            lastToken += 1
            state = .checking(lastToken, version: version, hasLeft: false)
            return [.check(lastToken)]

        case (.checked(let token, let terms, let now), .checking(let current, let version, let hasLeft)):
            guard token == current else { return [] }
            state = .idle
            guard !hasLeft, now == version else { return [] }
            guard let terms else { return [.resume(nil)] }
            state = .awaitingConsent(terms, version: version)
            return []
        case (.checkFailed(let token), .checking(let current, _, let hasLeft)):
            guard token == current else { return [] }
            state = .idle
            return hasLeft ? [] : [.explainFailedCheck]
        case (.checkAbandoned(let token), .checking(let current, _, _)):
            if token == current { state = .idle }
            return []
        case (.checked, .idle), (.checked, .awaitingConsent),
             (.checkFailed, .idle), (.checkFailed, .awaitingConsent),
             (.checkAbandoned, .idle), (.checkAbandoned, .awaitingConsent):
            return []

        case (.confirmed(let now), .awaitingConsent(let terms, let version)):
            state = .idle
            return now == version ? [.resume(terms)] : []

        case (.left, .checking(let token, let version, _)):
            state = .checking(token, version: version, hasLeft: true)
            return []
        case (.left, .awaitingConsent), (.cancelled, .awaitingConsent):
            state = .idle
            return []
        case (.left, .idle), (.cancelled, .idle), (.cancelled, .checking):
            return []

        case (.asked, .checking), (.confirmed, .idle), (.confirmed, .checking):
            AidenMachineTrace.refused(event, in: state, by: Self.self)
            return []
        }
    }
}

@MainActor @Observable
final class AidenBotResumeModel {
    static let confirmation = "The cost of an earlier provider request is unconfirmed. Resuming may incur another charge. Known spending limits still apply."
    let botID: String
    private let transport: any AidenBotResumeTransport
    private let mayResume: @MainActor () -> Bool
    private let version: @MainActor () -> String
    private let store: AidenBotRoutineControlStore?
    private let scope: AidenBotRoutineControlStore.Scope?
    private let storageGeneration: String?
    private var mutation: AidenDurablePendingMutation<AidenBotResumeAttempt>
    private(set) var needsConsent = false
    private var preflightBusy = false
    var message: String?
    @ObservationIgnored private var gate = AidenBotResumeGateMachine()
    @ObservationIgnored private var page = AidenBotVisitMachine()

    var pending: AidenBotResumeAttempt? { mutation.pending }
    var busy: Bool { preflightBusy || mutation.isInFlight }

    init(botID: String, transport: any AidenBotResumeTransport,
         mayResume: @escaping @MainActor () -> Bool = { true }, version: @escaping @MainActor () -> String = { "current" },
         store: AidenBotRoutineControlStore? = nil, scope: AidenBotRoutineControlStore.Scope? = nil) {
        self.botID = botID; self.transport = transport; self.mayResume = mayResume; self.version = version; self.store = store; self.scope = scope
        let generation = scope.flatMap { store?.generation(for: $0) }
        self.storageGeneration = generation
        let restored = aidenRestoreBotControl(
            load: { try store.flatMap { s in try scope.flatMap { try s.load($0) } } },
            attempt: { $0.resume },
            storageGeneration: generation,
            currentStorageGeneration: scope.flatMap { capturedScope in
                store.map { capturedStore in { capturedStore.generation(for: capturedScope) } }
            },
            readErrorMessage: "This phone couldn’t recover its earlier Resume request. Inspect the computer before resuming."
        )
        self.mutation = restored.mutation
        if let readErrorMessage = restored.message { self.message = readErrorMessage }
    }

    /// Resume authority belongs to one visible, active visit. Backgrounding
    /// invalidates preflight and consent without touching the durable feed or
    /// an exact request that may already have reached the host.
    func setForegroundVisit(active: Bool) {
        guard active != (page.visit != nil) else { return }
        page.handle(active ? .cameToFront : .left)
        if !active { send(.left) }
    }

    /// An unresolved managed operation cannot be replaced by the legacy {} route.
    var preventsLegacyResume: Bool { mutation.pending != nil || busy || needsConsent || mutation.isStorageBlocked }
    private var canUseVisit: Bool { page.visit != nil && mayResume() && mutation.storageIsCurrent }

    /// A capability negotiated during this visit cannot upgrade an older unknown {} request.
    func adoptOrdinaryPending(key: UUID, createdAt: Date) {
        guard !busy else { return }
        _ = mutation.adoptUncertain(.init(key: key, acknowledgeUnknownCost: false, createdAt: createdAt)) { attempt in
            persistStore(pending: attempt)
        }
    }

    func cancelConsent() { send(.cancelled) }

    @discardableResult
    private func send(_ event: AidenBotResumeGateMachine.Event) -> [AidenBotResumeGateMachine.Effect] {
        let effects = gate.handle(event)
        if needsConsent != gate.needsConsent { needsConsent = gate.needsConsent }
        if preflightBusy != gate.isChecking { preflightBusy = gate.isChecking }
        return effects
    }

    /// At most one effect comes of an event, and the caller waits for it.
    private func run(_ effects: [AidenBotResumeGateMachine.Effect]) async -> AidenBotSessionStateView? {
        switch effects.first {
        case .check(let token): return await check(token)
        case .resume(let terms): return await begin(terms)
        case .explainFailedCheck:
            message = "The computer couldn’t confirm whether another charge may be needed. Try Resume again when connected."
            return nil
        case nil: return nil
        }
    }

    func request() async -> AidenBotSessionStateView? {
        guard canUseVisit, !busy, mutation.canWrite else { return nil }
        if mutation.pending != nil {
            switch mutation.beginRetry() {
            case let .started(attempt):
                return await send(attempt)
            case .expired:
                message = "The earlier Resume request is too old to replay safely. Its outcome remains unknown; inspect the computer."
                return nil
            case .unavailable, .rejectedBeforeWrite, .storageBlocked:
                return nil
            }
        }
        return await run(send(.asked(version: version())))
    }

    private func check(_ token: AidenBotResumeGateMachine.Token) async -> AidenBotSessionStateView? {
        do {
            let status = try await aidenBotWithin(.seconds(12)) { [transport, botID] in try await transport.botRoutineResumeStatus(botId: botID) }
            guard canUseVisit else { return await run(send(.checkAbandoned(token))) }
            guard status.requiresUnknownCostAcknowledgement else {
                return await run(send(.checked(token, nil, version: version())))
            }
            // A status that needs consent without naming what for doesn't decode.
            guard let submissionID = status.interruptedSubmissionId, let costReceiptID = status.costReceiptId else {
                return await run(send(.checkFailed(token)))
            }
            return await run(send(.checked(token, .init(submissionID: submissionID, costReceiptID: costReceiptID), version: version())))
        } catch {
            return await run(send(canUseVisit ? .checkFailed(token) : .checkAbandoned(token)))
        }
    }

    func confirm() async -> AidenBotSessionStateView? {
        guard mutation.pending == nil, canUseVisit, !busy, mutation.canWrite else {
            cancelConsent(); return nil
        }
        return await run(send(.confirmed(version: version())))
    }

    private func begin(_ terms: AidenBotResumeGateMachine.Terms?) async -> AidenBotSessionStateView? {
        let attempt = AidenBotResumeAttempt(key: UUID(), acknowledgeUnknownCost: terms != nil, createdAt: Date(), expectedSubmissionId: terms?.submissionID, expectedCostReceiptId: terms?.costReceiptID)
        guard mutation.begin(attempt, persist: { persistStore(pending: $0) }) == .started else { return nil }
        return await send(attempt)
    }

    private func send(_ attempt: AidenBotResumeAttempt) async -> AidenBotSessionStateView? {
        defer { mutation.abandonInFlightIfUnsettled(matching: attempt.key) }
        let visit = page.visit
        do {
            let result = try await aidenBotWithin(.seconds(12)) { [transport, botID] in
                try await transport.resumeBotSession(botId: botID, idempotencyKey: attempt.key, acknowledgeUnknownCost: attempt.acknowledgeUnknownCost, expectedSubmissionId: attempt.expectedSubmissionId, expectedCostReceiptId: attempt.expectedCostReceiptId)
            }
            guard canUseVisit, page.visit == visit else { return nil }
            guard mutation.settle(matching: attempt.key, persist: { persistStore(pending: nil, settling: $0) }) else { return nil }
            return result
        } catch {
            guard canUseVisit, page.visit == visit else { return nil }
            let resolution = mutation.resolveFailure(matching: attempt.key, error: error) { settlingID in
                persistStore(pending: nil, settling: settlingID)
            }
            switch resolution {
            case .superseded:
                return nil
            case let .clearedDefiniteRefusal(storageBlocked):
                if !storageBlocked {
                    message = "The Bot wasn’t resumed. Try again to review the computer’s current status."
                }
                return nil
            case .retainedUncertain:
                message = "The Resume response was lost. Retry keeps the same request and cost acknowledgement."
                return nil
            }
        }
    }

    private func persistStore(pending: AidenBotResumeAttempt?, settling nonce: UUID? = nil) -> AidenDurablePendingMutation<AidenBotResumeAttempt>.PersistOutcome {
        guard let store, let scope else { return .saved }
        do {
            try store.save(pending.map { .init(resume: $0) }, scope: scope, settling: nonce, generation: storageGeneration)
            return .saved
        } catch {
            message = "The Resume request couldn’t be safely retained on this phone. Inspect the computer before trying again."
            return .storageFailed
        }
    }
}
