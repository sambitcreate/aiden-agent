import Foundation
import Observation

/// Forgetting a computer: asked first, then done, then said if it didn't work.
struct AidenMachineForgetMachine: Equatable, Sendable {
    /// Who the question is about, in the words it was asked with, so it still
    /// reads right while it fades out after the computer has gone.
    struct Subject: Equatable, Sendable {
        let id: String
        let name: String
        let message: String
    }

    enum State: Equatable, Sendable {
        case idle
        case confirming(Subject)
        case forgetting(Subject)
        case failed(String)
    }

    enum Event: Equatable, Sendable {
        case ask(Subject)
        case cancel
        case confirm
        /// `failure` is nil when the computer is gone, or when nothing needs
        /// saying here because the app has already said it.
        case ended(failure: String?)
        case dismissFailure
    }

    enum Effect: Equatable, Sendable {
        case forget(String)
    }

    private(set) var state: State = .idle

    mutating func handle(_ event: Event) -> [Effect] {
        switch (state, event) {
        case (.idle, .ask(let subject)), (.confirming, .ask(let subject)), (.failed, .ask(let subject)):
            state = .confirming(subject)
            return []
        case (.confirming, .cancel):
            state = .idle
            return []
        case (.confirming(let subject), .confirm):
            state = .forgetting(subject)
            return [.forget(subject.id)]
        case (.forgetting, .ended(let failure)):
            state = failure.map(State.failed) ?? .idle
            return []
        case (.failed, .dismissFailure):
            state = .idle
            return []
        // A scrim tap as the card leaves, and an alert closing twice.
        case (.idle, .cancel), (.forgetting, .cancel), (.failed, .cancel), (.idle, .dismissFailure):
            return []
        case (.forgetting, .ask), (.idle, .confirm), (.forgetting, .confirm), (.failed, .confirm),
             (.idle, .ended), (.confirming, .ended), (.failed, .ended),
             (.confirming, .dismissFailure), (.forgetting, .dismissFailure):
            AidenMachineTrace.refused(event, in: state, by: Self.self)
            return []
        }
    }
}

/// The question and its answer, for the Computers page and a computer's own.
@MainActor
@Observable
final class AidenMachineForgetModel {
    private(set) var isAsking = false
    private(set) var isForgetting = false
    private(set) var failure: String?
    /// The last computer asked about. It outlives the question, which still
    /// needs its words as it leaves.
    private(set) var subject: AidenMachineForgetMachine.Subject?

    @ObservationIgnored private var machine = AidenMachineForgetMachine()
    @ObservationIgnored private let machines: AidenMachinesModel

    init(machines: AidenMachinesModel) {
        self.machines = machines
    }

    func ask(_ row: AidenMachineRow) {
        handle(.ask(.init(id: row.id, name: row.name, message: machines.forgetMessage(for: row.id))))
    }

    func cancel() { handle(.cancel) }
    func dismissFailure() { handle(.dismissFailure) }

    /// True once the computer is gone from this phone.
    @discardableResult
    func confirm(hapticScope: UUID, fallback: String) async -> Bool {
        var isGone = false
        for case .forget(let id) in handle(.confirm) {
            let outcome = await machines.forget(id)
            let key = "machine-forget:\(UUID().uuidString)"
            switch outcome {
            case .success:
                machines.playHaptic(.success, scope: hapticScope, key: key)
                isGone = true
            case .failure:
                machines.playHaptic(.error, scope: hapticScope, key: key)
            case .busy, .cancelled, .stale:
                break
            }
            handle(.ended(failure: machines.failureMessage(for: outcome, fallback: fallback)))
        }
        return isGone
    }

    @discardableResult
    private func handle(_ event: AidenMachineForgetMachine.Event) -> [AidenMachineForgetMachine.Effect] {
        let effects = machine.handle(event)
        switch machine.state {
        case .idle:
            publish(asking: false, forgetting: false, failure: nil)
        case .confirming(let subject):
            self.subject = subject
            publish(asking: true, forgetting: false, failure: nil)
        case .forgetting:
            publish(asking: false, forgetting: true, failure: nil)
        case .failed(let message):
            publish(asking: false, forgetting: false, failure: message)
        }
        return effects
    }

    private func publish(asking: Bool, forgetting: Bool, failure: String?) {
        if isAsking != asking { isAsking = asking }
        if isForgetting != forgetting { isForgetting = forgetting }
        if self.failure != failure { self.failure = failure }
    }
}
