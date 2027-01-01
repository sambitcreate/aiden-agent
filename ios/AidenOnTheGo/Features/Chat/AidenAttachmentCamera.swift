import AVFoundation
import Combine
import SwiftUI
import UIKit

enum AidenAttachmentCameraStatus: Equatable {
    case idle
    case requestingPermission
    case configuring
    case ready
    case capturing
    case denied
    case restricted
    case unavailable
    case interrupted
    case failed(String)
}

enum AidenAttachmentCameraPermissionPolicy {
    static func status(for authorization: AVAuthorizationStatus) -> AidenAttachmentCameraStatus {
        switch authorization {
        case .authorized: .configuring
        case .notDetermined: .requestingPermission
        case .denied: .denied
        case .restricted: .restricted
        @unknown default: .unavailable
        }
    }
}

/// The camera itself. Everything but the permission runs on the controller's
/// session queue.
protocol AidenAttachmentCameraHardware: AnyObject, Sendable {
    var session: AVCaptureSession { get }
    var authorization: AVAuthorizationStatus { get }
    func requestAccess(_ answer: @escaping @Sendable (Bool) -> Void)
    var isRunning: Bool { get }
    /// Sets the session up on the back camera and returns it. Nil when it
    /// already was.
    func setUp() throws -> AVCaptureDevice?
    func run()
    func stop()
    /// Moves to the other camera. Nil when there is none to move to.
    func switchCamera() throws -> AVCaptureDevice?
    func capture(rotationAngle: CGFloat, completion: @escaping @Sendable (Result<Data, Error>) -> Void)
}

final class AidenAttachmentCameraController: NSObject, ObservableObject, @unchecked Sendable {
    @Published private(set) var status: AidenAttachmentCameraStatus = .idle
    @Published private(set) var captureDevice: AVCaptureDevice?
    @Published private(set) var cameraPosition: AVCaptureDevice.Position = .back
    @Published private(set) var captureErrorMessage: String?

    var session: AVCaptureSession { hardware.session }

    private let hardware: any AidenAttachmentCameraHardware
    private let sessionQueue = DispatchQueue(label: "com.aiden.attachment-camera.session")
    private var activeToken: UUID?
    private var captureRotationAngle: CGFloat = 0
    private var captureCompletion: ((Result<Data, Error>) -> Void)?
    private var captureFence = AidenAttachmentLifecycleFence()
    private var notificationTokens: [NSObjectProtocol] = []

    override convenience init() {
        self.init(hardware: AidenAttachmentCaptureSession())
    }

    init(hardware: any AidenAttachmentCameraHardware) {
        self.hardware = hardware
        super.init()
        observeSessionLifecycle()
    }

    deinit {
        for token in notificationTokens {
            NotificationCenter.default.removeObserver(token)
        }
    }

    func start() {
        let token = UUID()
        let authorization = hardware.authorization
        publish(status: AidenAttachmentCameraPermissionPolicy.status(for: authorization))
        sessionQueue.async { [weak self] in self?.activeToken = token }

        switch authorization {
        case .authorized:
            configureAndStart(token: token)
        case .notDetermined:
            hardware.requestAccess { [weak self] granted in
                guard let self else { return }
                if granted {
                    self.configureAndStart(token: token)
                } else {
                    self.publish(status: .denied, ifActive: token)
                }
            }
        case .denied:
            publish(status: .denied, ifActive: token)
        case .restricted:
            publish(status: .restricted, ifActive: token)
        @unknown default:
            publish(status: .unavailable, ifActive: token)
        }
    }

    func stop() {
        captureFence.invalidate()
        captureCompletion = nil
        sessionQueue.async { [weak self] in
            guard let self else { return }
            self.activeToken = nil
            self.hardware.stop()
        }
        publish(status: .idle)
        publishCaptureError(nil)
    }

    func setCaptureRotationAngle(_ angle: CGFloat) {
        sessionQueue.async { [weak self] in self?.captureRotationAngle = angle }
    }

    func capturePhoto(completion: @escaping (Result<Data, Error>) -> Void) {
        guard status == .ready else { return }
        status = .capturing
        captureErrorMessage = nil
        let captureGeneration = captureFence.begin()
        captureCompletion = completion

        sessionQueue.async { [weak self] in
            guard let self, self.hardware.isRunning else {
                self?.completeCapture(
                    .failure(AidenAttachmentCameraError.sessionUnavailable),
                    generation: captureGeneration
                )
                return
            }
            self.hardware.capture(rotationAngle: self.captureRotationAngle) { [weak self] result in
                self?.completeCapture(result, generation: captureGeneration)
            }
        }
    }

    func switchCamera() {
        guard status == .ready else { return }
        status = .configuring
        sessionQueue.async { [weak self] in
            guard let self, let token = self.activeToken else { return }
            do {
                if let device = try self.hardware.switchCamera() {
                    self.publishDevice(device, ifActive: token)
                }
                self.publish(status: .ready, ifActive: token)
            } catch {
                self.publish(status: .failed("Camera switching failed."), ifActive: token)
            }
        }
    }

    private func configureAndStart(token: UUID) {
        publish(status: .configuring, ifActive: token)
        sessionQueue.async { [weak self] in
            guard let self, self.activeToken == token else { return }
            do {
                if let device = try self.hardware.setUp() {
                    self.publishDevice(device, ifActive: token)
                }
                self.hardware.run()
                self.publish(status: .ready, ifActive: token)
            } catch AidenAttachmentCameraError.cameraUnavailable {
                self.publish(status: .unavailable, ifActive: token)
            } catch {
                self.publish(status: .failed("Camera could not start."), ifActive: token)
            }
        }
    }

    private func observeSessionLifecycle() {
        let center = NotificationCenter.default
        notificationTokens = [
            center.addObserver(
                forName: AVCaptureSession.wasInterruptedNotification,
                object: session,
                queue: nil
            ) { [weak self] _ in
                guard let self else { return }
                self.publish(status: .interrupted)
            },
            center.addObserver(
                forName: AVCaptureSession.interruptionEndedNotification,
                object: session,
                queue: nil
            ) { [weak self] _ in
                guard let self else { return }
                self.sessionQueue.async {
                    guard let token = self.activeToken else { return }
                    self.hardware.run()
                    self.publish(status: .ready, ifActive: token)
                }
            },
            center.addObserver(
                forName: AVCaptureSession.runtimeErrorNotification,
                object: session,
                queue: nil
            ) { [weak self] notification in
                guard let self else { return }
                let error = notification.userInfo?[AVCaptureSessionErrorKey] as? AVError
                self.sessionQueue.async {
                    guard let token = self.activeToken else { return }
                    if error?.code == .mediaServicesWereReset {
                        self.hardware.run()
                        self.publish(status: .ready, ifActive: token)
                    } else {
                        self.publish(status: .failed("Camera became unavailable."), ifActive: token)
                    }
                }
            }
        ]
    }

    private func publish(status: AidenAttachmentCameraStatus, ifActive token: UUID? = nil) {
        DispatchQueue.main.async { [weak self] in
            guard let self else { return }
            if let token {
                self.sessionQueue.async { [weak self] in
                    guard let self, self.activeToken == token else { return }
                    DispatchQueue.main.async { [weak self] in self?.status = status }
                }
            } else {
                self.status = status
            }
        }
    }

    private func publishDevice(_ device: AVCaptureDevice, ifActive token: UUID) {
        sessionQueue.async { [weak self] in
            guard let self, self.activeToken == token else { return }
            DispatchQueue.main.async { [weak self] in
                self?.captureDevice = device
                self?.cameraPosition = device.position
            }
        }
    }

    private func publishCaptureError(_ message: String?) {
        DispatchQueue.main.async { [weak self] in self?.captureErrorMessage = message }
    }

    private func completeCapture(_ result: Result<Data, Error>, generation: UUID) {
        DispatchQueue.main.async { [weak self] in
            guard let self else { return }
            guard self.captureFence.consume(generation) else { return }
            self.status = .ready
            if case .failure = result {
                self.captureErrorMessage = "Photo capture failed. Try again."
            }
            let completion = self.captureCompletion
            self.captureCompletion = nil
            completion?(result)
        }
    }
}

/// The phone's cameras. Used only from the controller's session queue, except
/// for the permission and the photo's own callback, which the lock covers.
private final class AidenAttachmentCaptureSession: NSObject, AidenAttachmentCameraHardware, @unchecked Sendable {
    let session = AVCaptureSession()
    private let photoOutput = AVCapturePhotoOutput()
    private var videoInput: AVCaptureDeviceInput?
    private var isConfigured = false
    private let lock = NSLock()
    private var capturesBySettingsID: [Int64: @Sendable (Result<Data, Error>) -> Void] = [:]

    var authorization: AVAuthorizationStatus { AVCaptureDevice.authorizationStatus(for: .video) }

    func requestAccess(_ answer: @escaping @Sendable (Bool) -> Void) {
        AVCaptureDevice.requestAccess(for: .video) { answer($0) }
    }

    var isRunning: Bool { session.isRunning }

    func run() {
        if !session.isRunning { session.startRunning() }
    }

    func stop() {
        lock.withLock { capturesBySettingsID.removeAll() }
        if session.isRunning { session.stopRunning() }
    }

    func setUp() throws -> AVCaptureDevice? {
        guard !isConfigured else { return nil }
        guard let device = Self.camera(position: .back) else {
            throw AidenAttachmentCameraError.cameraUnavailable
        }
        let input = try AVCaptureDeviceInput(device: device)

        session.beginConfiguration()
        defer { session.commitConfiguration() }
        session.sessionPreset = .photo
        guard session.canAddInput(input), session.canAddOutput(photoOutput) else {
            throw AidenAttachmentCameraError.sessionUnavailable
        }
        session.addInput(input)
        session.addOutput(photoOutput)
        photoOutput.maxPhotoQualityPrioritization = .balanced
        videoInput = input
        isConfigured = true
        return device
    }

    func switchCamera() throws -> AVCaptureDevice? {
        let nextPosition: AVCaptureDevice.Position = videoInput?.device.position == .front ? .back : .front
        guard let device = Self.camera(position: nextPosition) else { return nil }
        let input = try AVCaptureDeviceInput(device: device)
        session.beginConfiguration()
        defer { session.commitConfiguration() }
        if let current = videoInput { session.removeInput(current) }
        if session.canAddInput(input) {
            session.addInput(input)
            videoInput = input
            return device
        }
        if let current = videoInput, session.canAddInput(current) { session.addInput(current) }
        return nil
    }

    private static func camera(position: AVCaptureDevice.Position) -> AVCaptureDevice? {
        AVCaptureDevice.default(.builtInWideAngleCamera, for: .video, position: position)
            ?? AVCaptureDevice.default(for: .video)
    }

    func capture(rotationAngle: CGFloat, completion: @escaping @Sendable (Result<Data, Error>) -> Void) {
        let settings: AVCapturePhotoSettings
        if photoOutput.availablePhotoCodecTypes.contains(.jpeg) {
            settings = AVCapturePhotoSettings(format: [
                AVVideoCodecKey: AVVideoCodecType.jpeg
            ])
        } else {
            settings = AVCapturePhotoSettings()
        }
        settings.photoQualityPrioritization = .balanced

        if let connection = photoOutput.connection(with: .video),
           connection.isVideoRotationAngleSupported(rotationAngle) {
            connection.videoRotationAngle = rotationAngle
        }
        lock.withLock { capturesBySettingsID[settings.uniqueID] = completion }
        photoOutput.capturePhoto(with: settings, delegate: self)
    }
}

extension AidenAttachmentCaptureSession: AVCapturePhotoCaptureDelegate {
    func photoOutput(
        _ output: AVCapturePhotoOutput,
        didFinishProcessingPhoto photo: AVCapturePhoto,
        error: Error?
    ) {
        let result: Result<Data, Error>
        if let error {
            result = .failure(error)
        } else if let data = photo.fileDataRepresentation(), !data.isEmpty {
            result = .success(data)
        } else {
            result = .failure(AidenAttachmentCameraError.missingPhotoData)
        }
        let settingsID = photo.resolvedSettings.uniqueID
        lock.withLock { capturesBySettingsID.removeValue(forKey: settingsID) }?(result)
    }
}

enum AidenAttachmentCameraError: Error {
    case cameraUnavailable
    case sessionUnavailable
    case missingPhotoData
}

struct AidenAttachmentCameraPanel: View {
    @Environment(\.scenePhase) private var scenePhase
    @Environment(\.aidenReduceMotion) private var reduceMotion
    @Environment(\.aidenPalette) private var palette
    @ObservedObject var controller: AidenAttachmentCameraController
    let onBack: () -> Void
    let onCaptured: (Data) -> Void

    var body: some View {
        ZStack {
            Color.black
            if let device = controller.captureDevice {
                AidenAttachmentCameraPreview(
                    session: controller.session,
                    device: device,
                    onCaptureAngleChanged: controller.setCaptureRotationAngle
                )
                .transition(.opacity)
            }

            statusOverlay

            LinearGradient(
                colors: [.clear, .black.opacity(0.48)],
                startPoint: .center,
                endPoint: .bottom
            )
            .allowsHitTesting(false)

            controls
        }
        .animation(reduceMotion ? nil : .easeInOut(duration: 0.2), value: controller.captureDevice != nil)
        .onAppear {
            if scenePhase == .active { controller.start() }
        }
        .onDisappear { controller.stop() }
        .onChange(of: scenePhase) { _, phase in
            if phase == .active {
                controller.start()
            } else {
                controller.stop()
            }
        }
        .accessibilityElement(children: .contain)
        .accessibilityLabel("Camera attachment picker")
    }

    @ViewBuilder
    private var statusOverlay: some View {
        switch controller.status {
        case .idle, .requestingPermission, .configuring:
            ProgressView()
                .tint(.white)
                .controlSize(.large)
                .accessibilityLabel("Starting camera")
        case .denied, .restricted:
            VStack(spacing: 12) {
                Image(systemName: "camera.fill")
                    .font(.title)
                Text("Camera access is off")
                    .font(.headline)
                Text("Allow camera access in Settings to take a photo for this chat.")
                    .font(.caption)
                    .foregroundStyle(.white.opacity(0.72))
                    .multilineTextAlignment(.center)
                Button("Open Settings", action: openSettings)
                    .buttonStyle(.borderedProminent)
                    .aidenSolidFillTint()
            }
            .foregroundStyle(.white)
            .padding(32)
        case .unavailable:
            cameraMessage("Camera unavailable", detail: "This device does not have an available camera.")
        case .interrupted:
            cameraMessage("Camera paused", detail: "The camera will resume when it is available again.")
        case .failed(let message):
            cameraMessage("Camera unavailable", detail: message)
        case .ready, .capturing:
            if let message = controller.captureErrorMessage {
                Text(message)
                    .font(.caption.weight(.semibold))
                    .foregroundStyle(.white)
                    .padding(.horizontal, 12)
                    .padding(.vertical, 8)
                    .background(.black.opacity(0.58), in: Capsule())
                    .padding(.bottom, 108)
                    .frame(maxHeight: .infinity, alignment: .bottom)
            }
        }
    }

    private var controls: some View {
        HStack(alignment: .center) {
            cameraControl(systemImage: "chevron.left", label: "Back to attachment choices", action: onBack)

            Spacer()

            Button {
                controller.capturePhoto { result in
                    if case .success(let data) = result { onCaptured(data) }
                }
            } label: {
                ZStack {
                    Circle().fill(.white.opacity(controller.status == .ready ? 1 : 0.48))
                    Circle().stroke(.white.opacity(0.72), lineWidth: 4).padding(-7)
                    if controller.status == .capturing {
                        ProgressView().tint(.black)
                    }
                }
                .frame(width: 66, height: 66)
            }
            .buttonStyle(.plain)
            .disabled(controller.status != .ready)
            .accessibilityLabel("Take photo")

            Spacer()

            cameraControl(
                systemImage: "arrow.triangle.2.circlepath.camera",
                label: "Switch camera",
                enabled: controller.status == .ready,
                action: controller.switchCamera
            )
        }
        .padding(.horizontal, 25)
        .padding(.bottom, 25)
        .frame(maxHeight: .infinity, alignment: .bottom)
    }

    private func cameraControl(
        systemImage: String,
        label: String,
        enabled: Bool = true,
        action: @escaping () -> Void
    ) -> some View {
        Button(action: action) {
            Image(systemName: systemImage)
                .font(.body.weight(.semibold))
                .foregroundStyle(.white.opacity(enabled ? 1 : 0.45))
                .frame(width: 46, height: 46)
                .background(.black.opacity(0.54), in: Circle())
                .overlay { Circle().stroke(.white.opacity(0.16), lineWidth: 1) }
        }
        .buttonStyle(.plain)
        .disabled(!enabled)
        .accessibilityLabel(label)
    }

    private func cameraMessage(_ title: String, detail: String) -> some View {
        VStack(spacing: 8) {
            Image(systemName: "camera.fill")
                .font(.title)
            Text(title).font(.headline)
            Text(detail)
                .font(.caption)
                .foregroundStyle(.white.opacity(0.72))
                .multilineTextAlignment(.center)
        }
        .foregroundStyle(.white)
        .padding(32)
    }

    private func openSettings() {
        guard let url = URL(string: UIApplication.openSettingsURLString) else { return }
        UIApplication.shared.open(url)
    }
}

private struct AidenAttachmentCameraPreview: UIViewRepresentable {
    let session: AVCaptureSession
    let device: AVCaptureDevice
    let onCaptureAngleChanged: (CGFloat) -> Void

    func makeUIView(context: Context) -> AidenAttachmentCameraPreviewView {
        let view = AidenAttachmentCameraPreviewView()
        view.previewLayer.session = session
        view.previewLayer.videoGravity = .resizeAspectFill
        return view
    }

    func updateUIView(_ view: AidenAttachmentCameraPreviewView, context: Context) {
        view.update(device: device, onCaptureAngleChanged: onCaptureAngleChanged)
    }

    static func dismantleUIView(_ view: AidenAttachmentCameraPreviewView, coordinator: Void) {
        view.teardown()
        view.previewLayer.session = nil
    }
}

private final class AidenAttachmentCameraPreviewView: UIView {
    override class var layerClass: AnyClass { AVCaptureVideoPreviewLayer.self }

    var previewLayer: AVCaptureVideoPreviewLayer {
        guard let layer = layer as? AVCaptureVideoPreviewLayer else {
            preconditionFailure("Camera preview must use AVCaptureVideoPreviewLayer")
        }
        return layer
    }

    private var configuredDeviceID: String?
    private var rotationCoordinator: AVCaptureDevice.RotationCoordinator?
    private var previewObservation: NSKeyValueObservation?
    private var captureObservation: NSKeyValueObservation?
    private var captureAngleChanged: ((CGFloat) -> Void)?

    func update(device: AVCaptureDevice, onCaptureAngleChanged: @escaping (CGFloat) -> Void) {
        captureAngleChanged = onCaptureAngleChanged
        guard configuredDeviceID != device.uniqueID else { return }
        teardown()
        configuredDeviceID = device.uniqueID

        let coordinator = AVCaptureDevice.RotationCoordinator(device: device, previewLayer: previewLayer)
        rotationCoordinator = coordinator
        previewObservation = coordinator.observe(
            \.videoRotationAngleForHorizonLevelPreview,
            options: [.initial, .new]
        ) { [weak self] coordinator, _ in
            DispatchQueue.main.async {
                guard let self, let connection = self.previewLayer.connection else { return }
                let angle = coordinator.videoRotationAngleForHorizonLevelPreview
                if connection.isVideoRotationAngleSupported(angle) {
                    connection.videoRotationAngle = angle
                }
            }
        }
        captureObservation = coordinator.observe(
            \.videoRotationAngleForHorizonLevelCapture,
            options: [.initial, .new]
        ) { [weak self] coordinator, _ in
            let angle = coordinator.videoRotationAngleForHorizonLevelCapture
            DispatchQueue.main.async { [weak self] in self?.captureAngleChanged?(angle) }
        }
    }

    func teardown() {
        previewObservation?.invalidate()
        captureObservation?.invalidate()
        previewObservation = nil
        captureObservation = nil
        rotationCoordinator = nil
        configuredDeviceID = nil
    }
}
