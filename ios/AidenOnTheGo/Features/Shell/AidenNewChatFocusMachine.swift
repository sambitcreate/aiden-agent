import Foundation

/// Whether a new-chat composer is resting, being written in, or waiting for
/// something it opened (a sheet, the photo picker) to close.
struct AidenNewChatFocusMachine: Equatable, Sendable {
    enum State: Equatable, Sendable {
        case offScreen
        case resting
        case composing
        /// `returns` is whether the keyboard was up, and so comes back.
        case away(returns: Bool)
        /// That closed and the keyboard is on its way back.
        case returning
        /// The drawer is over it. The field can take its focus back before the
        /// drawer has quite gone.
        case covered(hasFocus: Bool)
    }

    enum Event: Equatable, Sendable {
        case appeared
        case disappeared
        case focused
        case unfocused
        /// Something opened over the composer from one of its own controls.
        case opened
        /// It closed. `canReturn` is false when the person has moved on.
        case closed(canReturn: Bool)
        /// The keyboard was asked for and didn't come.
        case keyboardStayedAway
        case drawerOpened
        case drawerClosed
    }

    enum Effect: Equatable, Sendable {
        case raiseKeyboard
        /// It came, or is no longer wanted.
        case stopWaiting
    }

    private(set) var state: State = .offScreen

    /// Open as a card, with its pills and controls.
    var isOpen: Bool {
        switch state {
        case .composing, .away, .returning: true
        case .offScreen, .resting, .covered: false
        }
    }

    /// The dock stays away while the keyboard is about to come back.
    var holdsDockAway: Bool {
        switch state {
        case .away(returns: true), .returning: true
        case .offScreen, .resting, .composing, .away(returns: false), .covered: false
        }
    }

    mutating func handle(_ event: Event) -> [Effect] {
        switch (state, event) {
        case (.returning, .disappeared):
            state = .offScreen
            return [.stopWaiting]
        case (_, .disappeared):
            state = .offScreen
        case (.offScreen, .appeared):
            state = .resting
        // A page coming back can hand the field its focus before it has appeared.
        case (.offScreen, .focused), (.resting, .focused):
            state = .composing
        case (.composing, .unfocused):
            state = .resting
        case (.resting, .opened):
            state = .away(returns: false)
        case (.composing, .opened):
            state = .away(returns: true)
        case (.returning, .opened):
            state = .away(returns: true)
            return [.stopWaiting]
        // Whatever it opened can hand the field its focus back by itself.
        case (.away, .focused):
            state = .composing
        case (.away(returns: true), .closed(canReturn: true)):
            state = .returning
            return [.raiseKeyboard]
        case (.away, .closed):
            state = .resting
        case (.returning, .focused):
            state = .composing
            return [.stopWaiting]
        case (.returning, .keyboardStayedAway):
            state = .resting
        case (.returning, .drawerOpened):
            state = .covered(hasFocus: false)
            return [.stopWaiting]
        case (.offScreen, .drawerOpened), (.resting, .drawerOpened), (.composing, .drawerOpened), (.away, .drawerOpened):
            state = .covered(hasFocus: false)
        case (.covered, .focused):
            state = .covered(hasFocus: true)
        case (.covered, .unfocused):
            state = .covered(hasFocus: false)
        case (.covered(let hasFocus), .drawerClosed):
            state = hasFocus ? .composing : .resting
        // The keyboard goes as a sheet arrives: not the person leaving.
        case (.away, .unfocused), (.away, .opened), (.returning, .unfocused), (.composing, .closed),
             // A view reports what it is when it appears, whatever it was.
             (.resting, .appeared), (.composing, .appeared), (.away, .appeared), (.returning, .appeared),
             (.covered, .appeared), (.resting, .unfocused), (.composing, .focused), (.offScreen, .unfocused),
             (.covered, .drawerOpened), (.covered, .closed), (.offScreen, .drawerClosed), (.resting, .drawerClosed),
             (.composing, .drawerClosed), (.away, .drawerClosed), (.returning, .drawerClosed):
            break
        case (.offScreen, .opened), (.offScreen, .closed), (.resting, .closed),
             (.returning, .closed), (.covered, .opened), (.offScreen, .keyboardStayedAway),
             (.resting, .keyboardStayedAway), (.composing, .keyboardStayedAway), (.away, .keyboardStayedAway),
             (.covered, .keyboardStayedAway):
            AidenMachineTrace.refused(event, in: state, by: Self.self)
        }
        return []
    }
}
