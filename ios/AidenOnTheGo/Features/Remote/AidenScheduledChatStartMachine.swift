import Foundation
import Observation

/// Opening the chat that writes a task for the person, one at a time. Leaving
/// the page or picking another computer gives the start up, and a start that
/// was given up can't end the next one.
struct AidenScheduledChatStartMachine: Equatable, Sendable {
    typealias Token = Int

    enum State: Equatable, Sendable {
        case idle
        case starting(Token)
    }

    enum Event: Equatable, Sendable {
        case start
        case cancel
        case ended(Token, failure: String?)
    }

    enum Effect: Equatable, Sendable {
        case open(Token)
        case giveUp
        case say(String)
    }

    private(set) var state: State = .idle
    private var lastToken: Token = 0

    mutating func handle(_ event: Event) -> [Effect] {
        switch (state, event) {
        case (.idle, .start):
            lastToken += 1
            state = .starting(lastToken)
            return [.open(lastToken)]
        case (.starting, .start):
            AidenMachineTrace.refused(event, in: state, by: Self.self)
            return []
        case (.idle, .cancel):
            return []
        case (.starting, .cancel):
            state = .idle
            return [.giveUp]
        case (.starting(let current), .ended(let token, let failure)):
            guard token == current else { return [] }
            state = .idle
            return failure.map { [.say($0)] } ?? []
        case (.idle, .ended):
            return []
        }
    }
}

@MainActor
@Observable
final class AidenScheduledChatStart {
    private(set) var isStarting = false
    @ObservationIgnored private var machine = AidenScheduledChatStartMachine()
    @ObservationIgnored private var task = AidenTaskSlot<AidenScheduledChatStartMachine.Token>()

    /// `open` returns why the chat didn't open, or nil once it has.
    @discardableResult
    func start(
        _ open: @escaping @MainActor () async -> String?,
        say: @escaping @MainActor (String) -> Void
    ) -> Task<Void, Never>? {
        guard !isStarting else { return nil }
        for case .open(let token) in send(.start) {
            return task.start(token) {
                let failure = await open()
                for case .say(let reason) in self.send(.ended(token, failure: failure)) { say(reason) }
                self.task.finish(token)
            }
        }
        return nil
    }

    func cancel() {
        if send(.cancel) == [.giveUp] { task.cancel() }
    }

    @discardableResult
    private func send(_ event: AidenScheduledChatStartMachine.Event) -> [AidenScheduledChatStartMachine.Effect] {
        let effects = machine.handle(event)
        if isStarting != (machine.state != .idle) { isStarting = machine.state != .idle }
        return effects
    }
}
