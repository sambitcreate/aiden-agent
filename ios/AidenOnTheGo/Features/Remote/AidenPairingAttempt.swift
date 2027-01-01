import Foundation

/// One page's attempts to pair, from a scanned code or the typed fields. One
/// runs at a time.
struct AidenPairingAttemptMachine: Equatable, Sendable {
    /// Never reused.
    typealias AttemptID = Int

    struct Attempt: Equatable, Sendable {
        let id: AttemptID
        let submission: AidenPairingSubmission
        let isScan: Bool
    }

    enum State: Equatable, Sendable {
        /// Scanning or typing, with what is wrong with a field.
        case entering(AidenPairingInputError?)
        case attempting(Attempt)
        /// The person took it back, and it is still on its way out. The
        /// computer may have agreed in the meantime.
        case stopping(Attempt)
        case failed(String, Attempt)
        case succeeded(Attempt)
    }

    enum Outcome: Equatable, Sendable {
        case succeeded, cancelled
        case failed(String)
    }

    enum Event: Equatable, Sendable {
        case scanned(String)
        case submitted(Result<AidenPairingSubmission, AidenPairingInputError>)
        /// What failed, once more.
        case retried
        case edited(address: Bool)
        case stopped
        case finished(AttemptID, Outcome)
        case left
    }

    enum Effect: Equatable, Sendable {
        case start(Attempt)
        /// Ask it to end, and wait for its answer.
        case stop
        /// Ask it to end, and forget it.
        case abandon
        case haptic(AidenHapticEvent, AttemptID)
        case paired(Attempt)
    }

    private(set) var state: State = .entering(nil)
    private var lastID: AttemptID = 0

    mutating func handle(_ event: Event) -> [Effect] {
        switch (event, state) {
        case (.scanned(let payload), .entering), (.scanned(let payload), .failed):
            let effects = begin(.payload(payload), isScan: true)
            return effects + [.haptic(.firm, lastID)]
        case (.submitted(.success(let submission)), .entering), (.submitted(.success(let submission)), .failed):
            return begin(submission, isScan: false)
        case (.submitted(.failure(let error)), .entering), (.submitted(.failure(let error)), .failed):
            state = .entering(error)
            return []
        case (.retried, .failed(_, let attempt)):
            return begin(attempt.submission, isScan: attempt.isScan)

        // An edit clears what it may have put right.
        case (.edited(let address), .entering(let error?)):
            if error.isAddressError == address { state = .entering(nil) }
            return []
        case (.edited, .failed):
            state = .entering(nil)
            return []
        case (.edited, .entering(nil)), (.edited, .attempting), (.edited, .stopping), (.edited, .succeeded):
            return []

        case (.stopped, .attempting(let attempt)):
            state = .stopping(attempt)
            return [.stop]

        case (.finished(let id, let outcome), .attempting(let attempt)),
             (.finished(let id, let outcome), .stopping(let attempt)):
            guard id == attempt.id else { return [] }
            switch outcome {
            case .succeeded:
                state = .succeeded(attempt)
                return [.haptic(.success, id), .paired(attempt)]
            case .cancelled:
                state = .entering(nil)
                return []
            case .failed(let reason):
                state = .failed(reason, attempt)
                return [.haptic(.error, id)]
            }
        // One that was let go.
        case (.finished, .entering), (.finished, .failed), (.finished, .succeeded):
            return []

        case (.left, _):
            state = .entering(nil)
            return [.abandon]

        case (.scanned, .attempting), (.scanned, .stopping), (.scanned, .succeeded),
             (.submitted, .attempting), (.submitted, .stopping), (.submitted, .succeeded),
             (.retried, .entering), (.retried, .attempting), (.retried, .stopping), (.retried, .succeeded),
             (.stopped, .entering), (.stopped, .stopping), (.stopped, .failed), (.stopped, .succeeded):
            AidenMachineTrace.refused(event, in: state, by: Self.self)
            return []
        }
    }

    private mutating func begin(_ submission: AidenPairingSubmission, isScan: Bool) -> [Effect] {
        lastID += 1
        let attempt = Attempt(id: lastID, submission: submission, isScan: isScan)
        state = .attempting(attempt)
        return [.start(attempt)]
    }
}

/// Runs the attempts for the pairing pages.
@MainActor
@Observable
final class AidenPairingAttemptModel {
    /// How long a scan's words and marks stand at least, so an answer that
    /// comes at once is still seen arriving.
    struct Pace: Equatable, Sendable {
        var reading: Duration = .milliseconds(700)
        var connected: Duration = .milliseconds(600)
    }

    private(set) var state: AidenPairingAttemptMachine.State = .entering(nil)

    @ObservationIgnored private var machine = AidenPairingAttemptMachine()
    @ObservationIgnored private let pair: (AidenPairingSubmission) async -> AidenPairingAttemptResult
    @ObservationIgnored private let takeReason: () -> String?
    @ObservationIgnored private let returnReason: (String) -> Void
    @ObservationIgnored private let isBusyElsewhere: () -> Bool
    @ObservationIgnored private let playHaptic: (AidenHapticEvent, String) -> Void
    @ObservationIgnored private let pace: Pace
    @ObservationIgnored private let id = UUID()
    /// The attempt, then the moment its success stays up.
    @ObservationIgnored private var slot = AidenTaskSlot<AidenPairingAttemptMachine.AttemptID>()
    @ObservationIgnored var onPaired: () -> Void = {}

    init(
        pace: Pace = Pace(),
        pair: @escaping (AidenPairingSubmission) async -> AidenPairingAttemptResult,
        takeReason: @escaping () -> String?,
        returnReason: @escaping (String) -> Void = { _ in },
        isBusyElsewhere: @escaping () -> Bool = { false },
        playHaptic: @escaping (AidenHapticEvent, String) -> Void
    ) {
        self.pace = pace
        self.pair = pair
        self.takeReason = takeReason
        self.returnReason = returnReason
        self.isBusyElsewhere = isBusyElsewhere
        self.playHaptic = playHaptic
    }

    convenience init(coordinator: AidenRemoteCoordinator, hapticScope: UUID) {
        self.init(
            pair: { [coordinator] submission in
                switch submission {
                case .payload(let payload): await coordinator.pair(qrPayload: payload)
                case .manual(let endpoint, let code): await coordinator.pair(manualCode: code, endpoint: endpoint)
                }
            },
            takeReason: { [coordinator] in
                defer { coordinator.presentedError = nil }
                return coordinator.presentedError
            },
            returnReason: { [coordinator] in coordinator.presentedError = $0 },
            isBusyElsewhere: { [coordinator] in coordinator.isMutating },
            playHaptic: { [coordinator] event, key in
                coordinator.haptics.play(event, scope: hapticScope, dedupeKey: key)
            }
        )
    }

    /// Nothing new can start: an attempt is out or done, or the app is busy
    /// with a computer somewhere else.
    var isBusy: Bool {
        switch state {
        case .attempting, .stopping, .succeeded: true
        case .entering, .failed: isBusyElsewhere()
        }
    }

    /// A scanned code is being tried, is being taken back, or has just paired.
    /// The camera reads nothing meanwhile.
    var isConnectingScan: Bool {
        switch state {
        case .attempting(let attempt), .stopping(let attempt), .succeeded(let attempt): attempt.isScan
        case .entering, .failed: false
        }
    }

    /// The typed attempt that is out, or has just paired.
    var isConnectingTyped: Bool {
        switch state {
        case .attempting(let attempt), .stopping(let attempt), .succeeded(let attempt): !attempt.isScan
        case .entering, .failed: false
        }
    }

    /// Why the typed fields didn't connect. A scan says so on its own page.
    var typedFailure: String? {
        if case .failed(let reason, let attempt) = state, !attempt.isScan { return reason }
        return nil
    }

    var inputError: AidenPairingInputError? {
        if case .entering(let error) = state { return error }
        return nil
    }

    func scanned(_ payload: String) { send(.scanned(payload)) }

    /// Returns the field's error when the input can't be sent.
    @discardableResult
    func submit(address: String, code: String) -> AidenPairingInputError? {
        guard !isBusy else { return nil }
        send(.submitted(AidenPairingInputParser.submission(address: address, code: code)))
        return inputError
    }

    func retry() {
        guard !isBusy else { return }
        send(.retried)
    }

    func edited(address: Bool) { send(.edited(address: address)) }

    func stop() {
        guard case .attempting = state else { return }
        send(.stopped)
    }

    func leave() { send(.left) }

    private func send(_ event: AidenPairingAttemptMachine.Event) {
        let effects = machine.handle(event)
        if state != machine.state { state = machine.state }
        for effect in effects { run(effect) }
    }

    private func run(_ effect: AidenPairingAttemptMachine.Effect) {
        switch effect {
        case .start(let attempt):
            slot.start(attempt.id) { [weak self] in await self?.run(attempt) }
        case .stop:
            slot.task?.cancel()
        case .abandon:
            slot.cancel()
        case .haptic(let event, let attempt):
            playHaptic(event, "pair:\(id.uuidString):\(attempt):\(event)")
        case .paired(let attempt):
            guard attempt.isScan, pace.connected > .zero else { return onPaired() }
            slot.start(attempt.id) { [weak self, pace] in
                try? await Task.sleep(for: pace.connected)
                guard let self, slot.finish(attempt.id) else { return }
                onPaired()
            }
        }
    }

    private func run(_ attempt: AidenPairingAttemptMachine.Attempt) async {
        let shownUntil = ContinuousClock.now + (attempt.isScan ? pace.reading : .zero)
        let result = await pair(attempt.submission)
        // The reason of an attempt this page let go is the shell's to show. Any
        // other is taken at once, or the shell would put it over this page.
        guard slot.token == attempt.id else { return }
        let reason = result == .succeeded ? nil : takeReason()
        if result != .cancelled { try? await Task.sleep(until: shownUntil) }
        guard slot.finish(attempt.id) else {
            if let reason { returnReason(reason) }
            return
        }
        switch result {
        case .succeeded:
            send(.finished(attempt.id, .succeeded))
        case .cancelled:
            // Stopped after the computer had agreed: there is something to undo there.
            send(.finished(attempt.id, reason.map { .failed($0) } ?? .cancelled))
        case .failed:
            send(.finished(attempt.id, .failed(reason ?? AidenPairingAlertCopy.fallbackMessage)))
        }
    }
}
