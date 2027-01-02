import CoreGraphics

/// The Agent Slider's track as distances along it: stops spread evenly, each
/// either one the thumb can rest on or a peg that stops it. Distances run from
/// the first stop's side, so a right-to-left layout mirrors them as it draws.
struct AidenAgentSliderRail: Equatable, Sendable {
    /// Whether each stop can run.
    let stops: [Bool]
    let width: CGFloat

    static let thumbSize: CGFloat = 44
    /// From the track's end to its first stop, so the thumb fills the end.
    static let inset: CGFloat = thumbSize / 2
    static let pegSize: CGFloat = 4

    var spacing: CGFloat {
        max(width - Self.inset * 2, 0) / CGFloat(max(stops.count - 1, 1))
    }

    func position(of index: Int) -> CGFloat {
        Self.inset + spacing * CGFloat(index)
    }

    /// From the first stop to the last.
    var range: ClosedRange<CGFloat> { Self.inset...max(Self.inset, position(of: stops.count - 1)) }

    /// The nearest stop to `x` that `accepts` takes. `current` keeps the title
    /// until another is clearly nearer, so a still finger on a midpoint doesn't flicker.
    func nearest(to x: CGFloat, keeping current: Int? = nil, where accepts: (Int) -> Bool = { _ in true }) -> Int? {
        func distance(_ index: Int) -> CGFloat { abs(position(of: index) - x) }
        guard let best = stops.indices.filter(accepts).min(by: { distance($0) < distance($1) }) else { return nil }
        guard let current, stops.indices.contains(current), accepts(current) else { return best }
        return distance(current) - distance(best) > spacing * Self.hysteresis ? best : current
    }

    /// Where the thumb can move: the stretches between pegs that hold a stop
    /// it can rest on, ending where the thumb touches the peg.
    var stretches: [ClosedRange<CGFloat>] {
        let reach = min(Self.inset + Self.pegSize / 2, spacing / 2)
        var found: [ClosedRange<CGFloat>] = []
        var start = Self.inset
        var holdsAStop = false
        for (index, runs) in stops.enumerated() {
            if runs {
                holdsAStop = true
            } else {
                if holdsAStop { found.append(start...max(start, position(of: index) - reach)) }
                start = position(of: index) + reach
                holdsAStop = false
            }
        }
        if holdsAStop { found.append(start...max(start, position(of: stops.count - 1))) }
        return found
    }

    /// `x`, leaning toward a stop it is close to. It never draws the thumb more
    /// than 2.5 pt from the finger, and meets the plain distance where it starts.
    func magnetized(_ x: CGFloat) -> CGFloat {
        guard let index = nearest(to: x, where: { stops[$0] }) else { return x }
        let pull = min(Self.magnet, spacing * 0.2)
        let offset = x - position(of: index)
        guard pull > 0, abs(offset) < pull else { return x }
        return position(of: index) + offset * abs(offset) / pull
    }

    /// How far the track gives when the thumb is pushed `overshoot` past where it can go.
    static func lean(_ overshoot: CGFloat) -> CGFloat {
        let give = Self.give * (1 - 1 / (abs(overshoot) * 0.55 / Self.give + 1))
        return overshoot < 0 ? -give : give
    }

    /// `x`, or past `range` no further than the track gives.
    static func held(_ x: CGFloat, in range: ClosedRange<CGFloat>) -> CGFloat {
        let inside = min(max(x, range.lowerBound), range.upperBound)
        return inside + lean(x - inside)
    }

    private static let hysteresis: CGFloat = 0.08
    private static let magnet: CGFloat = 10
    private static let give: CGFloat = 6
}

/// One finger on the Agent Slider's track, from touching it to letting go. The
/// thumb follows the finger from where it was grabbed, can rest only on a stop
/// that can run, and is stopped by the track's ends and by a stop that can't.
/// A stop that can't run lets go once the finger is past it and another can be reached.
struct AidenAgentSliderDrag: Equatable, Sendable {
    enum State: Equatable, Sendable {
        case idle
        /// The finger is down and hasn't moved. On the thumb, it holds the thumb where it caught it.
        case pressed(at: CGFloat, thumb: CGFloat, isHolding: Bool, AidenAgentSliderRail)
        case dragging(Hold)
    }

    struct Hold: Equatable, Sendable {
        let rail: AidenAgentSliderRail
        /// From the finger to the thumb's middle, as it was grabbed.
        let grab: CGFloat
        /// Where the thumb was, for a thumb parked on a stop that can't run.
        let start: CGFloat
        /// Where the finger asks the thumb to be.
        fileprivate(set) var reach: CGFloat
        /// The stretch of track the thumb is on; nil until it has left a peg.
        fileprivate(set) var stretch: Int?
        /// The stop the thumb goes to when let go.
        fileprivate(set) var stop: Int?
        /// The stop that can't run that is stopping the thumb.
        fileprivate(set) var refused: Int?
        /// Which way the thumb was stopped. It counts as stopped until the
        /// finger has clearly come back.
        fileprivate(set) var stopped: Side?

        /// Where the thumb can go without the finger taking it past a peg.
        var range: ClosedRange<CGFloat> {
            let stretches = rail.stretches
            if let stretch, stretches.indices.contains(stretch) { return stretches[stretch] }
            guard let first = stretches.first, let last = stretches.last else { return start...start }
            return min(start, first.lowerBound)...max(start, last.upperBound)
        }

        fileprivate var held: CGFloat { min(max(reach, range.lowerBound), range.upperBound) }
        fileprivate var overshoot: CGFloat { reach - held }
        /// The finger is past where the thumb can go.
        var isStopped: Bool { overshoot != 0 }
        var thumb: CGFloat { rail.magnetized(held) }
    }

    enum Side: Equatable, Sendable { case back, ahead }

    enum Event: Equatable, Sendable {
        /// `thumb` is where the thumb is drawn at this moment, moving or not.
        case pressed(at: CGFloat, thumb: CGFloat, AidenAgentSliderRail)
        case moved(to: CGFloat)
        /// Let go, at `velocity` points a second.
        case released(velocity: CGFloat)
        /// The finger left without dragging, or after a drag ended.
        case lifted
        /// The system took the touch, or the stops changed under it.
        case cancelled
    }

    enum Effect: Equatable, Sendable {
        /// The thumb passed onto another stop.
        case tick
        /// The thumb was stopped.
        case limit
        /// The thumb is drawn somewhere other than where it was, in one step.
        case leapt
        /// Let go: the thumb goes to this stop, or back where it was for nil.
        /// `refused` was still stopping it.
        case land(Int?, refused: Int?)
        /// The touch ended with nothing chosen.
        case rest
    }

    private(set) var state: State = .idle

    var hold: Hold? {
        if case .dragging(let hold) = state { return hold }
        return nil
    }

    /// Where the thumb is drawn while a finger is down. One on its way
    /// somewhere stops there, whether it was caught or touched elsewhere.
    var thumb: CGFloat? {
        switch state {
        case .idle: nil
        case .pressed(_, let thumb, _, _): thumb
        case .dragging(let hold): hold.thumb
        }
    }

    var isHoldingThumb: Bool {
        switch state {
        case .idle: false
        case .pressed(_, _, let isHolding, _): isHolding
        case .dragging: true
        }
    }

    /// How far the whole track gives to a push past what stopped the thumb.
    var lean: CGFloat { hold.map { AidenAgentSliderRail.lean($0.overshoot) } ?? 0 }

    mutating func handle(_ event: Event) -> [Effect] {
        switch (state, event) {
        case (.idle, .pressed(let finger, let thumb, let rail)):
            state = .pressed(at: finger, thumb: thumb, isHolding: abs(finger - thumb) <= Self.thumbReach, rail)
            return []
        case (.pressed(let finger, let thumb, let isHolding, let rail), .moved(let location)):
            let start = isHolding ? thumb : location
            var hold = Hold(
                rail: rail,
                grab: isHolding ? thumb - finger : 0,
                start: start,
                reach: start
            )
            hold.stretch = rail.stretches.firstIndex { $0.contains(hold.reach) }
            hold.stop = rail.nearest(to: hold.held, where: { rail.stops[$0] })
            let effects = Self.move(&hold, to: location)
            state = .dragging(hold)
            return effects.contains(.leapt) ? effects : [.leapt] + effects
        case (.dragging(var hold), .moved(let location)):
            let effects = Self.move(&hold, to: location)
            state = .dragging(hold)
            return effects
        case (.dragging(let hold), .released(let velocity)):
            state = .idle
            return [.land(Self.landing(hold, velocity: velocity), refused: hold.isStopped ? hold.refused : nil)]
        case (.pressed, .released), (.pressed, .lifted), (.pressed, .cancelled), (.dragging, .cancelled), (.dragging, .lifted):
            state = .idle
            return [.rest]
        // A touch the stops changed under stays down, and a second finger isn't followed.
        case (.idle, .moved), (.idle, .released), (.idle, .lifted), (.idle, .cancelled),
             (.pressed, .pressed), (.dragging, .pressed):
            return []
        }
    }

    private static func move(_ hold: inout Hold, to finger: CGFloat) -> [Effect] {
        let rail = hold.rail
        hold.reach = finger + hold.grab
        var effects: [Effect] = []

        let stretches = rail.stretches
        // Past a peg, the thumb goes to the furthest stretch the finger has reached.
        let next: Int? = if let current = hold.stretch {
            hold.reach > stretches[current].upperBound
                ? stretches.lastIndex { $0.lowerBound <= hold.reach }
                : stretches.firstIndex { $0.upperBound >= hold.reach }
        } else {
            stretches.firstIndex { $0.contains(hold.reach) }
        }
        if let next, next != hold.stretch {
            if hold.stretch != nil { effects.append(.leapt) }
            hold.stretch = next
            hold.stopped = nil
            hold.refused = nil
        }

        let stop = rail.nearest(to: hold.held, keeping: hold.stop) { index in
            rail.stops[index] && (hold.stretch == nil || hold.range.contains(rail.position(of: index)))
        }
        let passed = stop != hold.stop
        hold.stop = stop

        let overshoot = hold.overshoot
        if overshoot != 0 {
            let side: Side = overshoot > 0 ? .ahead : .back
            let edge = hold.held
            let refused = rail.nearest(to: hold.reach, keeping: hold.refused) { index in
                !rail.stops[index] && (side == .ahead ? rail.position(of: index) >= edge : rail.position(of: index) <= edge)
            }
            // Felt again only on reaching further, not on the way back.
            let isFurther = refused.map { refused in
                hold.refused.map { side == .ahead ? refused > $0 : refused < $0 } ?? true
            } ?? false
            if side != hold.stopped || isFurther { effects.append(.limit) }
            hold.stopped = side
            hold.refused = refused
        } else if let stopped = hold.stopped {
            let room = stopped == .ahead ? hold.range.upperBound - hold.reach : hold.reach - hold.range.lowerBound
            if room >= rearm {
                hold.stopped = nil
                hold.refused = nil
            }
        }
        // One moment, one feel: being stopped is the stronger.
        if passed, !effects.contains(.limit) { effects.append(.tick) }
        return effects
    }

    /// The stop a thumb let go at `velocity` comes to rest on. A slow one goes
    /// where it said it would; a flick carries on, but not through a peg.
    private static func landing(_ hold: Hold, velocity: CGFloat) -> Int? {
        guard abs(velocity) >= flick else { return hold.stop }
        let carried = min(max(hold.held + velocity * 0.1, hold.range.lowerBound), hold.range.upperBound)
        return hold.rail.nearest(to: carried, keeping: hold.stop) { index in
            hold.rail.stops[index] && (hold.stretch == nil || hold.range.contains(hold.rail.position(of: index)))
        }
    }

    /// A little past the thumb's edge still takes hold of it.
    private static let thumbReach = AidenAgentSliderRail.thumbSize / 2 + 8
    private static let rearm: CGFloat = 12
    private static let flick: CGFloat = 60
}
