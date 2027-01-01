import AVFoundation
import XCTest
@testable import AidenOnTheGo

@MainActor
final class AidenPairingScannerTests: XCTestCase {
    /// A camera that is only a record of what it was told, on the session queue.
    private final class FakeCamera: AidenScanHardware, @unchecked Sendable {
        let session = AVCaptureSession()
        let works: Bool
        private(set) var log: [String] = []
        private(set) var region: CGRect?

        init(works: Bool = true) { self.works = works }

        func setUp(reportingTo delegate: AVCaptureMetadataOutputObjectsDelegate) -> Bool {
            log.append("setUp")
            return works
        }
        func run() { log.append("run") }
        func stop() { log.append("stop") }
        func read(in region: CGRect) { self.region = region }
    }

    private let bounds = CGRect(x: 0, y: 0, width: 300, height: 300)
    private let middle = CGPoint(x: 150, y: 150)
    private var codes: [String] = []
    private var unavailable = 0

    private func scanner(_ camera: FakeCamera) -> AidenPairingScanner {
        AidenPairingScanner(
            hardware: camera,
            onCode: { [unowned self] in codes.append($0) },
            onUnavailable: { [unowned self] in unavailable += 1 }
        )
    }

    /// Lets the session queue, then what it told the main queue, run.
    private func drain(_ scanner: AidenPairingScanner) async {
        await withCheckedContinuation { done in scanner.queue.async { done.resume() } }
        await withCheckedContinuation { done in DispatchQueue.main.async { done.resume() } }
        await withCheckedContinuation { done in scanner.queue.async { done.resume() } }
    }

    func testTheCameraRunsOnceAndReadsNowhereUntilThePreviewSaysWhere() async {
        let camera = FakeCamera()
        let scanner = scanner(camera)
        let view = AidenScanPreviewUIView()
        scanner.setRegion(CGRect(x: 0, y: 0, width: 1, height: 1))
        scanner.start(in: view)
        scanner.start(in: view)
        await drain(scanner)

        XCTAssertEqual(camera.log, ["setUp", "run"])
        XCTAssertEqual(scanner.sessionState, .running)
        XCTAssertNil(camera.region)
        scanner.setRegion(CGRect(x: 0.1, y: 0.2, width: 0.5, height: 0.5))
        await drain(scanner)
        XCTAssertEqual(camera.region, CGRect(x: 0.1, y: 0.2, width: 0.5, height: 0.5))
    }

    func testAPageClosedBeforeTheCameraIsSetUpNeverTurnsItOn() async {
        let camera = FakeCamera()
        let scanner = scanner(camera)
        scanner.queue.suspend()
        scanner.stop()
        scanner.start(in: AidenScanPreviewUIView())
        scanner.queue.resume()
        await drain(scanner)

        XCTAssertEqual(camera.log, ["stop"])
        XCTAssertEqual(scanner.sessionState, .stopped)
    }

    /// The system's camera service can restart under the app. A session it
    /// stopped doesn't come back by itself.
    func testACameraTheSystemResetRunsAgain() async {
        let camera = FakeCamera()
        let scanner = scanner(camera)
        scanner.start(in: AidenScanPreviewUIView())
        await drain(scanner)
        func reset() {
            NotificationCenter.default.post(
                name: AVCaptureSession.runtimeErrorNotification,
                object: camera.session,
                userInfo: [AVCaptureSessionErrorKey: AVError(.mediaServicesWereReset)]
            )
        }
        reset()
        await drain(scanner)
        XCTAssertEqual(camera.log, ["setUp", "run", "run"])

        scanner.stop()
        reset()
        await drain(scanner)
        XCTAssertEqual(camera.log, ["setUp", "run", "run", "stop"], "not behind a closed page")
    }

    func testACameraThatCannotStartSaysSoUnlessThePageHasGone() async {
        let open = scanner(FakeCamera(works: false))
        open.start(in: AidenScanPreviewUIView())
        await drain(open)
        XCTAssertEqual(unavailable, 1)
        XCTAssertEqual(open.sessionState, .unavailable)

        let closed = scanner(FakeCamera(works: false))
        closed.start(in: AidenScanPreviewUIView())
        closed.stop()
        await drain(closed)
        XCTAssertEqual(unavailable, 1)
    }

    func testOneCodeIsHandedOverAndTheCameraStops() async {
        let camera = FakeCamera()
        let scanner = scanner(camera)
        scanner.start(in: AidenScanPreviewUIView())
        await drain(scanner)

        scanner.saw([.init(value: "code", center: middle)], in: bounds)
        scanner.saw([.init(value: "code", center: middle)], in: bounds)
        scanner.saw([.init(value: "another", center: middle)], in: bounds)
        await drain(scanner)

        XCTAssertEqual(codes, ["code"])
        XCTAssertEqual(scanner.delivery, .delivered)
        XCTAssertEqual(camera.log, ["setUp", "run", "stop"])
    }

    func testACodeOutsideThePictureOrPassedOverIsNotHandedOver() {
        let scanner = scanner(FakeCamera())
        scanner.ignoredPayload = "failed"
        scanner.saw([.init(value: "code", center: CGPoint(x: 150, y: 320))], in: bounds)
        scanner.saw([.init(value: "failed", center: middle)], in: bounds)
        XCTAssertEqual(codes, [])
        scanner.saw([.init(value: "failed", center: middle), .init(value: "fresh", center: middle)], in: bounds)
        XCTAssertEqual(codes, ["fresh"])
    }

    func testNothingIsHandedOverOnceThePageHasGone() {
        let scanner = scanner(FakeCamera())
        scanner.stop()
        scanner.saw([.init(value: "code", center: middle)], in: bounds)
        XCTAssertEqual(codes, [])
        XCTAssertEqual(scanner.delivery, .dismantled)
    }
}
