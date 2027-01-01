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

/// What the attachment camera is doing. The message under the shutter and which
/// camera is in use are the controller's.
struct AidenAttachmentCameraMachine: Equatable, Sendable {
    /// From one start to the next start or stop. Never reused.
    typealias RunID = Int
    typealias ShotID = Int

    enum State: Equatable, Sendable {
        case off
        case askingPermission(RunID)
        case settingUp(RunID)
        case ready(RunID)
        case capturing(RunID)
        case switching(RunID)
        /// Another app or Split View has the camera.
        case interrupted(RunID)
        /// Given back, and starting to run again.
        case resuming(RunID)
        case unusable(RunID, AidenAttachmentCameraStatus)
    }

    enum Event: Equatable, Sendable {
        case start(AVAuthorizationStatus)
        case stop
        case permissionAnswered(RunID, granted: Bool)
        case setUp(RunID)
        case setUpFailed(RunID, AidenAttachmentCameraStatus)
        case shutterPressed
        case photoFinished(ShotID, failed: Bool)
        case switchPressed
        case switched(RunID)
        case switchFailed(RunID)
        case interrupted
        case interruptionEnded
        case resumed(RunID)
        case mediaServicesReset
        case runtimeFailed

        var run: RunID? {
            switch self {
            case .start, .stop, .shutterPressed, .photoFinished, .switchPressed, .interrupted, .interruptionEnded,
                 .mediaServicesReset, .runtimeFailed: nil
            case .permissionAnswered(let id, _), .setUp(let id), .setUpFailed(let id, _), .switched(let id),
                 .switchFailed(let id), .resumed(let id): id
            }
        }
    }

    enum Effect: Equatable, Sendable {
        case askPermission(RunID)
        case setUp(RunID)
        case resume(RunID)
        case stop
        case takePhoto(ShotID)
        case handOverPhoto
        case switchCamera(RunID)
        case showMessage(String?)
    }

    private(set) var state: State = .off
    /// The photo still on its way. An interruption doesn't recall it.
    private(set) var shot: ShotID?
    private var lastRunID: RunID = 0
    private var lastShotID: ShotID = 0

    var run: RunID? {
        switch state {
        case .off: nil
        case .askingPermission(let id), .settingUp(let id), .ready(let id), .capturing(let id), .switching(let id),
             .interrupted(let id), .resuming(let id), .unusable(let id, _): id
        }
    }

    var status: AidenAttachmentCameraStatus {
        switch state {
        case .off: .idle
        case .askingPermission: .requestingPermission
        case .settingUp, .switching: .configuring
        case .ready: .ready
        case .capturing: .capturing
        case .interrupted, .resuming: .interrupted
        case .unusable(_, let status): status
        }
    }

    mutating func handle(_ event: Event) -> [Effect] {
        if let id = event.run, id != run { return [] }
        switch (event, state) {
        case (.start(let authorization), _):
            lastRunID += 1
            switch authorization {
            case .authorized:
                state = .settingUp(lastRunID)
                return [.setUp(lastRunID)]
            case .notDetermined:
                state = .askingPermission(lastRunID)
                return [.askPermission(lastRunID)]
            case .denied, .restricted:
                state = .unusable(lastRunID, AidenAttachmentCameraPermissionPolicy.status(for: authorization))
            @unknown default:
                state = .unusable(lastRunID, AidenAttachmentCameraPermissionPolicy.status(for: authorization))
            }
            return []
        case (.stop, _):
            state = .off
            shot = nil
            return [.stop, .showMessage(nil)]

        case (.permissionAnswered(let id, granted: true), .askingPermission):
            state = .settingUp(id)
            return [.setUp(id)]
        case (.permissionAnswered(let id, granted: false), .askingPermission):
            state = .unusable(id, .denied)
            return []
        case (.setUp(let id), .settingUp), (.setUp(let id), .unusable),
             (.switched(let id), .switching), (.switched(let id), .unusable):
            state = .ready(id)
            return []
        // Only the end of the interruption gives the camera back. A second one
        // can begin before the first resume lands.
        case (.setUp, .interrupted), (.switched, .interrupted), (.resumed, .interrupted),
             (.setUp, .resuming), (.switched, .resuming):
            return []
        case (.resumed(let id), _):
            state = .ready(id)
            return []
        case (.setUpFailed(let id, let status), .settingUp), (.setUpFailed(let id, let status), .interrupted),
             (.setUpFailed(let id, let status), .resuming), (.setUpFailed(let id, let status), .unusable):
            state = .unusable(id, status)
            return []
        // The camera in use is let go only once the other one can be had.
        case (.switchFailed(let id), .switching):
            state = .ready(id)
            return [.showMessage("Camera switching failed.")]
        case (.switchFailed, .interrupted), (.switchFailed, .resuming), (.switchFailed, .unusable):
            return []

        case (.shutterPressed, .ready(let id)):
            lastShotID += 1
            shot = lastShotID
            state = .capturing(id)
            return [.showMessage(nil), .takePhoto(lastShotID)]
        case (.switchPressed, .ready(let id)):
            state = .switching(id)
            return [.showMessage(nil), .switchCamera(id)]
        case (.photoFinished(let id, let failed), _):
            guard id == shot else { return [] }
            shot = nil
            if case .capturing(let run) = state { state = .ready(run) }
            return (failed ? [.showMessage("Photo capture failed. Try again.")] : []) + [.handOverPhoto]

        // The session's notices can land after it was stopped.
        case (.interrupted, _):
            guard let run else { return [] }
            state = .interrupted(run)
            return []
        case (.interruptionEnded, _), (.mediaServicesReset, _):
            guard let run else { return [] }
            if case .interrupted = state { state = .resuming(run) }
            return [.resume(run)]
        case (.runtimeFailed, _):
            guard let run else { return [] }
            state = .unusable(run, .failed("Camera became unavailable."))
            return []

        case (.permissionAnswered, .off), (.permissionAnswered, .settingUp), (.permissionAnswered, .ready),
             (.permissionAnswered, .capturing), (.permissionAnswered, .switching), (.permissionAnswered, .interrupted),
             (.permissionAnswered, .resuming), (.permissionAnswered, .unusable),
             (.setUp, .off), (.setUp, .askingPermission), (.setUp, .ready), (.setUp, .capturing), (.setUp, .switching),
             (.setUpFailed, .off), (.setUpFailed, .askingPermission), (.setUpFailed, .ready), (.setUpFailed, .capturing),
             (.setUpFailed, .switching),
             (.switched, .off), (.switched, .askingPermission), (.switched, .settingUp), (.switched, .ready),
             (.switched, .capturing),
             (.switchFailed, .off), (.switchFailed, .askingPermission), (.switchFailed, .settingUp), (.switchFailed, .ready),
             (.switchFailed, .capturing),
             (.shutterPressed, .off), (.shutterPressed, .askingPermission), (.shutterPressed, .settingUp),
             (.shutterPressed, .capturing), (.shutterPressed, .switching), (.shutterPressed, .interrupted),
             (.shutterPressed, .resuming), (.shutterPressed, .unusable),
             (.switchPressed, .off), (.switchPressed, .askingPermission), (.switchPressed, .settingUp),
             (.switchPressed, .capturing), (.switchPressed, .switching), (.switchPressed, .interrupted),
             (.switchPressed, .resuming), (.switchPressed, .unusable):
            AidenMachineTrace.refused(event, in: state, by: Self.self)
            return []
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
    /// Used only on the session queue.
    private var captureRotationAngle: CGFloat = 0
    @MainActor private var machine = AidenAttachmentCameraMachine()
    @MainActor private var captureCompletion: ((Result<Data, Error>) -> Void)?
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

    @MainActor
    func start() { send(.start(hardware.authorization)) }

    @MainActor
    func stop() {
        captureCompletion = nil
        send(.stop)
    }

    func setCaptureRotationAngle(_ angle: CGFloat) {
        sessionQueue.async { [weak self] in self?.captureRotationAngle = angle }
    }

    @MainActor
    func capturePhoto(completion: @escaping (Result<Data, Error>) -> Void) {
        guard status == .ready else { return }
        captureCompletion = completion
        send(.shutterPressed)
    }

    @MainActor
    func switchCamera() {
        guard status == .ready else { return }
        send(.switchPressed)
    }

    /// `photo` is the one a `photoFinished` is about.
    @MainActor
    private func send(_ event: AidenAttachmentCameraMachine.Event, photo: Result<Data, Error>? = nil) {
        let effects = machine.handle(event)
        if status != machine.status { status = machine.status }
        for effect in effects { perform(effect, photo: photo) }
    }

    @MainActor
    private func perform(_ effect: AidenAttachmentCameraMachine.Effect, photo: Result<Data, Error>?) {
        switch effect {
        case .askPermission(let run):
            hardware.requestAccess { [weak self] granted in self?.report(.permissionAnswered(run, granted: granted)) }
        case .setUp(let run):
            sessionQueue.async { [weak self] in self?.setUp(run) }
        case .resume(let run):
            sessionQueue.async { [weak self] in
                self?.hardware.run()
                self?.report(.resumed(run))
            }
        case .stop:
            sessionQueue.async { [weak self] in self?.hardware.stop() }
        case .takePhoto(let shot):
            sessionQueue.async { [weak self] in self?.takePhoto(shot) }
        case .handOverPhoto:
            let completion = captureCompletion
            captureCompletion = nil
            if let photo { completion?(photo) }
        case .switchCamera(let run):
            sessionQueue.async { [weak self] in self?.switchCamera(run) }
        case .showMessage(let message):
            if captureErrorMessage != message { captureErrorMessage = message }
        }
    }

    private func report(_ event: AidenAttachmentCameraMachine.Event, photo: Result<Data, Error>? = nil) {
        DispatchQueue.main.async { [weak self] in self?.send(event, photo: photo) }
    }

    // MARK: On the session queue

    private func setUp(_ run: AidenAttachmentCameraMachine.RunID) {
        do {
            if let device = try hardware.setUp() { publishDevice(device) }
            hardware.run()
            report(.setUp(run))
        } catch AidenAttachmentCameraError.cameraUnavailable {
            report(.setUpFailed(run, .unavailable))
        } catch {
            report(.setUpFailed(run, .failed("Camera could not start.")))
        }
    }

    private func switchCamera(_ run: AidenAttachmentCameraMachine.RunID) {
        do {
            if let device = try hardware.switchCamera() { publishDevice(device) }
            report(.switched(run))
        } catch {
            report(.switchFailed(run))
        }
    }

    private func takePhoto(_ shot: AidenAttachmentCameraMachine.ShotID) {
        guard hardware.isRunning else {
            report(.photoFinished(shot, failed: true), photo: .failure(AidenAttachmentCameraError.sessionUnavailable))
            return
        }
        hardware.capture(rotationAngle: captureRotationAngle) { [weak self] result in
            var failed = false
            if case .failure = result { failed = true }
            self?.report(.photoFinished(shot, failed: failed), photo: result)
        }
    }

    /// The session stays on this camera for every later run, so it counts even
    /// when the run that moved to it is over.
    private func publishDevice(_ device: AVCaptureDevice) {
        DispatchQueue.main.async { [weak self] in
            self?.captureDevice = device
            self?.cameraPosition = device.position
        }
    }

    private func observeSessionLifecycle() {
        let center = NotificationCenter.default
        notificationTokens = [
            center.addObserver(
                forName: AVCaptureSession.wasInterruptedNotification,
                object: session,
                queue: nil
            ) { [weak self] _ in self?.report(.interrupted) },
            center.addObserver(
                forName: AVCaptureSession.interruptionEndedNotification,
                object: session,
                queue: nil
            ) { [weak self] _ in self?.report(.interruptionEnded) },
            center.addObserver(
                forName: AVCaptureSession.runtimeErrorNotification,
                object: session,
                queue: nil
            ) { [weak self] notification in
                let error = notification.userInfo?[AVCaptureSessionErrorKey] as? AVError
                self?.report(error?.code == .mediaServicesWereReset ? .mediaServicesReset : .runtimeFailed)
            },
        ]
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
