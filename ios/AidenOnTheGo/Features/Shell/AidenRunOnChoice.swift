import Foundation
import Observation

/// One choice in the Run on sheet: the computer chosen, the try to reach it
/// when it's down, and why it didn't work out.
struct AidenRunOnChoiceMachine: Equatable, Sendable {
    typealias Token = Int

    enum State: Equatable, Sendable {
        case idle
        /// The choice is made; the sheet stays while the computer is tried.
        case reaching(Token)
        case failed(String)
    }

    enum Event: Equatable, Sendable {
        case chose
        /// The default moved. `isDown` when the computer has to be tried first.
        case moved(isDown: Bool)
        case couldNotMove(String)
        case reached(Token)
        case noAnswer(Token, String)
        case closed
    }

    enum Effect: Equatable, Sendable {
        case stopReaching
        case reach(Token)
        case close
    }

    private(set) var state: State = .idle
    /// Counts each choice, so an older choice's answer can't undo a newer one.
    private(set) var choice: Token = 0

    mutating func handle(_ event: Event) -> [Effect] {
        switch (state, event) {
        case (_, .chose):
            choice += 1
            let wasReaching = state == .reaching(choice - 1)
            state = .idle
            return wasReaching ? [.stopReaching] : []
        case (.idle, .moved(let isDown)):
            guard isDown else { return [.close] }
            state = .reaching(choice)
            return [.reach(choice)]
        case (.idle, .couldNotMove(let reason)):
            state = .failed(reason)
        case (.reaching(let token), .reached(let answer)) where token == answer:
            state = .idle
            return [.close]
        case (.reaching(let token), .noAnswer(let answer, let reason)) where token == answer:
            state = .failed(reason)
        case (.reaching, .closed):
            state = .idle
            return [.stopReaching]
        case (.idle, .closed), (.failed, .closed):
            state = .idle
        // An overtaken try's answer.
        case (_, .reached), (_, .noAnswer):
            break
        case (.reaching, .moved), (.failed, .moved), (.reaching, .couldNotMove), (.failed, .couldNotMove):
            AidenMachineTrace.refused(event, in: state, by: Self.self)
        }
        return []
    }
}

/// Carries out the Run on sheet's choice.
@MainActor
@Observable
final class AidenRunOnChoice {
    /// What the sheet does with a choice, kept apart so its order can be tested.
    struct Actions {
        /// Makes the computer the default. Nil, or why it couldn't be.
        var makeDefault: @MainActor (AidenRunOnComputer) -> String?
        var isDown: @MainActor (String) -> Bool
        var reach: @MainActor (String) async -> Bool
        /// The computer didn't answer, which the sheet says in its own words.
        var dropConnectError: @MainActor () -> Void
        var close: @MainActor () -> Void
    }

    private(set) var failure: String?

    @ObservationIgnored private var machine = AidenRunOnChoiceMachine()
    @ObservationIgnored private var reaching = AidenTaskSlot<AidenRunOnChoiceMachine.Token>()

    /// The choice shows at once. The default moves before the sheet closes, so
    /// a choice that can't be saved stays here and says why. A computer that's
    /// down stays chosen while it's tried; the try ends with the sheet.
    func choose(_ computer: AidenRunOnComputer, with actions: Actions) {
        tell(.chose, computer, actions)
        if let reason = actions.makeDefault(computer) {
            tell(.couldNotMove(reason), computer, actions)
        } else {
            tell(.moved(isDown: actions.isDown(computer.id)), computer, actions)
        }
    }

    /// The sheet closed, which ends the try.
    func closed() {
        for effect in machine.handle(.closed) where effect == .stopReaching { reaching.cancel() }
        show()
    }

    private func tell(_ event: AidenRunOnChoiceMachine.Event, _ computer: AidenRunOnComputer, _ actions: Actions) {
        let effects = machine.handle(event)
        show()
        for effect in effects {
            switch effect {
            case .stopReaching:
                reaching.cancel()
            case .reach(let token):
                reaching.start(token) { [weak self] in
                    let answered = await actions.reach(computer.id)
                    guard !Task.isCancelled, let self, self.reaching.finish(token) else { return }
                    if !answered { actions.dropConnectError() }
                    self.tell(
                        answered ? .reached(token) : .noAnswer(
                            token,
                            String(localized: "\(computer.name) didn’t answer. New work still starts there once it’s back.")
                        ),
                        computer,
                        actions
                    )
                }
            case .close:
                actions.close()
            }
        }
    }

    private func show() {
        let failure: String? = if case .failed(let reason) = machine.state { reason } else { nil }
        if failure != self.failure { self.failure = failure }
    }
}
