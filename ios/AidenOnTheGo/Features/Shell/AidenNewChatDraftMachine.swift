import Foundation

/// Home's saved draft being read back, then kept in step with the field. The
/// field's words stay with its owner.
struct AidenNewChatDraftMachine: Equatable, Sendable {
    enum State: Equatable, Sendable {
        case restoring
        /// The field changed before the saved draft was read: what's in the
        /// field stands.
        case overtaken
        case inStep
    }

    enum Event: Equatable, Sendable {
        case readBack(saved: String?, fieldIsEmpty: Bool)
        /// The field's change callback, for the person's edits and Home's own.
        case fieldChanged(String)
        /// Home put text in the field itself.
        case wrote(String, over: String)
    }

    enum Effect: Equatable, Sendable {
        case fill(String)
        case save
        /// The person changed the field, as against Home.
        case personTyped
    }

    private(set) var state: State = .restoring
    /// Text Home wrote whose change callback is still to come.
    private var echo: String?

    mutating func handle(_ event: Event) -> [Effect] {
        switch event {
        case .readBack(let saved, let fieldIsEmpty):
            switch state {
            case .restoring:
                state = .inStep
                guard let saved, !saved.isEmpty, fieldIsEmpty else { return [] }
                return [.fill(saved)]
            case .overtaken:
                state = .inStep
            case .inStep:
                AidenMachineTrace.refused(event, in: state, by: Self.self)
            }
            return []
        case .fieldChanged(let text):
            let isEcho = echo == text
            echo = nil
            guard !isEcho else { return [] }
            overtake()
            return [.personTyped, .save]
        case .wrote(let text, over: let previous):
            echo = text == previous ? nil : text
            overtake()
            return [.save]
        }
    }

    private mutating func overtake() {
        if state == .restoring { state = .overtaken }
    }
}
