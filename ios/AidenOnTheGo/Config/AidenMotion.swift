import SwiftUI

/// The app's animation curves, named by what moves. Views use the names, so a
/// curve is tuned in one place and Reduce Motion is honoured in one place.
/// Every curve can be interrupted, and none repeats.
enum AidenMotion: CaseIterable, Sendable {
    /// A control under the finger.
    case press
    /// A selection moving to another option.
    case choose
    /// A dragged thing coming to rest. One let go while moving takes its
    /// speed along with `settle(from:to:velocity:reduceMotion:)`.
    case settle
    /// Content changing in place: a name, a count, a row moving sections.
    case change
    /// Something appearing or leaving.
    case fade
    /// An outcome the person was waiting for.
    case confirm
    /// A bar following a live voice level, which changes many times a second.
    case level

    /// Nil where Reduce Motion means nothing moves. The rest become one short
    /// ease, so what they animate must be opacity: a view that also slides or
    /// scales drops that part itself.
    func animation(reduceMotion: Bool) -> Animation? {
        if reduceMotion {
            return switch self {
            case .press, .choose, .settle, .level: nil
            case .change, .fade, .confirm: .easeOut(duration: 0.15)
            }
        }
        return switch self {
        case .press: .snappy(duration: 0.16)
        case .choose: .snappy(duration: 0.22)
        case .settle: .spring(Self.settling)
        case .change: .smooth(duration: 0.28)
        case .fade: .easeOut(duration: 0.18)
        case .confirm: .spring(duration: 0.38, bounce: 0.2)
        case .level: .snappy(duration: 0.12)
        }
    }

    private static let settling = Spring(duration: 0.32, bounce: 0.14)

    /// `settle`, starting at the finger's speed in points a second. SwiftUI's
    /// `tracksVelocity` was measured to start this spring from rest. Use it on the
    /// dragged thing alone: the speed is relative to how far that has to go.
    static func settle(from start: CGFloat, to end: CGFloat, velocity: CGFloat, reduceMotion: Bool) -> Animation? {
        guard !reduceMotion, abs(end - start) > 0.5 else { return settle.animation(reduceMotion: reduceMotion) }
        return .interpolatingSpring(settling, initialVelocity: velocity / (end - start))
    }
}

/// `withAnimation` for a named curve. Pass the `aidenReduceMotion` environment
/// value, which also holds the in-app setting.
@MainActor
func withAidenMotion<Result>(
    _ motion: AidenMotion,
    reduceMotion: Bool,
    _ body: () throws -> Result
) rethrows -> Result {
    try withAnimation(motion.animation(reduceMotion: reduceMotion), body)
}

private struct AidenMotionModifier<Value: Equatable>: ViewModifier {
    let motion: AidenMotion
    let value: Value
    @Environment(\.aidenReduceMotion) private var reduceMotion

    func body(content: Content) -> some View {
        content.animation(motion.animation(reduceMotion: reduceMotion), value: value)
    }
}

private struct AidenValueTransitionModifier: ViewModifier {
    let value: Double?
    @Environment(\.aidenReduceMotion) private var reduceMotion

    func body(content: Content) -> some View {
        content.contentTransition(transition)
    }

    private var transition: ContentTransition {
        if reduceMotion { return .opacity }
        guard let value else { return .numericText() }
        return .numericText(value: value)
    }
}

extension View {
    /// Animates this view with a named curve whenever `value` changes.
    func aidenAnimation<Value: Equatable>(_ motion: AidenMotion, value: Value) -> some View {
        modifier(AidenMotionModifier(motion: motion, value: value))
    }

    /// Morphs this view's text in place when it changes: a count, a time, a
    /// name. Give a count its `value` so its digits roll the right way. The
    /// change still needs an animation, from `aidenAnimation` or `withAidenMotion`.
    func aidenValueTransition(_ value: Double? = nil) -> some View {
        modifier(AidenValueTransitionModifier(value: value))
    }
}

extension AnyTransition {
    /// Something new under the last thing said: a card, a notice. It fades in
    /// while rising the last few points, or only fades under Reduce Motion.
    static func aidenArrive(reduceMotion: Bool) -> AnyTransition {
        reduceMotion ? .opacity : .opacity.combined(with: .offset(y: AidenSpacing.s))
    }
}

/// A button that gives a little under the finger and returns at once. Under
/// Reduce Motion, or at a `scale` of 1 for a line of text that shouldn't move,
/// it dims instead. It draws no shape of its own.
struct AidenPressStyle: ButtonStyle {
    var scale: CGFloat = 0.97

    func makeBody(configuration: Configuration) -> some View {
        AidenPressBody(label: configuration.label, isPressed: configuration.isPressed, scale: scale)
    }
}

private struct AidenPressBody<Label: View>: View {
    let label: Label
    let isPressed: Bool
    let scale: CGFloat
    @Environment(\.aidenReduceMotion) private var reduceMotion
    @Environment(\.isEnabled) private var isEnabled

    var body: some View {
        label
            .opacity(isEnabled ? (isPressed && (reduceMotion || scale == 1) ? 0.6 : 1) : 0.4)
            .scaleEffect(isPressed && !reduceMotion ? scale : 1)
            .aidenAnimation(.press, value: isPressed)
    }
}
