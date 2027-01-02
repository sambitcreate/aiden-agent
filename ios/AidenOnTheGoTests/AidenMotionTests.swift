import SwiftUI
import XCTest
@testable import AidenOnTheGo

@MainActor
final class AidenMotionTests: XCTestCase {
    /// Under Reduce Motion a press, a choice and a settle don't move at all;
    /// content still changes with a short fade rather than a cut.
    func testReduceMotionStopsMovementAndKeepsOneShortFade() {
        for motion in AidenMotion.allCases {
            XCTAssertNotNil(motion.animation(reduceMotion: false), "\(motion)")
        }
        for motion in [AidenMotion.press, .choose, .settle, .level] {
            XCTAssertNil(motion.animation(reduceMotion: true), "\(motion) still moves")
        }
        for motion in [AidenMotion.change, .fade, .confirm] {
            XCTAssertEqual(motion.animation(reduceMotion: true), .easeOut(duration: 0.15), "\(motion)")
        }
    }

    /// A change follows the Reduce Motion the app resolved, whether the view
    /// names its curve or the change does: a choice glides to its place, or
    /// is there at once.
    func testANamedCurveFollowsReduceMotion() async throws {
        for byView in [true, false] {
            let moving = try await positionsDrawn(reduceMotion: false, byView: byView)
            let still = try await positionsDrawn(reduceMotion: true, byView: byView)
            let way = byView ? "aidenAnimation" : "withAidenMotion"
            XCTAssertGreaterThan(moving, 2, "\(way): the choice jumped")
            XCTAssertEqual(still, 1, "\(way): the choice moved under Reduce Motion")
        }
    }

    /// How many new values an animated number passes through on its way to 100.
    private func positionsDrawn(reduceMotion: Bool, byView: Bool) async throws -> Int {
        let probe = MotionProbe()
        let scene = try XCTUnwrap(UIApplication.shared.connectedScenes.compactMap { $0 as? UIWindowScene }.first, "no window scene")
        let window = UIWindow(windowScene: scene)
        window.rootViewController = UIHostingController(
            rootView: MotionProbeView(probe: probe, isAnimated: byView).environment(\.aidenReduceMotion, reduceMotion)
        )
        window.isHidden = false
        defer { window.isHidden = true }
        try await Task.sleep(for: .milliseconds(200))
        probe.seen = []
        if byView {
            probe.target = 100
        } else {
            withAidenMotion(.choose, reduceMotion: reduceMotion) { probe.target = 100 }
        }
        try await Task.sleep(for: .milliseconds(800))
        XCTAssertEqual(probe.seen.max() ?? 0, 100, accuracy: 1)
        return probe.seen.subtracting([0]).count
    }
}

@MainActor
@Observable
private final class MotionProbe {
    var target: CGFloat = 0
    @ObservationIgnored var seen: Set<CGFloat> = []
}

private struct MotionProbeView: View {
    let probe: MotionProbe
    let isAnimated: Bool

    var body: some View {
        let dot = Color.clear.modifier(MotionProbeEffect(position: probe.target) { probe.seen.insert($0) })
        if isAnimated {
            dot.aidenAnimation(.choose, value: probe.target)
        } else {
            dot
        }
    }
}

private struct MotionProbeEffect: ViewModifier, Animatable {
    var position: CGFloat
    let record: @MainActor (CGFloat) -> Void

    nonisolated var animatableData: CGFloat {
        get { position }
        set { position = newValue }
    }

    func body(content: Content) -> some View {
        record(position)
        return content.offset(x: position)
    }
}
