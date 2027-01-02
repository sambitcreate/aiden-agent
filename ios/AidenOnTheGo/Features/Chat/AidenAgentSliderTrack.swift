import SwiftUI

/// What the Model sheet says of the slider besides where the chat is.
struct AidenAgentSliderShown: Equatable {
    /// The stop a held thumb goes to if it is let go, then the one it is on its
    /// way to. The chat moves there a moment later than the thumb is let go, and
    /// without this the thumb would set off for the old stop first.
    var stop: Int?
    /// The stop that can't run that the person reached for, whose reason shows.
    var refused: Refusal?

    enum Refusal: Equatable {
        /// It is stopping the thumb under the finger.
        case held(Int)
        /// The finger has left, so its reason goes after a moment. The count
        /// starts that moment again for a second try at the same stop.
        case said(Int, UInt)

        var index: Int {
            switch self {
            case .held(let index), .said(let index, _): index
            }
        }
    }

    private var tries: UInt = 0

    init(stop: Int? = nil) { self.stop = stop }

    mutating func say(_ index: Int) {
        tries += 1
        refused = .said(index, tries)
    }
}

/// Sends the thumb to a stop the person chose, with one soft landing unless it
/// is caught or sent elsewhere on the way.
@MainActor
final class AidenAgentSliderGlide {
    private var current = 0
    /// Felt once the thumb gets there.
    private var landing: (() -> Void)?
    /// The part of the track a thumb let go at speed stays on.
    private(set) var range: ClosedRange<CGFloat>?
    /// The thumb's own spring, when it was let go while moving.
    fileprivate var spring: Animation?

    /// A finger came down, so what was under way never lands.
    func interrupt() {
        current += 1
        landing = nil
        range = nil
        spring = nil
    }

    /// The thumb was drawn this far from where it was sent. The spring goes on
    /// closing the last point for a while, and a landing felt after that is late.
    /// Called as a view updates, so what it sets off waits for the update to end.
    fileprivate func drew(_ distance: CGFloat) {
        guard let landing, abs(distance) < 1.5 else { return }
        self.landing = nil
        Task { landing() }
    }

    func run(
        reduceMotion: Bool,
        haptics: (any AidenHapticEmitting)?,
        within range: ClosedRange<CGFloat>? = nil,
        spring: Animation? = nil,
        _ change: () -> Void,
        landed: @escaping () -> Void = {}
    ) {
        interrupt()
        let mine = current
        landing = haptics.map { haptics in { haptics.play(.soft) } }
        self.range = range
        self.spring = spring
        withAnimation(
            AidenMotion.settle.animation(reduceMotion: reduceMotion),
            completionCriteria: .logicallyComplete,
            change
        ) {
            guard self.current == mine else { return }
            self.landing?()
            self.landing = nil
            self.spring = nil
            landed()
        }
    }
}

/// The track: a dot for each stop, fainter where a turn can't run, and the
/// thumb. Drag the thumb, or tap a stop. VoiceOver and a keyboard step it.
struct AidenAgentSliderTrack: View {
    @Environment(\.aidenPalette) private var palette
    @Environment(\.aidenReduceMotion) private var reduceMotion
    @Environment(\.layoutDirection) private var layoutDirection
    @Environment(AidenHapticCenter.self) private var haptics: AidenHapticCenter?
    @FocusState private var isFocused: Bool
    @State private var drag = AidenAgentSliderDrag()
    @State private var leap = AidenAgentSliderLeap()
    @State private var nudge: CGFloat = 0
    @State private var width: CGFloat = 0
    @State private var drawn = AidenAgentSliderDrawnThumb()

    let state: AidenAgentSliderState
    let valueText: String
    let glide: AidenAgentSliderGlide
    @Binding var shown: AidenAgentSliderShown
    let onSelect: (String) -> Void
    /// Steps one stop back (-1) or ahead (+1); false when there is nowhere to go.
    let onStep: (Int) -> Bool

    private static let space = "aidenAgentSliderTrack"
    private static let nudgeDistance: CGFloat = 8

    private var rail: AidenAgentSliderRail {
        AidenAgentSliderRail(stops: state.views.map(\.isAvailable), width: width)
    }

    private var isRightToLeft: Bool { layoutDirection == .rightToLeft }

    /// Between a place on screen and a distance along the rail.
    private func mirrored(_ x: CGFloat) -> CGFloat { isRightToLeft ? width - x : x }

    /// Where on screen a thumb on its way to `x` stays. Nil under a finger,
    /// which the drag holds to the track itself.
    private func limits(to x: CGFloat) -> ClosedRange<CGFloat>? {
        guard drag.thumb == nil else { return nil }
        let range = glide.range.flatMap { $0.contains(x) ? $0 : nil } ?? rail.range
        return isRightToLeft ? mirrored(range.upperBound)...mirrored(range.lowerBound) : range
    }

    var body: some View {
        let rail = rail
        let isCustom = state.position.isCustom && !drag.isHoldingThumb
        let thumb = drag.thumb ?? rail.position(of: shown.stop ?? state.position.thumbIndex)
        ZStack {
            Capsule().fill(AidenSettingsTokens.track(palette))
            ForEach(Array(state.views.enumerated()), id: \.element.id) { index, view in
                AidenAgentSliderDot(isAvailable: view.isAvailable)
                    .position(x: mirrored(rail.position(of: index)), y: AidenAgentSliderRail.thumbSize / 2)
            }
            Circle()
                .fill(isCustom ? palette.foreground.opacity(0.22) : palette.fillAccent)
                .aidenAnimation(.choose, value: isCustom)
                .frame(width: AidenAgentSliderRail.thumbSize, height: AidenAgentSliderRail.thumbSize)
                .scaleEffect(drag.isHoldingThumb && !reduceMotion ? 1.06 : 1)
                .aidenAnimation(.press, value: drag.isHoldingThumb)
                .aidenAgentSliderPlace(
                    x: mirrored(thumb) + nudge,
                    limits: limits(to: thumb),
                    leap: leap,
                    drawn: drawn,
                    glide: glide,
                    reduceMotion: reduceMotion
                )
        }
        .environment(\.layoutDirection, .leftToRight)
        .frame(height: AidenAgentSliderRail.thumbSize)
        .onGeometryChange(for: CGFloat.self) { $0.size.width } action: { width = $0 }
        .contentShape(Capsule())
        .coordinateSpace(name: Self.space)
        .onTapGesture(coordinateSpace: .named(Self.space)) { tap(at: mirrored($0.x)) }
        .gesture(AidenHorizontalPan(
            space: .named(Self.space),
            onPress: { location in
                if let location { press(at: location.x) } else { follow(.lifted) }
            },
            onChanged: { location, _ in follow(.moved(to: mirrored(location.x))) },
            onEnded: { velocity in follow(.released(velocity: isRightToLeft ? -velocity : velocity)) },
            onCancelled: { follow(.cancelled) }
        ))
        .overlay {
            // The neutral keyboard focus ring, only while the track has focus.
            if isFocused {
                Capsule().stroke(palette.focusRing, lineWidth: 2).padding(-3)
            }
        }
        .animation(AidenMotion.settle.animation(reduceMotion: reduceMotion)) { track in
            track.offset(x: reduceMotion ? 0 : (isRightToLeft ? -drag.lean : drag.lean))
        }
        .onChange(of: state.position) {
            if !drag.isHoldingThumb { shown.stop = nil }
        }
        // Another set of stops, or another width, under the finger: the drag
        // is off rather than landing somewhere it never showed.
        .onChange(of: rail) { callOff() }
        .onChange(of: state.views.map(\.id)) { callOff() }
        .focusable()
        .focused($isFocused)
        .onKeyPress(.leftArrow) { step(isRightToLeft ? 1 : -1); return .handled }
        .onKeyPress(.rightArrow) { step(isRightToLeft ? -1 : 1); return .handled }
        .onKeyPress(.home) { jump(toLast: false); return .handled }
        .onKeyPress(.end) { jump(toLast: true); return .handled }
        .modifier(AidenAgentSliderAccessibility(
            views: state.views,
            valueText: valueText,
            // A double tap lands on the thumb, where it changes nothing.
            activation: UnitPoint(
                x: width > 0 ? mirrored(rail.position(of: state.position.thumbIndex)) / width : 0.5, y: 0.5
            ),
            onStep: step,
            onSelect: { id in land(on: state.views.firstIndex { $0.id == id }) }
        ))
    }

    // MARK: Finger

    private func callOff() {
        follow(.cancelled)
        shown.refused = nil
        shown.stop = nil
    }

    private func press(at x: CGFloat) {
        glide.interrupt()
        shown.refused = nil
        // Where it is drawn, so that caught on its way it holds still.
        let thumb = drawn.x ?? mirrored(rail.position(of: state.position.thumbIndex))
        var next = drag
        _ = next.handle(.pressed(at: mirrored(x), thumb: mirrored(thumb), rail))
        withAnimation(.aidenAgentSliderHalt) {
            drag = next
            nudge = 0
            leap.settle()
        }
    }

    private func follow(_ event: AidenAgentSliderDrag.Event) {
        let before = drag.thumb
        let wasAt = drawn.x
        var next = drag
        let effects = next.handle(event)
        for effect in effects {
            switch effect {
            case .land(let stop, let refused):
                // The drag ends inside the animation, so the spring starts
                // where the thumb is.
                finish(on: stop, within: drag.hold?.range, spring: spring(to: stop, after: event)) { drag = next }
                // It was felt and announced as it stopped the thumb.
                if let refused { shown.say(refused) } else { shown.refused = nil }
                return
            case .rest:
                let home = rail.position(of: state.position.thumbIndex)
                let goHome = {
                    drag = next
                    shown.stop = nil
                }
                if let before, abs(before - home) > 0.5 {
                    // A touch that was taken away isn't the person letting go.
                    glide.run(reduceMotion: reduceMotion, haptics: event == .cancelled ? nil : haptics, goHome)
                } else {
                    goHome()
                }
                if case .held = shown.refused { shown.refused = nil }
                return
            case .tick, .limit, .leapt:
                break
            }
        }
        guard let hold = next.hold else {
            drag = next
            return
        }
        if effects.contains(.leapt), let wasAt, let thumb = next.thumb {
            leap.start(from: wasAt, to: mirrored(thumb), remaining: drawn.remaining)
        }
        drag = next
        if effects.contains(.limit) { haptics?.play(.limit) } else if effects.contains(.tick) { haptics?.play(.tick) }
        if shown.stop != hold.stop { shown.stop = hold.stop }
        let refused = hold.refused.map(AidenAgentSliderShown.Refusal.held)
        if shown.refused != refused {
            shown.refused = refused
            announceRefusal()
        }
    }

    /// The spring that takes the thumb on from the finger. One that was being
    /// stopped wasn't moving, whatever the finger was doing.
    private func spring(to stop: Int?, after event: AidenAgentSliderDrag.Event) -> Animation? {
        guard case .released(let velocity) = event, let hold = drag.hold, !hold.isStopped else { return nil }
        let end = rail.position(of: stop ?? state.position.thumbIndex)
        return AidenMotion.settle(from: hold.thumb, to: end, velocity: velocity, reduceMotion: reduceMotion)
    }

    // MARK: Choosing

    private func tap(at x: CGFloat) {
        guard let index = rail.nearest(to: x) else { return }
        if state.views[index].isAvailable {
            land(on: index)
        } else {
            // The stop is what was felt, so a thumb this touch caught goes home quietly.
            glide.run(reduceMotion: reduceMotion, haptics: nil) {
                drag = AidenAgentSliderDrag()
                shown.stop = nil
            }
            refuse(index)
        }
    }

    private func land(on index: Int?) {
        guard let index, state.views.indices.contains(index), index != state.position.stopIndex else { return }
        shown.refused = nil
        // A tap can arrive before its finger's lift, which would otherwise
        // let go of the thumb outside the glide.
        finish(on: index) { drag = AidenAgentSliderDrag() }
    }

    private func finish(
        on index: Int?,
        within range: ClosedRange<CGFloat>? = nil,
        spring: Animation? = nil,
        _ change: () -> Void
    ) {
        glide.run(reduceMotion: reduceMotion, haptics: haptics, within: range, spring: spring) {
            change()
            guard let index, state.views.indices.contains(index), index != state.position.stopIndex else {
                shown.stop = nil
                return
            }
            shown.stop = index
            onSelect(state.views[index].id)
        } landed: {
            shown.stop = nil
        }
    }

    private func step(_ direction: Int) {
        shown.refused = nil
        shown.stop = nil
        var moved = false
        let from = state.position
        glide.interrupt()
        withAidenMotion(.settle, reduceMotion: reduceMotion) { moved = onStep(direction) }
        guard !moved else {
            haptics?.play(.tick)
            return
        }
        if let blocked = AidenAgentSliderResolver.blocking(state.views, from: from, direction: direction) {
            refuse(blocked)
        } else {
            haptics?.play(.limit)
        }
    }

    private func jump(toLast: Bool) {
        land(on: AidenAgentSliderResolver.edge(state.views, last: toLast))
    }

    /// Says why a stop can't run. The thumb leans that way and comes back.
    private func refuse(_ index: Int) {
        shown.say(index)
        announceRefusal()
        haptics?.play(.limit)
        let thumb = state.position.thumbIndex
        guard !reduceMotion, index != thumb else { return }
        let side: CGFloat = (index > thumb) == isRightToLeft ? -1 : 1
        withAnimation(AidenMotion.press.animation(reduceMotion: false), completionCriteria: .logicallyComplete) {
            nudge = side * Self.nudgeDistance
        } completion: {
            withAidenMotion(.settle, reduceMotion: false) { nudge = 0 }
        }
    }

    private func announceRefusal() {
        guard let index = shown.refused?.index, state.views.indices.contains(index) else { return }
        AccessibilityNotification.Announcement(state.views[index].refusal).post()
    }
}

private struct AidenAgentSliderDot: View {
    @Environment(\.aidenPalette) private var palette
    let isAvailable: Bool

    var body: some View {
        let size: CGFloat = isAvailable ? 6 : AidenAgentSliderRail.pegSize
        Circle()
            .fill(palette.secondary.opacity(isAvailable ? 1 : 0.5))
            .frame(width: size, height: size)
    }
}

/// Ends the animation under way. A change without one leaves it running on top
/// of the new value, and a caught thumb would slip out from under the finger.
private struct AidenAgentSliderHalt: CustomAnimation {
    func animate<V: VectorArithmetic>(value: V, time: TimeInterval, context: inout AnimationContext<V>) -> V? { nil }

    func shouldMerge<V: VectorArithmetic>(
        previous: Animation, value: V, time: TimeInterval, context: inout AnimationContext<V>
    ) -> Bool { true }
}

extension Animation {
    static var aidenAgentSliderHalt: Animation { Animation(AidenAgentSliderHalt()) }
}

/// A step the thumb took in one go: to a finger that came down elsewhere or
/// moved before it was known to drag, or past a stop that can't run. The thumb
/// belongs to the finger at once, and what is left of the step closes on its own.
struct AidenAgentSliderLeap: Equatable {
    private(set) var count: CGFloat = 0
    private(set) var distance: CGFloat = 0

    /// `remaining` is how much of the leap before this one is still to close,
    /// in leaps.
    mutating func start(from: CGFloat, to: CGFloat, remaining: CGFloat) {
        count += 1
        distance = (from - to) / max(1 + remaining, 0.5)
    }

    mutating func settle() { distance = 0 }
}

/// Where the thumb is on screen right now, part way through an animation too,
/// so a finger can take hold of it there.
@MainActor
final class AidenAgentSliderDrawnThumb {
    fileprivate var place: CGFloat?
    fileprivate var behind: CGFloat = 0
    fileprivate var target: CGFloat = 0
    fileprivate(set) var remaining: CGFloat = 0
    var x: CGFloat? { place.map { $0 + behind } }
}

extension View {
    /// Puts the thumb at `x`, less what is left of its last leap. A spring
    /// that starts at the finger's speed can carry it past `limits`, where it
    /// gives a little, as the track does to a push.
    func aidenAgentSliderPlace(
        x: CGFloat,
        limits: ClosedRange<CGFloat>?,
        leap: AidenAgentSliderLeap,
        drawn: AidenAgentSliderDrawnThumb,
        glide: AidenAgentSliderGlide,
        reduceMotion: Bool
    ) -> some View {
        modifier(AidenAgentSliderThumbPlace(
            x: x, distance: leap.distance, target: x, limits: limits, count: leap.count, drawn: drawn, glide: glide,
            closing: AidenMotion.settle.animation(reduceMotion: reduceMotion)
        ))
        // The thumb alone: at its speed anything else in the change would leap.
        .transaction { change in
            if change.animation != nil, let spring = glide.spring { change.animation = spring }
        }
    }
}

/// `x` and the leap's distance change together, so a halt catches both in the
/// same frame. How much of the leap is closed has an animation of its own,
/// which `x` following a finger doesn't disturb.
@Animatable
private struct AidenAgentSliderThumbPlace: ViewModifier {
    var x: CGFloat
    var distance: CGFloat
    @AnimatableIgnored var target: CGFloat
    @AnimatableIgnored var limits: ClosedRange<CGFloat>?
    @AnimatableIgnored var count: CGFloat
    @AnimatableIgnored var drawn: AidenAgentSliderDrawnThumb
    @AnimatableIgnored var glide: AidenAgentSliderGlide
    @AnimatableIgnored var closing: Animation?

    func body(content: Content) -> some View {
        let placed = limits.map { AidenAgentSliderRail.held(x, in: $0) } ?? x
        drawn.place = placed
        drawn.target = target
        glide.drew(placed + drawn.behind - target)
        return content
            .animation(closing) { thumb in
                thumb.modifier(AidenAgentSliderLeapOffset(
                    closed: count, count: count, distance: distance, drawn: drawn, glide: glide
                ))
            }
            .position(x: placed, y: AidenAgentSliderRail.thumbSize / 2)
    }
}

@Animatable
private struct AidenAgentSliderLeapOffset: ViewModifier {
    /// The leaps closed so far; part way to `count` while one closes.
    var closed: CGFloat
    @AnimatableIgnored var count: CGFloat
    @AnimatableIgnored var distance: CGFloat
    @AnimatableIgnored var drawn: AidenAgentSliderDrawnThumb
    @AnimatableIgnored var glide: AidenAgentSliderGlide

    func body(content: Content) -> some View {
        let remaining = count - closed
        drawn.remaining = remaining
        drawn.behind = distance * remaining
        if let x = drawn.x { glide.drew(x - drawn.target) }
        return content.offset(x: distance * remaining)
    }
}

/// The track as one adjustable control. Each stop that can run is an action,
/// and each that can't is read with its reason.
private struct AidenAgentSliderAccessibility: ViewModifier {
    let views: [AidenAgentSliderStopView]
    let valueText: String
    let activation: UnitPoint
    let onStep: (Int) -> Void
    let onSelect: (String) -> Void

    func body(content: Content) -> some View {
        let blocked = views.filter { !$0.isAvailable }
        content
            .accessibilityElement()
            .accessibilityLabel("Agent Slider")
            .accessibilityValue(valueText)
            .accessibilityActivationPoint(activation)
            .accessibilityAdjustableAction { direction in
                switch direction {
                case .increment: onStep(1)
                case .decrement: onStep(-1)
                @unknown default: break
                }
            }
            .accessibilityActions {
                ForEach(views.filter(\.isAvailable)) { view in
                    Button(view.label) { onSelect(view.id) }
                }
            }
            .accessibilityCustomContent(
                AccessibilityCustomContentKey("Can't run now"),
                blocked.isEmpty ? nil : Text(verbatim: blocked.map(\.refusal).joined(separator: ". "))
            )
            .accessibilityIdentifier("aiden.agentSlider.track")
    }
}
