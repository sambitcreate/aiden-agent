import Foundation

/// Saving a new provider. A retry of the same form keeps its request key, so a
/// save that did land isn't made twice. The form, and the API key typed into
/// it, stay outside: nothing here may hold them.
struct AidenProviderCreationMachine: Equatable, Sendable {
    enum State: Equatable, Sendable {
        case editing(message: String?)
        case saving(UUID)
        /// The last save failed; `key` is the one it went out under.
        case retryable(key: UUID, message: String)
        case finished(saved: Bool)
    }

    enum Event: Equatable, Sendable {
        /// `sameForm` is whether the form is as it was when it last went out.
        case save(sameForm: Bool, freshKey: UUID)
        /// There is no computer to send it to.
        case cannotSend(String)
        case saved(UUID)
        case failed(UUID, String)
        /// Cancelled, or the computer it was meant for is no longer selected.
        case leave
    }

    enum Effect: Equatable, Sendable {
        case send(UUID)
        /// Wipe the API key, and what was last sent.
        case forgetForm
    }

    private(set) var state: State = .editing(message: nil)

    var isSaving: Bool {
        if case .saving = state { return true }
        return false
    }

    var message: String? {
        switch state {
        case .editing(let message): message
        case .retryable(_, let message): message
        case .saving, .finished: nil
        }
    }

    mutating func handle(_ event: Event) -> [Effect] {
        switch (state, event) {
        case (.editing, .save(_, let fresh)):
            state = .saving(fresh)
            return [.send(fresh)]
        case (.retryable(let key, _), .save(let sameForm, let fresh)):
            let key = sameForm ? key : fresh
            state = .saving(key)
            return [.send(key)]

        case (.editing, .cannotSend(let message)):
            state = .editing(message: message)
            return []
        case (.retryable(let key, _), .cannotSend(let message)):
            state = .retryable(key: key, message: message)
            return []

        case (.saving(let current), .saved(let key)):
            guard key == current else { return [] }
            state = .finished(saved: true)
            return [.forgetForm]
        case (.saving(let current), .failed(let key, let message)):
            if key == current { state = .retryable(key: key, message: message) }
            return []
        case (.editing, .saved), (.editing, .failed), (.retryable, .saved), (.retryable, .failed),
             (.finished, .saved), (.finished, .failed), (.finished, .leave):
            return []

        case (.editing, .leave), (.retryable, .leave), (.saving, .leave):
            state = .finished(saved: false)
            return [.forgetForm]

        case (.saving, .save), (.saving, .cannotSend), (.finished, .save), (.finished, .cannotSend):
            AidenMachineTrace.refused(event, in: state, by: Self.self)
            return []
        }
    }
}
