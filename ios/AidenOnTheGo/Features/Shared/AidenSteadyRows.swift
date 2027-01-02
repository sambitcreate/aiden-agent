import SwiftUI

/// Draws a list's rows, and holds them still while a finger is on them or they
/// scroll. What arrived meanwhile moves in once they rest.
struct AidenSteadyRows<Value: Equatable, Content: View>: View {
    let value: Value
    /// Whether there are rows to follow from one value to the next.
    let hasRows: (Value) -> Bool
    let content: (Value) -> Content

    @State private var held: AidenHeldRows<Value>
    @Environment(\.aidenReduceMotion) private var reduceMotion
    @Environment(\.aidenTabPresence) private var presence

    init(_ value: Value, hasRows: @escaping (Value) -> Bool, @ViewBuilder content: @escaping (Value) -> Content) {
        self.value = value
        self.hasRows = hasRows
        self.content = content
        _held = State(initialValue: AidenHeldRows(value))
    }

    var body: some View {
        content(held.shown)
            .onScrollPhaseChange { _, phase in hold(.scroll, phase != .idle) }
            .gesture(AidenTouchDown { hold(.touch, $0) })
            .onChange(of: value) { _, value in
                if presence.isShowing, hasRows(held.shown) {
                    withAidenMotion(.change, reduceMotion: reduceMotion) { held.offer(value) }
                } else {
                    held.offer(value)
                }
            }
            .onDisappear {
                held.set(.touch, false)
                held.set(.scroll, false)
            }
    }

    private func hold(_ hold: AidenHeldRows<Value>.Hold, _ isHeld: Bool) {
        withAidenMotion(.change, reduceMotion: reduceMotion) { held.set(hold, isHeld) }
    }
}

/// A list's rows, held still while a finger is on them: a row that moved then
/// would be the wrong one under the tap. The newest rows wait their turn.
struct AidenHeldRows<Value: Equatable> {
    enum Hold: Hashable {
        case touch, scroll
    }

    private(set) var shown: Value
    private var latest: Value?
    private var holds: Set<Hold> = []

    init(_ value: Value) { shown = value }

    mutating func offer(_ value: Value) {
        latest = value
        settle()
    }

    mutating func set(_ hold: Hold, _ isHeld: Bool) {
        if isHeld { holds.insert(hold) } else { holds.remove(hold) }
        settle()
    }

    private mutating func settle() {
        guard holds.isEmpty, let latest else { return }
        shown = latest
        self.latest = nil
    }
}

/// Tells when a finger is on the view, and when the last one has left. It
/// never recognises anything, so taps, scrolls and presses go on as they were.
private struct AidenTouchDown: UIGestureRecognizerRepresentable {
    let onChange: (Bool) -> Void

    func makeUIGestureRecognizer(context: Context) -> Recognizer {
        let recognizer = Recognizer()
        recognizer.cancelsTouchesInView = false
        recognizer.delaysTouchesEnded = false
        return recognizer
    }

    func updateUIGestureRecognizer(_ recognizer: Recognizer, context: Context) {
        recognizer.onChange = onChange
    }

    final class Recognizer: UIGestureRecognizer {
        var onChange: ((Bool) -> Void)?
        private var fingers: Set<UITouch> = []

        override func touchesBegan(_ touches: Set<UITouch>, with event: UIEvent) { change { fingers.formUnion(touches) } }
        override func touchesEnded(_ touches: Set<UITouch>, with event: UIEvent) { change { fingers.subtract(touches) } }
        override func touchesCancelled(_ touches: Set<UITouch>, with event: UIEvent) { change { fingers.subtract(touches) } }
        override func canBePrevented(by other: UIGestureRecognizer) -> Bool { false }
        override func canPrevent(_ other: UIGestureRecognizer) -> Bool { false }

        private func change(_ edit: () -> Void) {
            let wasDown = !fingers.isEmpty
            edit()
            if fingers.isEmpty, wasDown { state = .failed }
            if fingers.isEmpty == wasDown { onChange?(!wasDown) }
        }
    }
}
