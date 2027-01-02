import SwiftUI
import XCTest
@testable import AidenOnTheGo

/// The Agent Slider's track: where stops sit, where a thumb can go, and one
/// finger from touch to landing. Distances below are worked out by hand.
final class AidenAgentSliderDragTests: XCTestCase {
    /// Five stops on a 444 pt track sit at 22, 122, 222, 322 and 422.
    private func rail(_ stops: [Bool] = [true, true, true, true, true], width: CGFloat = 444) -> AidenAgentSliderRail {
        AidenAgentSliderRail(stops: stops, width: width)
    }

    private func grabbed(_ rail: AidenAgentSliderRail, thumb stop: Int, at offset: CGFloat = 0) -> AidenAgentSliderDrag {
        var drag = AidenAgentSliderDrag()
        let thumb = rail.position(of: stop)
        XCTAssertEqual(drag.handle(.pressed(at: thumb + offset, thumb: thumb, rail)), [])
        return drag
    }

    // MARK: Rail

    func testStopsSpreadEvenlyFromEndToEnd() {
        for count in 2...7 {
            let rail = rail(Array(repeating: true, count: count))
            let places = (0..<count).map(rail.position(of:))
            XCTAssertEqual(places.first ?? 0, 22, accuracy: 0.001)
            XCTAssertEqual(places.last ?? 0, 422, accuracy: 0.001)
            for (a, b) in zip(places, places.dropFirst()) {
                XCTAssertEqual(b - a, 400 / CGFloat(count - 1), accuracy: 0.001)
            }
        }
    }

    func testAStretchEndsWhereTheThumbTouchesAStopThatCantRun() {
        XCTAssertEqual(rail().stretches, [22...422])
        // 24 pt is the thumb's radius and the dot's.
        XCTAssertEqual(rail([true, false, true, true, true]).stretches, [22...98, 146...422])
        XCTAssertEqual(rail([true, true, true, false, false]).stretches, [22...298])
        XCTAssertEqual(rail([false, false, true, false, true]).stretches, [146...298, 346...422])
        XCTAssertEqual(rail([false, false, false]).stretches, [])
        // Stops closer together than a thumb still leave each one a place to rest.
        let tight = rail([true, false, true, true, true, true, true], width: 284)
        XCTAssertEqual(tight.stretches, [22...42, 82...262])
    }

    func testTheThumbLeansTowardACloseStopAndNeverLagsTheFingerByMuch() {
        let rail = rail()
        XCTAssertEqual(rail.magnetized(222), 222)
        XCTAssertEqual(rail.magnetized(172), 172, "between stops it is the finger's")
        XCTAssertLessThan(rail.magnetized(227), 227)
        XCTAssertGreaterThan(rail.magnetized(217), 217)
        var last = -CGFloat.infinity
        for x in stride(from: CGFloat(22), through: 422, by: 0.25) {
            let drawn = rail.magnetized(x)
            XCTAssertGreaterThanOrEqual(drawn, last, "the thumb went backwards at \(x)")
            XCTAssertLessThanOrEqual(abs(drawn - x), 2.5)
            last = drawn
        }
        // A stop that can't run pulls nothing.
        XCTAssertEqual(self.rail([true, false, true, true, true]).magnetized(127), 127)
    }

    // MARK: Following

    func testTheThumbFollowsFromWhereItWasGrabbed() {
        var drag = grabbed(rail(), thumb: 1, at: 15)
        XCTAssertEqual(drag.thumb, 122, "touching it doesn't move it")
        XCTAssertEqual(drag.handle(.moved(to: 177)), [.leapt])
        XCTAssertEqual(drag.thumb, 162)
        XCTAssertEqual(drag.handle(.moved(to: 167)), [])
        XCTAssertEqual(drag.thumb, 152)
    }

    func testAFingerElsewhereBringsTheThumbToIt() {
        var drag = AidenAgentSliderDrag()
        _ = drag.handle(.pressed(at: 360, thumb: 22, rail()))
        XCTAssertEqual(drag.thumb, 22, "the thumb waits to see whether it is a tap")
        XCTAssertFalse(drag.isHoldingThumb)
        XCTAssertEqual(drag.handle(.moved(to: 350)), [.leapt])
        XCTAssertEqual(drag.thumb, 350)
        XCTAssertEqual(drag.hold?.stop, 3)
    }

    func testEachStopPassedTicksOnceAndAStillFingerOnAMidpointDoesnt() {
        var drag = grabbed(rail(), thumb: 1)
        _ = drag.handle(.moved(to: 140))
        XCTAssertEqual(drag.hold?.stop, 1)
        XCTAssertEqual(drag.handle(.moved(to: 173)), [], "only just past the midpoint")
        XCTAssertEqual(drag.handle(.moved(to: 180)), [.tick])
        XCTAssertEqual(drag.hold?.stop, 2)
        for jitter in [171, 173, 170, 174] as [CGFloat] {
            XCTAssertEqual(drag.handle(.moved(to: jitter)), [], "it flickered at \(jitter)")
        }
        XCTAssertEqual(drag.handle(.moved(to: 160)), [.tick])
        XCTAssertEqual(drag.hold?.stop, 1)
    }

    // MARK: Being stopped

    func testAnEndStopsTheThumbOnceUntilTheFingerComesBack() {
        var drag = grabbed(rail(), thumb: 3)
        XCTAssertEqual(drag.handle(.moved(to: 430)), [.leapt, .limit], "being stopped outweighs the tick")
        XCTAssertEqual(drag.thumb, 422)
        XCTAssertEqual(drag.hold?.stop, 4)
        XCTAssertNil(drag.hold?.refused, "an end has nothing to explain")
        XCTAssertGreaterThan(drag.lean, 0)
        XCTAssertEqual(drag.handle(.moved(to: 500)), [])
        XCTAssertLessThan(drag.lean, 6)
        XCTAssertEqual(drag.handle(.moved(to: 415)), [])
        XCTAssertEqual(drag.handle(.moved(to: 425)), [], "it hadn't clearly come back")
        XCTAssertEqual(drag.handle(.moved(to: 405)), [])
        XCTAssertEqual(drag.handle(.moved(to: 425)), [.limit])
    }

    func testAStopThatCantRunStopsTheThumbAndSaysWhich() {
        let rail = rail([true, true, true, false, false])
        var drag = grabbed(rail, thumb: 2)
        XCTAssertEqual(drag.handle(.moved(to: 290)), [.leapt])
        XCTAssertNil(drag.hold?.refused)
        XCTAssertEqual(drag.handle(.moved(to: 305)), [.limit])
        XCTAssertEqual(drag.thumb, 298, "it stands against the dot")
        XCTAssertEqual(drag.hold?.refused, 3)
        XCTAssertEqual(drag.hold?.stop, 2, "it still goes to the last stop that can run")
        // Reaching on for the one after says that one's reason.
        XCTAssertEqual(drag.handle(.moved(to: 400)), [.limit])
        XCTAssertEqual(drag.hold?.refused, 4)
        XCTAssertEqual(drag.thumb, 298)
        // Coming back over the first one says it again, but nothing is hit on the way out.
        XCTAssertEqual(drag.handle(.moved(to: 340)), [])
        XCTAssertEqual(drag.hold?.refused, 3)
        XCTAssertEqual(drag.handle(.moved(to: 400)), [.limit])
        XCTAssertEqual(drag.handle(.released(velocity: 900)), [.land(2, refused: 4)])
        XCTAssertEqual(drag.state, .idle)
    }

    /// Otherwise the stops beyond it could never be dragged to.
    func testAFingerWellPastAStopThatCantRunTakesTheThumbAcross() {
        var drag = grabbed(rail([true, false, true, true, true]), thumb: 0)
        XCTAssertEqual(drag.handle(.moved(to: 110)), [.leapt, .limit])
        XCTAssertEqual(drag.thumb, 98)
        XCTAssertEqual(drag.hold?.refused, 1)
        XCTAssertEqual(drag.handle(.moved(to: 140)), [])
        XCTAssertEqual(drag.thumb, 98)
        XCTAssertEqual(drag.handle(.moved(to: 150)), [.leapt, .tick])
        XCTAssertEqual(drag.thumb, 150)
        XCTAssertNil(drag.hold?.refused)
        XCTAssertEqual(drag.hold?.stop, 2)
        // And the same the other way.
        XCTAssertEqual(drag.handle(.moved(to: 130)), [.limit])
        XCTAssertEqual(drag.thumb, 146)
        XCTAssertEqual(drag.handle(.moved(to: 90)), [.leapt, .tick])
        XCTAssertEqual(drag.thumb, 90)
    }

    func testAFingerThatCrossesAWholeStretchAtOnceStillStopsInIt() {
        var drag = grabbed(rail([true, false, true, false, true]), thumb: 0)
        XCTAssertEqual(drag.handle(.moved(to: 310)), [.leapt, .limit])
        XCTAssertEqual(drag.thumb, 298)
        XCTAssertEqual(drag.hold?.stop, 2)
        XCTAssertEqual(drag.hold?.refused, 3)
    }

    func testWithNothingThatCanRunTheThumbStaysAndEachStopSaysWhy() {
        var drag = grabbed(rail([false, false, false]), thumb: 1)
        XCTAssertEqual(drag.handle(.moved(to: 240)), [.leapt, .limit])
        XCTAssertEqual(drag.thumb, 222)
        XCTAssertEqual(drag.hold?.refused, 1)
        XCTAssertEqual(drag.handle(.moved(to: 400)), [.limit])
        XCTAssertEqual(drag.hold?.refused, 2)
        XCTAssertEqual(drag.handle(.released(velocity: 0)), [.land(nil, refused: 2)])
    }

    /// The chat can be on a stop this phone can no longer run.
    func testAThumbParkedOnAStopThatCantRunCanLeaveIt() {
        var drag = grabbed(rail([true, false, true, true, true]), thumb: 1)
        XCTAssertEqual(drag.handle(.moved(to: 135)), [.leapt, .tick])
        XCTAssertEqual(drag.thumb, 135)
        _ = drag.handle(.moved(to: 200))
        XCTAssertEqual(drag.hold?.stop, 2)
        XCTAssertEqual(drag.handle(.released(velocity: 0)), [.land(2, refused: nil)])
    }

    // MARK: Letting go

    func testASlowReleaseGoesWhereItSaidAndAFlickCarriesOn() {
        for (velocity, landing) in [(0, 2), (59, 2), (-400, 1), (1_300, 3), (9_000, 4)] as [(CGFloat, Int)] {
            var drag = grabbed(rail(), thumb: 1)
            _ = drag.handle(.moved(to: 190))
            XCTAssertEqual(drag.hold?.stop, 2)
            XCTAssertEqual(drag.handle(.released(velocity: velocity)), [.land(landing, refused: nil)], "at \(velocity)")
            XCTAssertNil(drag.thumb)
        }
    }

    func testAFlickDoesntCarryThroughAStopThatCantRun() {
        var drag = grabbed(rail([true, true, false, true, true]), thumb: 0)
        _ = drag.handle(.moved(to: 60))
        XCTAssertEqual(drag.handle(.released(velocity: 9_000)), [.land(1, refused: nil)])
    }

    // MARK: Every event in every state

    func testATouchThatEndsAnyOtherWayChoosesNothing() {
        for end in [AidenAgentSliderDrag.Event.lifted, .cancelled, .released(velocity: 800)] {
            var drag = grabbed(rail(), thumb: 1)
            XCTAssertEqual(drag.handle(end), [.rest])
            XCTAssertEqual(drag.state, .idle)
        }
        for end in [AidenAgentSliderDrag.Event.lifted, .cancelled] {
            var drag = grabbed(rail(), thumb: 1)
            _ = drag.handle(.moved(to: 300))
            XCTAssertEqual(drag.handle(end), [.rest])
            XCTAssertEqual(drag.state, .idle)
        }
    }

    func testAFingerLeftDownAfterTheDragWasCalledOffDoesNothing() {
        var drag = AidenAgentSliderDrag()
        for event in [AidenAgentSliderDrag.Event.moved(to: 300), .released(velocity: 800), .lifted, .cancelled] {
            XCTAssertEqual(drag.handle(event), [])
            XCTAssertEqual(drag.state, .idle)
        }
    }

    func testASecondFingerIsntFollowed() {
        var drag = grabbed(rail(), thumb: 1)
        let pressed = drag.state
        XCTAssertEqual(drag.handle(.pressed(at: 400, thumb: 122, rail())), [])
        XCTAssertEqual(drag.state, pressed)
        _ = drag.handle(.moved(to: 160))
        let dragging = drag.state
        XCTAssertEqual(drag.handle(.pressed(at: 400, thumb: 122, rail())), [])
        XCTAssertEqual(drag.state, dragging)
    }
}

/// The thumb as drawn, frame by frame, in a real window.
@MainActor
final class AidenAgentSliderThumbMotionTests: XCTestCase {
    @MainActor
    @Observable
    final class Thumb {
        var x: CGFloat = 126
        var leap = AidenAgentSliderLeap()
        var limits: ClosedRange<CGFloat>?
        @ObservationIgnored let drawn = AidenAgentSliderDrawnThumb()
        @ObservationIgnored let glide = AidenAgentSliderGlide()
    }

    private struct Host: View {
        let thumb: Thumb
        var body: some View {
            Circle().frame(width: 44, height: 44).aidenAgentSliderPlace(
                x: thumb.x, limits: thumb.limits, leap: thumb.leap,
                drawn: thumb.drawn, glide: thumb.glide, reduceMotion: false
            )
        }
    }

    private func show() async throws -> Thumb {
        let thumb = Thumb()
        let scene = try XCTUnwrap(UIApplication.shared.connectedScenes.compactMap { $0 as? UIWindowScene }.first)
        let window = UIWindow(windowScene: scene)
        window.rootViewController = UIHostingController(rootView: Host(thumb: thumb))
        window.makeKeyAndVisible()
        addTeardownBlock { @MainActor in window.isHidden = true }
        try await wait { thumb.drawn.x == 126 }
        return thumb
    }

    private func wait(_ condition: () -> Bool) async throws {
        let deadline = ContinuousClock.now + .seconds(10)
        while !condition() {
            guard ContinuousClock.now < deadline else { return XCTFail("the thumb never got there") }
            try await Task.sleep(for: .milliseconds(4))
        }
    }

    /// The finger has moved 25 pt by the time it is known to drag.
    func testTheThumbClosesOnTheFingerRatherThanJumpingToIt() async throws {
        let thumb = try await show()
        thumb.leap.start(from: 126, to: 151, remaining: thumb.drawn.remaining)
        thumb.x = 151
        var between = false
        try await wait {
            let x = thumb.drawn.x ?? 0
            if x > 128, x < 149 { between = true }
            return between
        }
        // The finger carries on, and the thumb still gets to it.
        thumb.x = 160
        try await wait { abs((thumb.drawn.x ?? 0) - 160) < 0.5 }
    }

    /// Caught part way, it stays where it was caught, and a finger that came
    /// down elsewhere then brings it over from there.
    func testAGlidingThumbStopsUnderTheFinger() async throws {
        let thumb = try await show()
        withAnimation(AidenMotion.settle.animation(reduceMotion: false)) { thumb.x = 350 }
        try await wait { (thumb.drawn.x ?? 0) > 160 }
        let caught = try XCTUnwrap(thumb.drawn.x)
        XCTAssertLessThan(caught, 340, "it had already landed")
        halt(thumb, at: caught)
        try await holdsStill(thumb, at: caught)

        thumb.leap.start(from: caught, to: 60, remaining: thumb.drawn.remaining)
        thumb.x = 60
        var seen: [CGFloat] = []
        try await wait {
            seen.append(thumb.drawn.x ?? 0)
            return abs((seen.last ?? 0) - 60) < 0.5 && thumb.drawn.remaining == 0
        }
        XCTAssertLessThanOrEqual(seen.max() ?? 0, caught + 1, "the glide carried on")
        XCTAssertGreaterThan(seen.min() ?? 0, 40)
    }

    func testAThumbCaughtWhileItClosesOnAFingerStopsToo() async throws {
        let thumb = try await show()
        thumb.leap.start(from: 126, to: 300, remaining: thumb.drawn.remaining)
        thumb.x = 300
        try await wait { (thumb.drawn.x ?? 0) > 150 && thumb.drawn.remaining > 0 }
        let caught = try XCTUnwrap(thumb.drawn.x)
        XCTAssertLessThan(caught, 290, "it had already closed")
        halt(thumb, at: caught)
        try await holdsStill(thumb, at: caught)
    }

    /// The spring starts at the finger's speed, which would carry the thumb
    /// off the end of its track.
    func testAFlungThumbKeepsItsSpeedAndGivesALittleAtTheEnd() async throws {
        let thumb = try await show()
        thumb.x = 340
        try await wait { thumb.drawn.x == 340 }
        thumb.limits = 22...350
        var settled = false
        let spring = AidenMotion.settle(from: 340, to: 350, velocity: 1_600, reduceMotion: false)
        thumb.glide.run(reduceMotion: false, haptics: nil, spring: spring) { thumb.x = 350 } landed: { settled = true }
        var furthest: CGFloat = 0
        try await wait {
            furthest = max(furthest, thumb.drawn.x ?? 0)
            return settled && abs((thumb.drawn.x ?? 0) - 350) < 0.5
        }
        XCTAssertGreaterThan(furthest, 352, "it lost the finger's speed")
        XCTAssertLessThan(furthest, 356)
    }

    private final class Felt: AidenHapticEmitting {
        var times: [ContinuousClock.Instant] = []
        func activate(scope: UUID) {}
        func deactivate(scope: UUID) {}
        func emit(_ event: AidenHapticEvent, scope: UUID?, dedupeKey: String?) {
            XCTAssertEqual(event, .soft)
            times.append(.now)
        }
    }

    /// The spring closes the last point long after the thumb looks still.
    func testALandingIsFeltOnceAsTheThumbArrivesAndNotWhenItIsCaught() async throws {
        let thumb = try await show()
        let felt = Felt()
        for target in [127, 300] as [CGFloat] {
            felt.times = []
            var settled: ContinuousClock.Instant?
            thumb.glide.run(reduceMotion: false, haptics: felt) { thumb.x = target } landed: { settled = .now }
            XCTAssertEqual(felt.times.count, 0)
            try await wait { !felt.times.isEmpty }
            XCTAssertEqual(thumb.drawn.x ?? 0, target, accuracy: 3)
            try await wait { settled != nil }
            XCTAssertEqual(felt.times.count, 1)
            if target == 127 {
                let early = try XCTUnwrap(settled) - XCTUnwrap(felt.times.first)
                XCTAssertGreaterThan(early, .milliseconds(150), "it was there already, and the landing came late")
            }
        }

        felt.times = []
        thumb.glide.run(reduceMotion: false, haptics: felt) { thumb.x = 126 }
        try await wait { (thumb.drawn.x ?? 300) < 290 }
        thumb.glide.interrupt()
        try await Task.sleep(for: .milliseconds(700))
        XCTAssertEqual(felt.times.count, 0, "a caught thumb landed")
    }

    private func halt(_ thumb: Thumb, at x: CGFloat) {
        withAnimation(.aidenAgentSliderHalt) {
            thumb.x = x
            thumb.leap.settle()
        }
    }

    private func holdsStill(_ thumb: Thumb, at x: CGFloat, line: UInt = #line) async throws {
        for _ in 0..<40 {
            // A frame may go by before the halt is drawn.
            try await Task.sleep(for: .milliseconds(5))
            XCTAssertEqual(try XCTUnwrap(thumb.drawn.x), x, accuracy: 12, line: line)
        }
        XCTAssertEqual(try XCTUnwrap(thumb.drawn.x), x, accuracy: 0.5, line: line)
    }
}
