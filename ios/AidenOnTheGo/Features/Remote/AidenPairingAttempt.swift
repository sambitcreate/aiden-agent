import Foundation

/// One page's attempts to pair, from a scanned code or the typed fields. One
/// runs at a time.
struct AidenPairingAttemptMachine: Equatable, Sendable {
    /// Never reused.
    typealias AttemptID = Int

    enum State: Equatable, Sendable {
        /// Scanning or typing, with what is wrong with a field.
        case entering(AidenPairingInputError?)
        case attempting(AttemptID, AidenPairingSubmission, isScan: Bool)
        case failed(String)
        /// Came back cancelled, though this page didn't stop it.
        case ended(isScan: Bool)
        case succeeded
    }

    enum Outcome: Equatable, Sendable {
        case succeeded, cancelled
        case failed(String)
    }

    enum Event: Equatable, Sendable {
        case scanned(String)
        case submitted(Result<AidenPairingSubmission, AidenPairingInputError>)
        case edited(address: Bool)
        case finished(AttemptID, Outcome)
        case left
    }

    enum Effect: Equatable, Sendable {
        case start(AttemptID, AidenPairingSubmission)
        case cancel
        case haptic(AidenHapticEvent, AttemptID)
        case paired
    }

    private(set) var state: State = .entering(nil)
    /// The last QR whose pairing failed. The camera passes over it while it
    /// stays in frame, so a bad or used code is not retried on every frame;
    /// a different code is read as usual.
    private(set) var ignoredPayload: String?
    private var lastID: AttemptID = 0

    mutating func handle(_ event: Event) -> [Effect] {
        switch (event, state) {
        case (.scanned(let payload), .entering), (.scanned(let payload), .failed),
             (.scanned(let payload), .ended(isScan: false)):
            guard payload != ignoredPayload else { return [] }
            return begin(.payload(payload), isScan: true)
        case (.submitted(.success(let submission)), .entering), (.submitted(.success(let submission)), .failed),
             (.submitted(.success(let submission)), .ended):
            return begin(submission, isScan: false)
        case (.submitted(.failure(let error)), .entering), (.submitted(.failure(let error)), .failed),
             (.submitted(.failure(let error)), .ended):
            state = .entering(error)
            return []

        // An edit clears what it may have put right.
        case (.edited(let address), .entering(let error?)):
            if error.isAddressError == address { state = .entering(nil) }
            return []
        case (.edited, .failed):
            state = .entering(nil)
            return []
        case (.edited, .entering(nil)), (.edited, .attempting), (.edited, .ended), (.edited, .succeeded):
            return []

        case (.finished(let id, let outcome), .attempting(let current, let submission, let isScan)):
            guard id == current else { return [] }
            switch outcome {
            case .succeeded:
                state = .succeeded
                ignoredPayload = nil
                return [.haptic(.success, id), .paired]
            case .cancelled:
                state = .ended(isScan: isScan)
                return []
            case .failed(let reason):
                state = .failed(reason)
                if isScan, case .payload(let payload) = submission { ignoredPayload = payload }
                return [.haptic(.error, id)]
            }
        // One that was let go.
        case (.finished, .entering), (.finished, .failed), (.finished, .ended), (.finished, .succeeded):
            return []

        case (.left, _):
            state = .entering(nil)
            ignoredPayload = nil
            return [.cancel]

        case (.scanned, .attempting), (.scanned, .ended(isScan: true)), (.scanned, .succeeded),
             (.submitted, .attempting), (.submitted, .succeeded):
            AidenMachineTrace.refused(event, in: state, by: Self.self)
            return []
        }
    }

    private mutating func begin(_ submission: AidenPairingSubmission, isScan: Bool) -> [Effect] {
        lastID += 1
        state = .attempting(lastID, submission, isScan: isScan)
        return [.start(lastID, submission)]
    }
}

/// Runs the attempts for the pairing page.
@MainActor
@Observable
final class AidenPairingAttemptModel {
    private(set) var machine = AidenPairingAttemptMachine()

    @ObservationIgnored private let pair: (AidenPairingSubmission) async -> AidenPairingAttemptResult
    @ObservationIgnored private let takeReason: () -> String?
    @ObservationIgnored private let isBusyElsewhere: () -> Bool
    @ObservationIgnored private let playHaptic: (AidenHapticEvent, String) -> Void
    @ObservationIgnored private let id = UUID()
    @ObservationIgnored private var slot = AidenTaskSlot<AidenPairingAttemptMachine.AttemptID>()
    @ObservationIgnored var onPaired: () -> Void = {}

    init(
        pair: @escaping (AidenPairingSubmission) async -> AidenPairingAttemptResult,
        takeReason: @escaping () -> String?,
        isBusyElsewhere: @escaping () -> Bool = { false },
        playHaptic: @escaping (AidenHapticEvent, String) -> Void
    ) {
        self.pair = pair
        self.takeReason = takeReason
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
            isBusyElsewhere: { [coordinator] in coordinator.isMutating },
            playHaptic: { [coordinator] event, key in
                coordinator.haptics.play(event, scope: hapticScope, dedupeKey: key)
            }
        )
    }

    var isPairing: Bool {
        if isBusyElsewhere() { return true }
        if case .attempting = machine.state { return true }
        return false
    }

    /// A code was read, so the camera is put away.
    var hasReadCode: Bool {
        switch machine.state {
        case .attempting(_, _, let isScan), .ended(let isScan): isScan
        case .succeeded: true
        case .entering, .failed: false
        }
    }

    var failure: String? {
        if case .failed(let reason) = machine.state { return reason }
        return nil
    }

    var inputError: AidenPairingInputError? {
        if case .entering(let error) = machine.state { return error }
        return nil
    }

    var ignoredPayload: String? { machine.ignoredPayload }

    func scanned(_ payload: String) { send(.scanned(payload)) }

    /// Returns the field's error when the input can't be sent.
    @discardableResult
    func submit(address: String, code: String) -> AidenPairingInputError? {
        guard !isPairing else { return nil }
        send(.submitted(AidenPairingInputParser.submission(address: address, code: code)))
        return inputError
    }

    func edited(address: Bool) { send(.edited(address: address)) }

    func leave() { send(.left) }

    private func send(_ event: AidenPairingAttemptMachine.Event) {
        for effect in machine.handle(event) { run(effect) }
    }

    private func run(_ effect: AidenPairingAttemptMachine.Effect) {
        switch effect {
        case .start(let attempt, let submission):
            slot.start(attempt) { [weak self] in await self?.pair(submission, as: attempt) }
        case .cancel:
            slot.cancel()
        case .haptic(let event, let attempt):
            playHaptic(event, "pair:\(id.uuidString):\(attempt)")
        case .paired:
            onPaired()
        }
    }

    private func pair(_ submission: AidenPairingSubmission, as attempt: AidenPairingAttemptMachine.AttemptID) async {
        let result = await pair(submission)
        // The reason of an attempt this page let go is the shell's to show.
        guard slot.finish(attempt) else { return }
        switch result {
        case .succeeded: send(.finished(attempt, .succeeded))
        case .cancelled: send(.finished(attempt, .cancelled))
        case .failed: send(.finished(attempt, .failed(takeReason() ?? AidenPairingAlertCopy.fallbackMessage)))
        }
    }
}
