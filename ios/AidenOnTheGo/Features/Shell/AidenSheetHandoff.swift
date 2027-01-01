import Foundation

/// One sheet or cover, and what opens after it has gone. What follows waits for
/// the dismissal to finish, so it never lands under a sheet on its way out, and
/// opening another sheet first means the person changed their mind.
struct AidenSheetHandoff<Sheet: Equatable, Next: Equatable>: Equatable {
    enum State: Equatable {
        case none
        case shown(Sheet)
        case leaving(then: Next?)
    }

    enum Event {
        case opened(Sheet)
        case closed(then: Next?)
        /// The dismissal finished.
        case left
    }

    enum Effect: Equatable {
        case open(Next)
    }

    private(set) var state: State = .none

    var shown: Sheet? {
        guard case .shown(let sheet) = state else { return nil }
        return sheet
    }

    mutating func handle(_ event: Event) -> [Effect] {
        switch (state, event) {
        case (_, .opened(let sheet)):
            state = .shown(sheet)
        case (.shown, .closed(let next)):
            state = .leaving(then: next)
        // SwiftUI says a sheet closed after the app has closed it too.
        case (.leaving, .closed(then: nil)), (.none, .closed(then: nil)):
            break
        case (.leaving(then: let next), .left):
            state = .none
            return next.map { [.open($0)] } ?? []
        // The sheet before the one showing, or one that had nothing to follow.
        case (.shown, .left), (.none, .left):
            break
        case (.leaving, .closed), (.none, .closed):
            AidenMachineTrace.refused(event, in: state, by: Self.self)
        }
        return []
    }
}
