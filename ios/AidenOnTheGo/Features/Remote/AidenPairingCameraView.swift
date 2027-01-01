import AVFoundation
import SwiftUI
import UIKit

/// A QR code in the picture, and where the screen shows it.
struct AidenScanSighting: Equatable, Sendable {
    let value: String
    let quad: AidenScanQuad
}

/// The capture session behind the scanner. Used only on the scanner's session
/// queue, except `session`, which the preview shows.
protocol AidenScanHardware: AnyObject, Sendable {
    var session: AVCaptureSession { get }
    /// The camera that will run, or nil when there is none that reads QR codes.
    func setUp(reportingTo delegate: AVCaptureMetadataOutputObjectsDelegate) -> AidenScanDevice?
    func run()
    func stop()
}

/// The camera in use, when it is a real one.
struct AidenScanDevice: @unchecked Sendable {
    let device: AVCaptureDevice?
}

/// The camera behind the scan screen and the codes it sees. Two queues own two
/// facts: the session queue knows whether the session may run, the main queue
/// whether codes may still be handed over.
final class AidenPairingScanner: NSObject, AVCaptureMetadataOutputObjectsDelegate, @unchecked Sendable {
    /// Stopped is final: a start that was still waiting must not turn the
    /// camera on behind a closed page.
    enum SessionState: Equatable, Sendable {
        case notStarted, running, unavailable, stopped
    }

    enum Delivery: Equatable, Sendable {
        case reading
        /// The last picture stands, and what it shows was already handed over.
        case held
        case dismantled
    }

    var onSightings: ([AidenScanSighting]) -> Void
    var onCamera: (AidenPairingCamera) -> Void
    /// Main queue only.
    private(set) var delivery: Delivery = .reading
    private weak var preview: AidenScanPreviewUIView?

    private let hardware: any AidenScanHardware
    private let notifications: NotificationCenter
    let queue = DispatchQueue(label: "aiden.pairing-scanner")
    /// Session queue only.
    private(set) var sessionState: SessionState = .notStarted
    private var observers: [NSObjectProtocol] = []

    init(
        hardware: any AidenScanHardware = AidenScanCaptureSession(),
        notifications: NotificationCenter = .default,
        onSightings: @escaping ([AidenScanSighting]) -> Void,
        onCamera: @escaping (AidenPairingCamera) -> Void
    ) {
        self.hardware = hardware
        self.notifications = notifications
        self.onSightings = onSightings
        self.onCamera = onCamera
        super.init()
        observeSession()
    }

    deinit {
        observers.forEach(notifications.removeObserver)
    }

    func start(in view: AidenScanPreviewUIView) {
        preview = view
        view.previewLayer.session = hardware.session
        view.previewLayer.videoGravity = .resizeAspectFill
        queue.async { [weak self] in
            guard let self, sessionState == .notStarted else { return }
            guard let camera = hardware.setUp(reportingTo: self) else {
                sessionState = .unavailable
                tell(.failed)
                return
            }
            sessionState = .running
            hardware.run()
            DispatchQueue.main.async { [weak self] in
                guard let self, delivery != .dismantled else { return }
                if let device = camera.device { preview?.follow(device) }
            }
            tell(.scanning)
        }
    }

    /// Holds the picture still while the code in it is being used.
    func hold(_ isHeld: Bool) {
        guard delivery != .dismantled else { return }
        delivery = isHeld ? .held : .reading
        preview?.previewLayer.connection?.isEnabled = !isHeld
    }

    func stop() {
        delivery = .dismantled
        preview?.stopFollowing()
        queue.async { [weak self] in
            guard let self, sessionState != .stopped else { return }
            sessionState = .stopped
            hardware.stop()
        }
    }

    /// Hands over the codes the screen shows.
    func saw(_ sightings: [AidenScanSighting], in bounds: CGRect) {
        guard delivery == .reading else { return }
        let shown = sightings.filter { bounds.contains($0.quad.center) }
        if !shown.isEmpty { onSightings(shown) }
    }

    func metadataOutput(
        _ output: AVCaptureMetadataOutput,
        didOutput metadataObjects: [AVMetadataObject],
        from connection: AVCaptureConnection
    ) {
        guard delivery == .reading, let preview else { return }
        saw(metadataObjects.compactMap { object in
            guard let object = object as? AVMetadataMachineReadableCodeObject, object.type == .qr,
                  let value = object.stringValue,
                  let shown = preview.previewLayer.transformedMetadataObject(for: object) as? AVMetadataMachineReadableCodeObject
            else { return nil }
            return AidenScanSighting(value: value, quad: AidenScanQuad(corners: shown.corners) ?? AidenScanQuad(shown.bounds))
        }, in: preview.bounds)
    }

    /// What the system says about the camera once it has been running.
    private func observeSession() {
        let center = notifications
        let session = hardware.session
        observers = [
            center.addObserver(forName: AVCaptureSession.wasInterruptedNotification, object: session, queue: nil) { [weak self] note in
                let reason = (note.userInfo?[AVCaptureSessionInterruptionReasonKey] as? Int)
                    .flatMap(AVCaptureSession.InterruptionReason.init(rawValue:))
                guard let pause = Self.pause(for: reason) else { return }
                self?.tell(.paused(pause))
            },
            center.addObserver(forName: AVCaptureSession.interruptionEndedNotification, object: session, queue: nil) { [weak self] _ in
                self?.tell(.scanning)
            },
            center.addObserver(forName: AVCaptureSession.runtimeErrorNotification, object: session, queue: nil) { [weak self] note in
                let error = note.userInfo?[AVCaptureSessionErrorKey] as? AVError
                self?.sessionEnded(canRunAgain: error?.code == .mediaServicesWereReset)
            },
        ]
    }

    private static func pause(for reason: AVCaptureSession.InterruptionReason?) -> AidenPairingCamera.Pause? {
        switch reason {
        case .videoDeviceInUseByAnotherClient: .inUseElsewhere
        case .videoDeviceNotAvailableWithMultipleForegroundApps: .besideAnotherApp
        case .videoDeviceNotAvailableDueToSystemPressure: .tooHot
        // Out of sight, or nothing the picture depends on.
        default: nil
        }
    }

    private func sessionEnded(canRunAgain: Bool) {
        queue.async { [weak self] in
            guard let self, sessionState == .running else { return }
            guard canRunAgain else {
                sessionState = .unavailable
                return tell(.failed)
            }
            hardware.run()
            tell(.scanning)
        }
    }

    private func tell(_ camera: AidenPairingCamera) {
        DispatchQueue.main.async { [weak self] in
            guard let self, delivery != .dismantled else { return }
            onCamera(camera)
        }
    }
}

final class AidenScanPreviewUIView: UIView {
    override class var layerClass: AnyClass { AVCaptureVideoPreviewLayer.self }
    var previewLayer: AVCaptureVideoPreviewLayer { layer as! AVCaptureVideoPreviewLayer }

    private var rotation: AVCaptureDevice.RotationCoordinator?
    private var observation: NSKeyValueObservation?

    /// Keeps the picture level as the device turns.
    func follow(_ device: AVCaptureDevice) {
        let rotation = AVCaptureDevice.RotationCoordinator(device: device, previewLayer: previewLayer)
        self.rotation = rotation
        observation = rotation.observe(\.videoRotationAngleForHorizonLevelPreview, options: [.initial, .new]) { [weak self] rotation, _ in
            let angle = rotation.videoRotationAngleForHorizonLevelPreview
            DispatchQueue.main.async {
                guard let connection = self?.previewLayer.connection, connection.isVideoRotationAngleSupported(angle) else { return }
                connection.videoRotationAngle = angle
            }
        }
    }

    func stopFollowing() {
        observation?.invalidate()
        observation = nil
        rotation = nil
    }
}

private final class AidenScanCaptureSession: AidenScanHardware, @unchecked Sendable {
    let session = AVCaptureSession()

    func setUp(reportingTo delegate: AVCaptureMetadataOutputObjectsDelegate) -> AidenScanDevice? {
        guard let camera = AVCaptureDevice.default(for: .video),
              let input = try? AVCaptureDeviceInput(device: camera) else {
            return nil
        }
        let output = AVCaptureMetadataOutput()
        session.beginConfiguration()
        defer { session.commitConfiguration() }
        guard session.canAddInput(input) else { return nil }
        session.addInput(input)
        guard session.canAddOutput(output) else { return nil }
        session.addOutput(output)
        guard output.availableMetadataObjectTypes.contains(.qr) else { return nil }
        output.setMetadataObjectsDelegate(delegate, queue: .main)
        output.metadataObjectTypes = [.qr]
        return AidenScanDevice(device: camera)
    }

    func run() { session.startRunning() }

    func stop() {
        if session.isRunning { session.stopRunning() }
    }
}

struct AidenPairingCameraView: UIViewRepresentable {
    let isHeld: Bool
    let onSightings: ([AidenScanSighting]) -> Void
    let onCamera: (AidenPairingCamera) -> Void

    func makeCoordinator() -> AidenPairingScanner {
        AidenPairingScanner(onSightings: onSightings, onCamera: onCamera)
    }

    func makeUIView(context: Context) -> AidenScanPreviewUIView {
        let view = AidenScanPreviewUIView()
        context.coordinator.start(in: view)
        return view
    }

    func updateUIView(_ uiView: AidenScanPreviewUIView, context: Context) {
        context.coordinator.onSightings = onSightings
        context.coordinator.onCamera = onCamera
        context.coordinator.hold(isHeld)
    }

    static func dismantleUIView(_ uiView: AidenScanPreviewUIView, coordinator: AidenPairingScanner) {
        coordinator.stop()
    }
}
