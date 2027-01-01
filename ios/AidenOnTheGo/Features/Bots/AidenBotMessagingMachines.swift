import Foundation

/// Whether a computer's Bots may message each other, as read and as last switched.
struct AidenBotMessagingMachine: Equatable, Sendable {
    /// Counts saves, so a read that began before one can't replace its result.
    typealias Generation = Int

    enum State: Equatable, Sendable {
        /// Nil on a computer that doesn't have the switch.
        case known(AidenBotMessagingSettings?, error: String?)
        case saving(AidenBotMessagingSettings, previous: AidenBotMessagingSettings)
    }

    enum Event: Equatable, Sendable {
        /// Without a generation, a read nothing could have overtaken.
        case read(AidenBotMessagingSettings?, Generation?)
        case switched(Bool)
        case saved(Generation, AidenBotMessagingSettings)
        /// What the computer said it holds, when it could be read after.
        case failed(Generation, held: AidenBotMessagingSettings?, message: String)
        /// Nobody may say how it ended: the switch stays where it was put.
        case lapsed(Generation)
    }

    enum Effect: Equatable, Sendable {
        case save(Bool, Generation)
    }

    private(set) var state: State
    private(set) var generation: Generation

    init(settings: AidenBotMessagingSettings?, generation: Generation) {
        state = .known(settings, error: nil)
        self.generation = generation
    }

    var settings: AidenBotMessagingSettings? {
        switch state {
        case .known(let settings, _): settings
        case .saving(let target, _): target
        }
    }

    var isSaving: Bool {
        if case .saving = state { return true }
        return false
    }

    var error: String? {
        if case .known(_, let error) = state { return error }
        return nil
    }

    mutating func handle(_ event: Event) -> [Effect] {
        switch (event, state) {
        case (.read(let settings, let readAt), .known(_, let error)):
            guard readAt == nil || readAt == generation else { return [] }
            state = .known(settings, error: error)
            return []
        // The save says what there is.
        case (.read, .saving):
            return []

        case (.switched(let enabled), .known(.some(let previous), _)):
            generation &+= 1
            state = .saving(AidenBotMessagingSettings(enabled: enabled), previous: previous)
            return [.save(enabled, generation)]
        case (.switched, .known(nil, _)), (.switched, .saving):
            AidenMachineTrace.refused(event, in: state, by: Self.self)
            return []

        case (.saved(generation, let settings), .saving):
            state = .known(settings, error: nil)
            return []
        case (.failed(generation, let held, let message), .saving(let target, let previous)):
            // A lost answer isn't a failure when the computer took the change.
            state = .known(held ?? previous, error: held?.enabled == target.enabled ? nil : message)
            return []
        case (.lapsed(generation), .saving(let target, _)):
            state = .known(target, error: nil)
            return []
        case (.saved, _), (.failed, _), (.lapsed, _):
            return []
        }
    }
}

/// One Bot's own switch for messages with other Bots: whether the computer's
/// setting could be read, and the save, which are separate things to say.
struct AidenBotMessagingSwitchMachine: Equatable, Sendable {
    typealias Token = UInt64

    enum State: Equatable, Sendable {
        case idle
        case saving(AidenBotMessaging, Token)
        case failed
    }

    enum Event: Equatable, Sendable {
        case checked
        case checkFailed
        case switched(AidenBotMessaging)
        case saved(Token)
        case failed(Token)
        /// The computer was paired again, so its answer is no longer about this Bot.
        case lapsed(Token)
    }

    enum Effect: Equatable, Sendable {
        case save(Token)
    }

    private(set) var state: State = .idle
    private(set) var couldNotCheck = false
    private var lastToken: Token = 0

    /// What the switch shows over the Bot as last read.
    var optimistic: AidenBotMessaging? {
        if case .saving(let value, _) = state { return value }
        return nil
    }

    var isSaving: Bool { optimistic != nil }

    var message: String? {
        if case .failed = state { return AidenBotIdentitySaver.failedMessage }
        return couldNotCheck ? "Couldn’t check Bot messaging. Try again when connected." : nil
    }

    mutating func handle(_ event: Event) -> [Effect] {
        switch (event, state) {
        case (.checked, _):
            couldNotCheck = false
            return []
        case (.checkFailed, _):
            couldNotCheck = true
            return []

        case (.switched(let value), .idle), (.switched(let value), .failed):
            lastToken += 1
            couldNotCheck = false
            state = .saving(value, lastToken)
            return [.save(lastToken)]
        case (.switched, .saving):
            AidenMachineTrace.refused(event, in: state, by: Self.self)
            return []

        case (.saved(let token), .saving(_, let current)) where current == token,
             (.lapsed(let token), .saving(_, let current)) where current == token:
            state = .idle
            return []
        case (.failed(let token), .saving(_, let current)) where current == token:
            state = .failed
            return []
        case (.saved, _), (.failed, _), (.lapsed, _):
            return []
        }
    }
}
