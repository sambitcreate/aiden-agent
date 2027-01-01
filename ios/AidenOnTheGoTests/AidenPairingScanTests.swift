import AVFoundation
import SwiftUI
import XCTest
@testable import AidenOnTheGo

/// Codes made for these tests. They pair with nothing.
private enum Code {
    static let now = Date(timeIntervalSince1970: 1_800_000_000)

    static func aiden(
        _ instanceId: String = "studio",
        host: String = "studio.local:7842",
        expiresIn seconds: TimeInterval = 120,
        version: String = "aiden-pairing-v1",
        key: String? = nil
    ) -> String {
        let blank = String(repeating: "A", count: 43)
        let expiry = ISO8601DateFormatter().string(from: now.addingTimeInterval(seconds))
        return """
        {"kind":"\(version)","bootstrap":{"protocolVersion":1,"instanceId":"\(instanceId)",\
        "endpoint":"https://\(host)/api/aiden/v1","serverSpkiSha256":"\(key ?? "sha256/\(blank)=")",\
        "secret":"\(blank)","expiresAt":"\(expiry)"},"trust":{"mode":"system"}}
        """
    }

    static let poster = "https://example.com/menu"
}

final class AidenScannedCodeTests: XCTestCase {
    private func payload(_ value: String) throws -> AidenRemotePairing.PairingPayload {
        guard case .pairing(let payload) = AidenScannedCode.classify(value, now: Code.now) else {
            throw XCTSkip("Not a pairing code")
        }
        return payload
    }

    func testOnlyAWorkingAidenCodeIsTried() {
        XCTAssertEqual(AidenScannedCode.classify(Code.poster, now: Code.now), .notAiden)
        XCTAssertEqual(AidenScannedCode.classify("", now: Code.now), .notAiden)
        XCTAssertEqual(AidenScannedCode.classify(Code.aiden(expiresIn: -1), now: Code.now), .expired)
        XCTAssertEqual(AidenScannedCode.classify(Code.aiden(version: "aiden-pairing-v9"), now: Code.now), .unusable)
        XCTAssertEqual(AidenScannedCode.classify(String(Code.aiden().dropLast(20)), now: Code.now), .unusable)
        guard case .pairing = AidenScannedCode.classify(Code.aiden(), now: Code.now) else {
            return XCTFail("A fresh code must be tried")
        }
    }

    /// A computer on the network can claim any identity, so its name is used
    /// only for the address it is really at.
    func testTheNameComesFromAComputerThatIsReallyTheOne() throws {
        let code = try payload(Code.aiden("studio", host: "studio.local:7842"))
        let nearby = AidenDiscoveredAgent(id: "studio", name: "Studio Mac", endpoint: "https://Studio.local:7842/api/aiden/v1")
        let impostor = AidenDiscoveredAgent(id: "studio", name: "Your Bank", endpoint: "https://other.local:7842/api/aiden/v1")

        XCTAssertEqual(AidenScannedCode.connectingName(for: code, paired: [], nearby: [impostor, nearby]), "Studio Mac")
        XCTAssertEqual(AidenScannedCode.connectingName(for: code, paired: [], nearby: [impostor]), "studio.local:7842")
        #if DEBUG
        let paired = AidenDemoHosts.installation(instanceId: "studio", name: "Front Room")
        let itsOwn = try payload(Code.aiden("studio", host: "new.local:7842", key: paired.serverSpkiSha256))
        let claimed = try payload(Code.aiden("studio", host: "new.local:7842", key: "sha256/\(String(repeating: "B", count: 42))A="))
        XCTAssertEqual(
            AidenScannedCode.connectingName(for: claimed, paired: [paired], nearby: []),
            "new.local:7842",
            "a code can claim the identity, but not the key"
        )
        XCTAssertEqual(AidenScannedCode.connectingName(for: itsOwn, paired: [paired], nearby: []), "Front Room")
        #endif
    }
}

final class AidenScanReaderTests: XCTestCase {
    private func at(_ seconds: TimeInterval) -> Date { Code.now.addingTimeInterval(seconds) }

    func testAPairingCodeIsReadWhateverElseIsInView() {
        var reader = AidenScanReader()
        XCTAssertEqual(reader.saw([Code.poster, Code.aiden()], at: at(0))?.value, Code.aiden())
        XCTAssertNil(reader.notice)
    }

    func testAPosterIsMentionedOnlyOnceItStaysInView() {
        var reader = AidenScanReader()
        XCTAssertNil(reader.saw([Code.poster], at: at(0)))
        XCTAssertNil(reader.notice, "the camera may only be passing over it")
        _ = reader.saw([Code.poster], at: at(0.9))
        XCTAssertEqual(reader.notice, .notAiden)

        reader.settle(at: at(2))
        XCTAssertEqual(reader.notice, .notAiden, "it was in view a moment ago")
        reader.settle(at: at(3))
        XCTAssertNil(reader.notice)
    }

    func testAnExpiredAidenCodeIsMentionedAtOnce() {
        var reader = AidenScanReader()
        XCTAssertNil(reader.saw([Code.aiden(expiresIn: -1), Code.poster], at: at(0)))
        XCTAssertEqual(reader.notice, .expired)
        XCTAssertNotNil(reader.saw([Code.aiden("laptop")], at: at(0.2)))
        XCTAssertNil(reader.notice)
    }

    func testACodeThatFailedIsPassedOverUntilItHasBeenOutOfSight() {
        var reader = AidenScanReader()
        reader.block(Code.aiden(), at: at(0))
        for step in 1...20 {
            XCTAssertNil(reader.saw([Code.aiden()], at: at(Double(step) * 0.5)), "it never left the picture")
        }
        XCTAssertNotNil(reader.saw([Code.aiden(), Code.aiden("laptop")], at: at(10.2)), "another code is read at once")
        XCTAssertNotNil(reader.saw([Code.aiden()], at: at(12)), "looked away and back")
    }
}

final class AidenScanPhaseTests: XCTestCase {
    private let scanned = AidenPairingAttemptMachine.Attempt(id: 1, submission: .payload("code"), isScan: true)
    private let typed = AidenPairingAttemptMachine.Attempt(id: 1, submission: .payload("code"), isScan: false)

    private func phase(
        _ attempt: AidenPairingAttemptMachine.State,
        camera: AidenPairingCamera = .scanning,
        notice: AidenScannedCode? = nil
    ) -> AidenScanPhase {
        .resolve(attempt: attempt, camera: camera, notice: notice, name: "Studio Mac")
    }

    func testTheScreenFollowsAScanFromTheCodeToTheComputer() {
        XCTAssertEqual(phase(.entering(nil)), .looking(AidenScanPhase.pointAtCode))
        XCTAssertEqual(phase(.entering(nil), notice: .expired), .looking(AidenScannedCode.expired.refusal ?? ""))
        XCTAssertEqual(phase(.attempting(scanned), notice: .expired), .connecting(name: "Studio Mac"))
        XCTAssertEqual(phase(.stopping(scanned)), .looking(AidenScanPhase.pointAtCode))
        XCTAssertEqual(phase(.succeeded(scanned)), .connected(name: "Studio Mac"))
        XCTAssertEqual(phase(.failed("No answer", scanned)), .failed(name: "Studio Mac", reason: "No answer"))

        XCTAssertTrue(phase(.attempting(scanned)).holdsCode)
        XCTAssertTrue(phase(.succeeded(scanned)).holdsCode)
        XCTAssertFalse(phase(.failed("No answer", scanned)).holdsCode, "the camera looks again")
    }

    func testWhatHappensToTheTypedCodeIsNotSaidHere() {
        for state in [AidenPairingAttemptMachine.State.attempting(typed), .failed("No answer", typed), .entering(.missingCode)] {
            XCTAssertEqual(phase(state), .looking(AidenScanPhase.pointAtCode))
        }
    }

    func testACameraTheSystemTookAwaySaysWhyAndOnlyAMissingOneLeadsToTyping() {
        for pause in [AidenPairingCamera.Pause.inUseElsewhere, .besideAnotherApp, .tooHot] {
            XCTAssertEqual(phase(.entering(nil), camera: .paused(pause)), .looking(pause.line))
            XCTAssertNil(AidenPairingCamera.paused(pause).notice)
        }
        for camera in [AidenPairingCamera.asking, .starting, .scanning] { XCTAssertNil(camera.notice) }
        for camera in [AidenPairingCamera.restricted, .unavailable, .failed] {
            XCTAssertEqual(camera.notice?.offersSettings, false)
        }
        XCTAssertEqual(AidenPairingCamera.denied.notice?.offersSettings, true)
    }
}

final class AidenScanGeometryTests: XCTestCase {
    private let square = [CGPoint(x: 0, y: 0), CGPoint(x: 100, y: 0), CGPoint(x: 100, y: 100), CGPoint(x: 0, y: 100)]

    /// The camera starts from the code's own corner, which is anywhere when the
    /// phone or the code is turned, and runs the other way when mirrored.
    func testTheFrameTakesTheShortWayOntoATurnedOrMirroredCode() throws {
        let upright = try XCTUnwrap(AidenScanQuad(corners: square))
        for turn in 0..<4 {
            let turned = Array(square[turn...] + square[..<turn])
            XCTAssertEqual(AidenScanQuad(corners: turned), upright)
            XCTAssertEqual(AidenScanQuad(corners: turned.reversed()), upright)
        }
        XCTAssertEqual(upright.topLeft, CGPoint(x: 0, y: 0))
        XCTAssertEqual(upright.bottomRight, CGPoint(x: 100, y: 100))
        XCTAssertNil(AidenScanQuad(corners: Array(square.prefix(3))))
    }

    func testTheFrameStaysClearOfTheCodeAndBigEnoughForItsCheck() {
        let code = AidenScanQuad(CGRect(x: 100, y: 200, width: 100, height: 100))
        XCTAssertEqual(code.around().side, 112, accuracy: 0.01)
        XCTAssertEqual(code.around().center.x, 150, accuracy: 0.01)
        let far = AidenScanQuad(CGRect(x: 10, y: 10, width: 12, height: 12))
        XCTAssertEqual(far.around().side, 72, accuracy: 0.01)
    }

    private func layout(_ size: CGSize, controls: CGFloat, isCompactHeight: Bool = false, insets: EdgeInsets = .init(top: 106, leading: 0, bottom: 34, trailing: 0)) -> AidenScanLayout {
        AidenScanLayout(size: size, insets: insets, controlsHeight: controls, isCompactHeight: isCompactHeight)
    }

    func testTheFrameNeverMeetsTheBarOrTheWords() {
        let sizes = [CGSize(width: 320, height: 568), CGSize(width: 402, height: 874), CGSize(width: 820, height: 1180), CGSize(width: 1180, height: 820)]
        for size in sizes {
            for controls in [120, 220, size.height * 0.5] as [CGFloat] {
                let layout = layout(size, controls: controls)
                XCTAssertGreaterThanOrEqual(layout.frame.minY, 106, "\(size) \(controls)")
                XCTAssertLessThanOrEqual(layout.frame.maxY, size.height - 34 - controls, "\(size) \(controls)")
                XCTAssertEqual(layout.frame.midX, size.width / 2, accuracy: 0.5)
            }
        }
    }

    func testOnItsSideThePhonePutsTheWordsBesideTheFrame() {
        let insets = EdgeInsets(top: 44, leading: 59, bottom: 21, trailing: 59)
        let layout = layout(CGSize(width: 874, height: 402), controls: 300, isCompactHeight: true, insets: insets)
        XCTAssertLessThanOrEqual(layout.frame.maxX, 874 - 59 - layout.sideWidth)
        XCTAssertGreaterThanOrEqual(layout.frame.minY, 44)
        XCTAssertLessThanOrEqual(layout.frame.maxY, 402 - 21)
        XCTAssertGreaterThan(layout.frame.width, 200)
    }

    func testWordsThatGrowLeaveTheFrameWhereItWasWhileThereIsRoom() {
        let size = CGSize(width: 402, height: 874)
        XCTAssertEqual(layout(size, controls: 150).frame, layout(size, controls: 230).frame)
    }
}

@MainActor
final class AidenScanModelTests: XCTestCase {
    private func sighting(_ value: String, x: CGFloat) -> AidenScanSighting {
        AidenScanSighting(value: value, quad: AidenScanQuad(CGRect(x: x - 50, y: 250, width: 100, height: 100)))
    }

    func testOfTwoCodesTheOneInTheFrameIsMeant() {
        let model = AidenScanModel()
        let read = model.saw(
            [sighting(Code.aiden("far"), x: 380), sighting(Code.aiden("near"), x: 210)],
            near: CGPoint(x: 200, y: 300),
            at: Code.now
        )
        XCTAssertEqual(read, Code.aiden("near"))
        XCTAssertEqual(model.quad?.center.x, 210)
        XCTAssertEqual(model.payload?.bootstrap.instanceId, "near")
    }

    func testTheCodeStaysKnownWhileTheCameraLooksAgain() {
        let model = AidenScanModel()
        let target = CGPoint(x: 200, y: 300)
        _ = model.saw([sighting(Code.aiden(), x: 200)], near: target, at: Code.now)
        // The picture can come back just before the screen looks again.
        XCTAssertNil(model.saw([sighting(Code.aiden(), x: 200)], near: target, at: Code.now.addingTimeInterval(4.9)))
        // The attempt took a while, and the code never left the picture.
        model.lookAgain(at: Code.now.addingTimeInterval(5))
        XCTAssertNil(model.saw([sighting(Code.aiden(), x: 200)], near: target, at: Code.now.addingTimeInterval(5.1)))
        XCTAssertEqual(model.payload?.bootstrap.instanceId, "studio", "the failure still has a name")
    }
}

@MainActor
final class AidenScanRetryTests: XCTestCase {
    /// The phone has often moved by then, or is pointed elsewhere.
    func testACodeTriedAgainIsFramedWhereItIsNow() {
        let model = AidenScanModel()
        let target = CGPoint(x: 200, y: 300)
        func see(x: CGFloat, at seconds: TimeInterval) {
            let quad = AidenScanQuad(CGRect(x: x - 50, y: 250, width: 100, height: 100))
            _ = model.saw([AidenScanSighting(value: Code.aiden(), quad: quad)], near: target, at: Code.now.addingTimeInterval(seconds))
        }
        see(x: 200, at: 0)
        model.lookAgain(at: Code.now.addingTimeInterval(1))
        see(x: 90, at: 1.2)
        model.hold(at: Code.now.addingTimeInterval(1.3))
        XCTAssertEqual(model.quad?.center.x, 90)

        model.lookAgain(at: Code.now.addingTimeInterval(2))
        model.hold(at: Code.now.addingTimeInterval(5))
        XCTAssertNil(model.quad, "nothing to close onto")
        XCTAssertEqual(model.payload?.bootstrap.instanceId, "studio")
    }
}

// MARK: - The camera

/// A camera that is only a record of what it was told, on the session queue.
private final class FakeScanCamera: AidenScanHardware, @unchecked Sendable {
    let session = AVCaptureSession()
    let works: Bool
    private(set) var log: [String] = []

    init(works: Bool = true) { self.works = works }

    func setUp(reportingTo delegate: AVCaptureMetadataOutputObjectsDelegate) -> AidenScanDevice? {
        log.append("setUp")
        return works ? AidenScanDevice(device: nil) : nil
    }
    func run() { log.append("run") }
    func stop() { log.append("stop") }
}

@MainActor
final class AidenPairingScannerTests: XCTestCase {
    private let bounds = CGRect(x: 0, y: 0, width: 300, height: 600)
    /// Its own, because the Simulator reports errors of its own for a session
    /// with no camera in it.
    private let notifications = NotificationCenter()
    private var codes: [[String]] = []
    private var cameras: [AidenPairingCamera] = []

    private func scanner(_ camera: FakeScanCamera) -> AidenPairingScanner {
        AidenPairingScanner(
            hardware: camera,
            notifications: notifications,
            onSightings: { [unowned self] in codes.append($0.map(\.value)) },
            onCamera: { [unowned self] in cameras.append($0) }
        )
    }

    private func sighting(_ value: String, at center: CGPoint = CGPoint(x: 150, y: 300)) -> AidenScanSighting {
        AidenScanSighting(value: value, quad: AidenScanQuad(CGRect(x: center.x - 20, y: center.y - 20, width: 40, height: 40)))
    }

    /// Lets the session queue, then what it told the main queue, run.
    private func drain(_ scanner: AidenPairingScanner) async {
        await withCheckedContinuation { done in scanner.queue.async { done.resume() } }
        await withCheckedContinuation { done in DispatchQueue.main.async { done.resume() } }
    }

    func testTheCameraRunsOnceAndSaysSo() async {
        let camera = FakeScanCamera()
        let scanner = scanner(camera)
        let view = AidenScanPreviewUIView()
        scanner.start(in: view)
        scanner.start(in: view)
        await drain(scanner)

        XCTAssertEqual(camera.log, ["setUp", "run"])
        XCTAssertEqual(scanner.sessionState, .running)
        XCTAssertEqual(cameras, [.scanning])
    }

    func testAPageClosedBeforeTheCameraIsSetUpNeverTurnsItOn() async {
        let camera = FakeScanCamera()
        let scanner = scanner(camera)
        scanner.queue.suspend()
        scanner.stop()
        scanner.start(in: AidenScanPreviewUIView())
        scanner.queue.resume()
        await drain(scanner)

        XCTAssertEqual(camera.log, ["stop"])
        XCTAssertEqual(scanner.sessionState, .stopped)
        XCTAssertEqual(cameras, [])
    }

    func testACameraThatCannotStartSaysSoUnlessThePageHasGone() async {
        let open = scanner(FakeScanCamera(works: false))
        open.start(in: AidenScanPreviewUIView())
        await drain(open)
        XCTAssertEqual(cameras, [.failed])

        let closed = scanner(FakeScanCamera(works: false))
        closed.start(in: AidenScanPreviewUIView())
        closed.stop()
        await drain(closed)
        XCTAssertEqual(cameras, [.failed])
    }

    func testAHeldPictureReadsNothingAndLettingGoReadsAgain() {
        let scanner = scanner(FakeScanCamera())
        scanner.saw([sighting("code")], in: bounds)
        scanner.hold(true)
        scanner.saw([sighting("code")], in: bounds)
        XCTAssertEqual(codes, [["code"]])
        scanner.hold(false)
        scanner.saw([sighting("another")], in: bounds)
        XCTAssertEqual(codes, [["code"], ["another"]])

        scanner.stop()
        scanner.hold(false)
        scanner.saw([sighting("late")], in: bounds)
        XCTAssertEqual(codes.count, 2, "the page has gone")
    }

    /// The sensor sees past the edges of the screen.
    func testOnlyACodeTheScreenShowsIsHandedOver() {
        let scanner = scanner(FakeScanCamera())
        scanner.saw([sighting("outside", at: CGPoint(x: 150, y: 640))], in: bounds)
        XCTAssertEqual(codes, [])
        scanner.saw([sighting("outside", at: CGPoint(x: 340, y: 300)), sighting("corner", at: CGPoint(x: 10, y: 590))], in: bounds)
        XCTAssertEqual(codes, [["corner"]])
    }

    func testACameraTakenAwaySaysWhyAndComesBack() async {
        let camera = FakeScanCamera()
        let scanner = scanner(camera)
        scanner.start(in: AidenScanPreviewUIView())
        await drain(scanner)
        cameras = []

        func interrupt(_ reason: AVCaptureSession.InterruptionReason) {
            notifications.post(
                name: AVCaptureSession.wasInterruptedNotification,
                object: camera.session,
                userInfo: [AVCaptureSessionInterruptionReasonKey: reason.rawValue]
            )
        }
        interrupt(.videoDeviceInUseByAnotherClient)
        notifications.post(name: AVCaptureSession.interruptionEndedNotification, object: camera.session)
        interrupt(.videoDeviceNotAvailableWithMultipleForegroundApps)
        interrupt(.videoDeviceNotAvailableInBackground)
        await drain(scanner)

        XCTAssertEqual(cameras, [.paused(.inUseElsewhere), .scanning, .paused(.besideAnotherApp)])
    }

    func testACameraThatBreaksSaysSoAndStaysOff() async {
        let camera = FakeScanCamera()
        let scanner = scanner(camera)
        scanner.start(in: AidenScanPreviewUIView())
        await drain(scanner)
        notifications.post(
            name: AVCaptureSession.runtimeErrorNotification,
            object: camera.session,
            userInfo: [AVCaptureSessionErrorKey: AVError(.deviceNotConnected)]
        )
        await drain(scanner)

        XCTAssertEqual(cameras, [.scanning, .failed])
        XCTAssertEqual(scanner.sessionState, .unavailable)
        XCTAssertEqual(camera.log, ["setUp", "run"])
    }
}
