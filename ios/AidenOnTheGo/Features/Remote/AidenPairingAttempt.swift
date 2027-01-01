import Foundation

/// One page's attempts to pair, from a scanned code or the typed fields.
@MainActor
@Observable
final class AidenPairingAttemptModel {
    private(set) var failure: String?
    private(set) var inputError: AidenPairingInputError?
    /// A code was read, so the camera is put away.
    private(set) var hasReadCode = false
    /// The last QR whose pairing failed. The camera passes over it while it
    /// stays in frame, so a bad or used code is not retried on every frame;
    /// a different code is read as usual.
    private(set) var ignoredPayload: String?

    @ObservationIgnored private let pair: (AidenPairingSubmission) async -> AidenPairingAttemptResult
    @ObservationIgnored private let takeReason: () -> String?
    @ObservationIgnored private let isBusyElsewhere: () -> Bool
    @ObservationIgnored private let playHaptic: (AidenHapticEvent, String) -> Void
    @ObservationIgnored var onPaired: () -> Void = {}
    private var task: Task<Void, Never>?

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

    var isPairing: Bool { isBusyElsewhere() || task != nil }

    func scanned(_ payload: String) {
        guard !hasReadCode, payload != ignoredPayload else { return }
        hasReadCode = true
        failure = nil
        start(.payload(payload), isScan: true)
    }

    /// Returns the field's error when the input can't be sent.
    @discardableResult
    func submit(address: String, code: String) -> AidenPairingInputError? {
        guard !isPairing else { return nil }
        failure = nil
        switch AidenPairingInputParser.submission(address: address, code: code) {
        case .failure(let error):
            inputError = error
            return error
        case .success(let submission):
            inputError = nil
            start(submission, isScan: false)
            return nil
        }
    }

    func edited(address: Bool) {
        failure = nil
        if inputError?.isAddressError == address { inputError = nil }
    }

    func leave() {
        task?.cancel()
        task = nil
        hasReadCode = false
        ignoredPayload = nil
        failure = nil
        inputError = nil
    }

    private func start(_ submission: AidenPairingSubmission, isScan: Bool) {
        guard task == nil else { return }
        let attemptID = UUID()
        task = Task {
            let result = await pair(submission)
            guard !Task.isCancelled else {
                task = nil
                return
            }
            if result == .succeeded {
                playHaptic(.success, "pair:\(attemptID.uuidString)")
                failure = nil
                ignoredPayload = nil
                onPaired()
            } else if result == .failed {
                playHaptic(.error, "pair:\(attemptID.uuidString)")
                failure = takeReason() ?? AidenPairingAlertCopy.fallbackMessage
                if isScan, case .payload(let payload) = submission { ignoredPayload = payload }
                hasReadCode = false
            }
            task = nil
        }
    }
}
