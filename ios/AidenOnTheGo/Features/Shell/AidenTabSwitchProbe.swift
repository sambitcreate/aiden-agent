import Foundation
import os
import QuartzCore

/// Times a dock tab switch, from the tap to the frame that shows the new tab,
/// as an `os_signpost` interval (Instruments, `XCTOSSignpostMetric`).
///
/// `TabSwitch` runs from the tap to the first display frame after the main
/// thread has committed the switch: the wait a person feels before anything
/// moves. With `-AidenTabSwitchProbe YES` it also watches the frames of the
/// following `watchWindow` and reports the longest gap between two of them and
/// how many arrived late, which is what a dropped frame in the transition
/// looks like.
@MainActor
final class AidenTabSwitchProbe: NSObject {
    static let shared = AidenTabSwitchProbe()

    static let subsystem = "sbtbiswas.AidenOnTheGo"
    static let category = "TabSwitch"
    static let intervalName: StaticString = "TabSwitch"
    /// The signpost event that carries a switch's measurements. Logging
    /// stays in `AidenDiagnostics`, so the numbers ride on the signpost.
    static let measurementName: StaticString = "TabSwitchMeasured"
    /// How long the frames after a switch are watched for late ones.
    static let watchWindow: CFTimeInterval = 0.7

    private let signposter = OSSignposter(
        subsystem: AidenTabSwitchProbe.subsystem, category: AidenTabSwitchProbe.category)
    private let watchesFrames = UserDefaults.standard.bool(forKey: "AidenTabSwitchProbe")

    private struct Run {
        let tab: String
        let start: CFTimeInterval
        let state: OSSignpostIntervalState
        var committed: CFTimeInterval?
        var firstFrame: CFTimeInterval?
        var lastFrame: CFTimeInterval?
        var longestGap: CFTimeInterval = 0
        var lateFrames = 0
        var frames = 0
    }

    private var run: Run?
    private var link: CADisplayLink?
    private var observer: CFRunLoopObserver?

    /// Call on the tap, before the selection changes.
    func began(to tab: String) {
        finish()
        let state = signposter.beginInterval(Self.intervalName, id: signposter.makeSignpostID())
        run = Run(tab: tab, start: CACurrentMediaTime(), state: state)

        // After Core Animation's own commit observer (order 2 000 000), so
        // this fires once the switch has been drawn and handed over.
        let observer = CFRunLoopObserverCreateWithHandler(
            nil, CFRunLoopActivity.beforeWaiting.rawValue, false, 3_000_000
        ) { _, _ in
            MainActor.assumeIsolated { AidenTabSwitchProbe.shared.committed() }
        }
        CFRunLoopAddObserver(CFRunLoopGetMain(), observer, .commonModes)
        self.observer = observer

        let link = CADisplayLink(target: self, selector: #selector(frame(_:)))
        link.add(to: .main, forMode: .common)
        self.link = link
    }

    private func committed() {
        observer = nil
        guard run != nil, run?.committed == nil else { return }
        run?.committed = CACurrentMediaTime()
    }

    @objc private func frame(_ link: CADisplayLink) {
        guard var run else { return finish() }
        let now = CACurrentMediaTime()
        guard let committed = run.committed else {
            // A frame before the commit: the switch hasn't been drawn yet.
            run.lastFrame = now
            self.run = run
            return
        }
        if run.firstFrame == nil {
            run.firstFrame = now
            signposter.endInterval(Self.intervalName, run.state)
            run.longestGap = now - run.start
            self.run = run
            if !watchesFrames {
                signposter.emitEvent(
                    Self.measurementName,
                    "tab=\(run.tab, privacy: .public) commit_ms=\((committed - run.start) * 1000, format: .fixed(precision: 1)) first_frame_ms=\((now - run.start) * 1000, format: .fixed(precision: 1))"
                )
                return finish()
            }
        } else if let last = run.lastFrame {
            let gap = now - last
            let expected = link.targetTimestamp - link.timestamp
            run.longestGap = max(run.longestGap, gap)
            if gap > expected * 1.5 { run.lateFrames += 1 }
        }
        run.frames += 1
        run.lastFrame = now
        self.run = run
        guard now - run.start >= Self.watchWindow, let first = run.firstFrame else { return }
        signposter.emitEvent(
            Self.measurementName,
            "tab=\(run.tab, privacy: .public) commit_ms=\((committed - run.start) * 1000, format: .fixed(precision: 1)) first_frame_ms=\((first - run.start) * 1000, format: .fixed(precision: 1)) longest_gap_ms=\(run.longestGap * 1000, format: .fixed(precision: 1)) late_frames=\(run.lateFrames) frames=\(run.frames)"
        )
        finish()
    }

    private func finish() {
        link?.invalidate()
        link = nil
        if let observer { CFRunLoopRemoveObserver(CFRunLoopGetMain(), observer, .commonModes) }
        observer = nil
        if let run, run.firstFrame == nil { signposter.endInterval(Self.intervalName, run.state) }
        run = nil
    }
}
