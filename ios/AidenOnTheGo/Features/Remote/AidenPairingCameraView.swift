import AVFoundation
import SwiftUI
import UIKit

/// Where the camera accepts a code: the whole square viewfinder, inside its
/// rounded corners, so a code the person can see is a code that is read.
enum AidenPairingScanWindow {
    static let cornerRadius: CGFloat = AidenRadius.card

    static func rect(in bounds: CGRect) -> CGRect {
        let side = min(bounds.width, bounds.height)
        return CGRect(x: bounds.midX - side / 2, y: bounds.midY - side / 2, width: side, height: side)
    }

    static func path(in bounds: CGRect) -> UIBezierPath {
        UIBezierPath(roundedRect: rect(in: bounds), cornerRadius: cornerRadius)
    }

    static func containsCode(center: CGPoint, in bounds: CGRect) -> Bool {
        bounds.contains(center) && path(in: bounds).contains(center)
    }
}

/// The capture session behind the scanner. Used only on the scanner's session
/// queue, except `session`, which the preview shows.
protocol AidenScanHardware: AnyObject, Sendable {
    var session: AVCaptureSession { get }
    /// False when the phone has no camera that reads QR codes.
    func setUp(reportingTo delegate: AVCaptureMetadataOutputObjectsDelegate) -> Bool
    func run()
    func stop()
    func read(in region: CGRect)
}

/// The camera behind the viewfinder and the codes it reads. Two queues own
/// two facts: the session queue knows whether the session may run, the main
/// queue whether a code may still be handed over.
final class AidenPairingScanner: NSObject, AVCaptureMetadataOutputObjectsDelegate, @unchecked Sendable {
    enum SessionState: Equatable, Sendable {
        case notStarted, running, unavailable, stopped
    }

    enum Delivery: Equatable, Sendable {
        case scanning, delivered, dismantled
    }

    struct Code: Equatable, Sendable {
        let value: String
        let center: CGPoint
    }

    var onCode: (String) -> Void
    var onUnavailable: () -> Void
    var ignoredPayload: String?
    /// Main queue only.
    private(set) var delivery: Delivery = .scanning
    private weak var preview: AidenScanPreviewUIView?

    private let hardware: any AidenScanHardware
    let queue = DispatchQueue(label: "aiden.pairing-scanner")
    /// Session queue only. Stopped is final: a start that was still waiting
    /// must not turn the camera on behind a closed page.
    private(set) var sessionState: SessionState = .notStarted
    private var resetObserver: (any NSObjectProtocol)?

    init(
        hardware: any AidenScanHardware = AidenScanCaptureSession(),
        onCode: @escaping (String) -> Void,
        onUnavailable: @escaping () -> Void
    ) {
        self.hardware = hardware
        self.onCode = onCode
        self.onUnavailable = onUnavailable
        super.init()
        resetObserver = NotificationCenter.default.addObserver(
            forName: AVCaptureSession.runtimeErrorNotification,
            object: hardware.session,
            queue: nil
        ) { [weak self] note in
            guard (note.userInfo?[AVCaptureSessionErrorKey] as? AVError)?.code == .mediaServicesWereReset else { return }
            self?.runAgain()
        }
    }

    deinit {
        if let resetObserver { NotificationCenter.default.removeObserver(resetObserver) }
    }

    private func runAgain() {
        queue.async { [weak self] in
            guard let self, sessionState == .running else { return }
            hardware.run()
        }
    }

    func start(in view: AidenScanPreviewUIView) {
        preview = view
        view.previewLayer.session = hardware.session
        view.previewLayer.videoGravity = .resizeAspectFill
        view.onLayout = { [weak self] in self?.updateScanRegion(in: $0) }
        queue.async { [weak self] in
            guard let self, sessionState == .notStarted else { return }
            guard hardware.setUp(reportingTo: self) else {
                sessionState = .unavailable
                DispatchQueue.main.async { [weak self] in
                    guard let self, delivery == .scanning else { return }
                    onUnavailable()
                }
                return
            }
            sessionState = .running
            hardware.run()
            DispatchQueue.main.async { [weak self] in
                guard let self, let preview else { return }
                updateScanRegion(in: preview)
            }
        }
    }

    func stop() {
        delivery = .dismantled
        stopSession()
    }

    private func stopSession() {
        queue.async { [weak self] in
            guard let self, sessionState != .stopped else { return }
            sessionState = .stopped
            hardware.stop()
        }
    }

    private func updateScanRegion(in view: AidenScanPreviewUIView) {
        guard delivery == .scanning, view.previewLayer.connection != nil, !view.bounds.isEmpty else { return }
        let window = AidenPairingScanWindow.rect(in: view.bounds).intersection(view.bounds)
        setRegion(view.previewLayer.metadataOutputRectConverted(fromLayerRect: window))
    }

    func setRegion(_ region: CGRect) {
        queue.async { [weak self] in
            guard let self, sessionState == .running else { return }
            hardware.read(in: region)
        }
    }

    /// Hands over the first code that counts, once.
    func saw(_ codes: [Code], in bounds: CGRect) {
        guard delivery == .scanning,
              let code = codes.first(where: {
                  $0.value != ignoredPayload && AidenPairingScanWindow.containsCode(center: $0.center, in: bounds)
              }) else { return }
        delivery = .delivered
        stopSession()
        onCode(code.value)
    }

    func metadataOutput(
        _ output: AVCaptureMetadataOutput,
        didOutput metadataObjects: [AVMetadataObject],
        from connection: AVCaptureConnection
    ) {
        guard delivery == .scanning, let preview else { return }
        // A queued frame can arrive after layout changes. Check against the current cutout.
        saw(metadataObjects.compactMap { object in
            guard let object = object as? AVMetadataMachineReadableCodeObject, object.type == .qr,
                  let value = object.stringValue,
                  let shown = preview.previewLayer.transformedMetadataObject(for: object) else { return nil }
            return Code(value: value, center: CGPoint(x: shown.bounds.midX, y: shown.bounds.midY))
        }, in: preview.bounds)
    }
}

final class AidenScanPreviewUIView: UIView {
    override class var layerClass: AnyClass { AVCaptureVideoPreviewLayer.self }
    var previewLayer: AVCaptureVideoPreviewLayer { layer as! AVCaptureVideoPreviewLayer }
    var onLayout: ((AidenScanPreviewUIView) -> Void)?

    override func layoutSubviews() {
        super.layoutSubviews()
        onLayout?(self)
    }
}

private final class AidenScanCaptureSession: AidenScanHardware, @unchecked Sendable {
    let session = AVCaptureSession()
    private var output: AVCaptureMetadataOutput?

    func setUp(reportingTo delegate: AVCaptureMetadataOutputObjectsDelegate) -> Bool {
        guard let camera = AVCaptureDevice.default(for: .video),
              let input = try? AVCaptureDeviceInput(device: camera) else {
            return false
        }
        session.beginConfiguration()
        guard session.canAddInput(input) else {
            session.commitConfiguration()
            return false
        }
        session.addInput(input)

        let output = AVCaptureMetadataOutput()
        guard session.canAddOutput(output) else {
            session.removeInput(input)
            session.commitConfiguration()
            return false
        }
        session.addOutput(output)
        session.commitConfiguration()

        guard output.availableMetadataObjectTypes.contains(.qr) else {
            session.beginConfiguration()
            session.removeOutput(output)
            session.removeInput(input)
            session.commitConfiguration()
            return false
        }
        // Wait for the live preview to supply the region before accepting any QR codes.
        output.rectOfInterest = .zero
        output.setMetadataObjectsDelegate(delegate, queue: .main)
        output.metadataObjectTypes = [.qr]
        self.output = output
        return true
    }

    func run() { session.startRunning() }

    func stop() {
        if session.isRunning { session.stopRunning() }
    }

    func read(in region: CGRect) { output?.rectOfInterest = region }
}

struct AidenPairingCameraView: UIViewRepresentable {
    /// A code the scanner reads past without delivering, such as one whose
    /// pairing just failed and is still in frame.
    var ignoredPayload: String?
    let onCode: (String) -> Void
    let onUnavailable: () -> Void

    func makeCoordinator() -> AidenPairingScanner {
        let scanner = AidenPairingScanner(onCode: onCode, onUnavailable: onUnavailable)
        scanner.ignoredPayload = ignoredPayload
        return scanner
    }

    func makeUIView(context: Context) -> AidenScanPreviewUIView {
        let view = AidenScanPreviewUIView()
        context.coordinator.start(in: view)
        return view
    }

    func updateUIView(_ uiView: AidenScanPreviewUIView, context: Context) {
        context.coordinator.onCode = onCode
        context.coordinator.onUnavailable = onUnavailable
        context.coordinator.ignoredPayload = ignoredPayload
    }

    static func dismantleUIView(_ uiView: AidenScanPreviewUIView, coordinator: AidenPairingScanner) {
        coordinator.stop()
    }
}
