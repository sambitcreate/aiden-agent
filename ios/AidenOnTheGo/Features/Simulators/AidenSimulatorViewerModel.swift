import CoreGraphics
import Foundation
import Observation

/// Reports a shake after two strong jolts within a short window. A single
/// bump, setting the phone down, or walking stays below the threshold or the
/// count. Adapted from t3code apps/mobile/src/features/devices/shakeDetector.ts (MIT).
struct AidenShakeDetector {
    /// Acceleration magnitude in g, gravity included.
    var threshold = 1.8
    var window: TimeInterval = 0.6
    var cooldown: TimeInterval = 1.0
    private var jolts: [TimeInterval] = []
    private var lastShake = -TimeInterval.infinity

    init(threshold: Double = 1.8, window: TimeInterval = 0.6, cooldown: TimeInterval = 1.0) {
        self.threshold = threshold
        self.window = window
        self.cooldown = cooldown
    }

    /// `timestamp` is in seconds. Returns true when this sample completes a shake.
    mutating func ingest(x: Double, y: Double, z: Double, timestamp: TimeInterval) -> Bool {
        if timestamp - lastShake < cooldown { return false }
        if (x * x + y * y + z * z).squareRoot() < threshold { return false }
        jolts = jolts.filter { timestamp - $0 <= window } + [timestamp]
        guard jolts.count >= 2 else { return false }
        jolts = []
        lastShake = timestamp
        return true
    }
}

/// Whether the viewer's controls overlay is showing. Controls greet the user
/// while connecting, then get out of the stream's way once input connects.
/// Adapted from t3code apps/mobile/src/features/devices/DevicePreviewRouteScreen.tsx (MIT).
struct AidenSimulatorControlsState: Equatable {
    enum Event: Equatable {
        case connecting
        case inputConnected
        case inputDisconnected
        case toggle
        case backdropTapped
        case reveal
    }

    private(set) var isVisible = true
    private(set) var inputConnected = false

    /// The dimmed, tappable backdrop exists only once the stream takes input.
    var showsBackdrop: Bool { isVisible && inputConnected }

    mutating func apply(_ event: Event) {
        switch event {
        case .connecting:
            inputConnected = false
            isVisible = true
        case .inputConnected:
            inputConnected = true
            isVisible = false
        case .inputDisconnected:
            inputConnected = false
            isVisible = true
        case .toggle:
            isVisible.toggle()
        case .backdropTapped:
            if inputConnected { isVisible = false }
        case .reveal:
            isVisible = true
        }
    }
}

/// Maps a touch in the viewer into the displayed frame, normalized 0...1
/// from the top left. The frame is turned by its display rotation and then
/// aspect-fit inside the container; `AidenSimulatorHelperMessage.rawPoint`
/// maps the normalized point back into the raw framebuffer.
enum AidenSimulatorTouchMapping {
    /// The frame's size as drawn: a quarter turn swaps width and height.
    static func displaySize(imageSize: CGSize, rotation: AidenSimulatorDisplayRotation) -> CGSize {
        rotation.isSideways ? CGSize(width: imageSize.height, height: imageSize.width) : imageSize
    }

    /// Where the turned frame sits in the container.
    static func displayRect(
        imageSize: CGSize,
        rotation: AidenSimulatorDisplayRotation,
        in container: CGSize
    ) -> CGRect {
        fittedRect(imageSize: displaySize(imageSize: imageSize, rotation: rotation), in: container)
    }

    static func fittedRect(imageSize: CGSize, in container: CGSize) -> CGRect {
        guard imageSize.width > 0, imageSize.height > 0, container.width > 0, container.height > 0 else {
            return .zero
        }
        let scale = min(container.width / imageSize.width, container.height / imageSize.height)
        let size = CGSize(width: imageSize.width * scale, height: imageSize.height * scale)
        return CGRect(
            x: (container.width - size.width) / 2,
            y: (container.height - size.height) / 2,
            width: size.width,
            height: size.height
        )
    }

    /// Nil outside the fitted frame unless `clamped` (a touch that began inside
    /// keeps tracking at the edge).
    static func normalizedPoint(
        _ location: CGPoint,
        imageSize: CGSize,
        rotation: AidenSimulatorDisplayRotation = .none,
        container: CGSize,
        clamped: Bool = false
    ) -> CGPoint? {
        let rect = displayRect(imageSize: imageSize, rotation: rotation, in: container)
        guard rect.width > 0, rect.height > 0 else { return nil }
        let x = (location.x - rect.minX) / rect.width
        let y = (location.y - rect.minY) / rect.height
        if clamped { return CGPoint(x: min(max(x, 0), 1), y: min(max(y, 0), 1)) }
        guard (0...1).contains(x), (0...1).contains(y) else { return nil }
        return CGPoint(x: x, y: y)
    }
}

/// One finger on the simulator screen. Every begin gets exactly one end, even
/// when the system cancels the gesture (an edge swipe, Notification Center,
/// the app leaving the foreground) and SwiftUI never calls `onEnded`.
struct AidenSimulatorTouchTracker: Equatable {
    struct Touch: Equatable {
        let phase: AidenSimulatorTouchPhase
        let point: CGPoint
    }

    private(set) var lastPoint: CGPoint?

    var isTracking: Bool { lastPoint != nil }

    /// `inside` is nil outside the frame; `clamped` keeps a started touch at the edge.
    mutating func changed(inside: CGPoint?, clamped: CGPoint?) -> Touch? {
        if lastPoint != nil {
            guard let clamped else { return nil }
            lastPoint = clamped
            return Touch(phase: .move, point: clamped)
        }
        guard let inside else { return nil }
        lastPoint = inside
        return Touch(phase: .begin, point: inside)
    }

    mutating func ended(clamped: CGPoint?) -> Touch? {
        guard let last = lastPoint else { return nil }
        lastPoint = nil
        return Touch(phase: .end, point: clamped ?? last)
    }

    /// The gesture was cancelled or the viewer is going away: lift the finger where it last was.
    mutating func cancel() -> Touch? { ended(clamped: nil) }

    /// The input socket ended; the next touch starts a new contact.
    mutating func reset() { lastPoint = nil }
}

enum AidenSimulatorViewerCopy {
    static let sharingOff = String(localized:
        "Turn on Share with Aiden On The Go in Aiden on your Mac (Settings → Simulator)."
    )
    static let refused = String(localized: "This iPhone can’t control simulators on this Mac.")
    static let generic = String(localized: "Couldn’t reach the simulator.")
    static let openOnMac = String(localized: "Open on your Mac to view")

    static func message(for error: Error) -> String {
        guard let error = error as? AidenRemoteClientError else { return generic }
        switch error {
        case .server(let status, let body):
            if status == 401 || status == 403 || body.code.rawValue == "capability_denied" { return refused }
            if status == 404 || body.code.rawValue == "not_found" { return sharingOff }
            return generic
        case .unexpectedStatus(let status):
            return message(forHTTPStatus: status)
        default:
            return generic
        }
    }

    static func message(for failure: AidenSimulatorStreamFailure) -> String {
        switch failure {
        case .refused: return refused
        case .notFound: return sharingOff
        case .capacity, .status, .partTooLarge, .disconnected: return generic
        }
    }

    private static func message(forHTTPStatus status: Int) -> String {
        switch status {
        case 401, 403: return refused
        case 404: return sharingOff
        default: return generic
        }
    }
}

/// What one viewer is doing about the selected device. The listing, the picked
/// device, the newest frame, the finger on it and whether the Mac is being asked
/// for a listing or a shutdown are the model's: each can be true of any state.
struct AidenSimulatorViewerMachine: Equatable, Sendable {
    typealias Phase = AidenSimulatorViewerModel.Phase
    /// One go at showing a device. Never reused, so nothing late reaches another.
    typealias RunID = Int

    /// What there is to show when the viewer starts over.
    enum Target: Equatable, Sendable {
        case nothing(message: String)
        case openOnMac
        case device(AidenSimulatorDevice)
    }

    enum Stream: Equatable, Sendable { case open, reopening }

    enum Input: Equatable, Sendable {
        /// Input is accepted only while the screen is captured, so it opens once
        /// the stream's bytes arrive.
        case waitingForStream
        case connecting
        case connected
        case reopening
        /// It said why it can't be used. Only starting over asks again.
        case givenUp
    }

    struct Live: Equatable, Sendable {
        let deviceId: String
        /// A frame has arrived. The picture stays while the stream reopens.
        var isShowing = false
        var stream: Stream = .open
        var input: Input = .waitingForStream
        var streamRetries = AidenSimulatorRetryBudget()
        var inputRetries = AidenSimulatorRetryBudget()
    }

    enum State: Equatable, Sendable {
        /// Not on screen, or the app is in the background. It keeps what it said.
        case away(Phase)
        /// On screen with nothing to stream, saying why.
        case still(Phase)
        case booting(RunID, AidenSimulatorDevice)
        case live(RunID, Live)
    }

    enum Event: Equatable, Sendable {
        case activate(Target)
        case deactivate
        /// Another device, a reload, or a fresh listing.
        case restart(Target)
        case booted(RunID)
        case bootRefused(RunID, message: String)
        case bytesArrived(RunID)
        case frameArrived(RunID, at: TimeInterval)
        case streamEnded(RunID, AidenSimulatorStreamFailure, at: TimeInterval)
        case streamUnavailable(RunID, message: String)
        case streamDue(RunID)
        case inputOpened(RunID, at: TimeInterval)
        case screenReported(RunID, AidenSimulatorScreenConfig)
        case inputEnded(RunID, closeCode: Int?, httpStatus: Int?, at: TimeInterval)
        case inputUnavailable(RunID, message: String)
        case inputDue(RunID)
        case listingFailed(message: String)
        /// The Mac shut a device down. Another may have been picked since.
        case shutDown(AidenSimulatorDevice, isPicked: Bool)

        var run: RunID? {
            switch self {
            case .activate, .deactivate, .restart, .listingFailed, .shutDown: nil
            case .booted(let id), .bootRefused(let id, _), .bytesArrived(let id), .frameArrived(let id, _),
                 .streamEnded(let id, _, _), .streamUnavailable(let id, _), .streamDue(let id), .inputOpened(let id, _),
                 .screenReported(let id, _), .inputEnded(let id, _, _, _), .inputUnavailable(let id, _),
                 .inputDue(let id): id
            }
        }
    }

    enum Effect: Equatable, Sendable {
        /// Lets the stream, the input and their session go.
        case release
        case liftFinger
        /// Back to no screen size, no message and the controls showing.
        case resetInput
        case boot(RunID, AidenSimulatorDevice)
        case openStream(RunID, deviceId: String)
        case reopenStream(RunID, after: TimeInterval)
        case openInput(RunID, deviceId: String)
        case reopenInput(RunID, after: TimeInterval)
        /// The stream ended; its input goes with it.
        case dropStream
        case inputOpened
        case inputEnded
        case showInputMessage(String)
        case setScreen(AidenSimulatorScreenConfig)
        case showFrame
        case clearFrame
        case markShutDown(AidenSimulatorDevice)
        case alert(String)
    }

    private(set) var state: State = .away(.idle)
    private var lastRunID: RunID = 0

    var run: RunID? {
        switch state {
        case .away, .still: nil
        case .booting(let id, _), .live(let id, _): id
        }
    }

    var phase: Phase {
        switch state {
        case .away(let phase), .still(let phase): phase
        case .booting(_, let device): .starting(device.name)
        case .live(_, let live): live.isShowing ? .streaming : .connecting
        }
    }

    mutating func handle(_ event: Event) -> [Effect] {
        if let id = event.run, id != run { return [] }
        switch (event, state) {
        // Starting it again is the person's to ask.
        case (.activate, .away(.shutDown(let name))):
            state = .still(.shutDown(name))
            return []
        case (.activate(let target), .away):
            return begin(target)
        case (.activate, .still), (.activate, .booting), (.activate, .live):
            return []
        case (.restart(let target), .still), (.restart(let target), .booting), (.restart(let target), .live):
            return begin(target)
        // It starts on whatever is picked when the viewer comes back.
        case (.restart, .away(.shutDown)):
            state = .away(.idle)
            return []
        case (.restart, .away), (.deactivate, .away):
            return []
        case (.deactivate, .still), (.deactivate, .booting):
            state = .away(phase)
            return [.liftFinger, .release]
        case (.deactivate, .live):
            state = .away(.idle)
            return [.liftFinger, .release]

        case (.booted(let id), .booting(_, let device)):
            return goLive(id, device.id)
        case (.bootRefused(_, let message), .booting), (.streamUnavailable(_, let message), .live):
            state = .still(.failed(message))
            return []

        case (.bytesArrived(let id), .live(_, var live)):
            guard live.input == .waitingForStream else { return [] }
            live.input = .connecting
            state = .live(id, live)
            return [.openInput(id, deviceId: live.deviceId)]
        case (.frameArrived(let id, let now), .live(_, var live)) where live.stream == .open:
            live.streamRetries.succeeded(at: now)
            live.isShowing = true
            state = .live(id, live)
            return [.showFrame]
        // One from the connection that dropped. It would count as the next one working.
        case (.frameArrived, .live):
            return []
        case (.streamEnded(let id, let failure, let now), .live(_, var live)) where live.stream == .open:
            guard failure == .disconnected, live.streamRetries.ended(at: now) < 1 else {
                state = .still(.failed(AidenSimulatorViewerCopy.message(for: failure)))
                return [.dropStream]
            }
            live.streamRetries.spend()
            live.stream = .reopening
            if live.input != .givenUp { live.input = .waitingForStream }
            state = .live(id, live)
            return [.dropStream, .reopenStream(id, after: AidenSimulatorInputRetryPolicy.retryDelay)]
        case (.streamDue(let id), .live(_, var live)) where live.stream == .reopening:
            live.stream = .open
            state = .live(id, live)
            return [.openStream(id, deviceId: live.deviceId)]

        case (.inputOpened(let id, let now), .live(_, var live)) where live.input == .connecting:
            live.inputRetries.succeeded(at: now)
            live.input = .connected
            state = .live(id, live)
            return [.inputOpened]
        case (.screenReported(_, let screen), .live(_, let live)) where live.input == .connecting || live.input == .connected:
            return [.setScreen(screen)]
        case (.inputEnded(let id, let code, let status, let now), .live(_, var live))
            where live.input == .connecting || live.input == .connected:
            let decision = AidenSimulatorInputRetryPolicy.decision(
                closeCode: code, httpStatus: status, retriesUsed: live.inputRetries.ended(at: now)
            )
            let after: [Effect]
            switch decision {
            case .refused:
                live.input = .givenUp
                after = [.showInputMessage(AidenSimulatorViewerCopy.refused)]
            case .giveUp:
                live.input = .givenUp
                after = [.showInputMessage(AidenSimulatorViewerCopy.generic)]
            case .retry(let delay):
                live.inputRetries.spend()
                live.input = .reopening
                after = [.reopenInput(id, after: delay)]
            }
            state = .live(id, live)
            return [.inputEnded] + after
        case (.inputUnavailable(let id, let message), .live(_, var live)) where live.input == .connecting:
            live.input = .givenUp
            state = .live(id, live)
            return [.showInputMessage(message)]
        case (.inputDue(let id), .live(_, var live)):
            // The stream dropped meanwhile; its bytes open the input again.
            guard live.input == .reopening else { return [] }
            live.input = .connecting
            state = .live(id, live)
            return [.openInput(id, deviceId: live.deviceId)]

        case (.listingFailed(let message), .booting), (.listingFailed(let message), .live):
            return [.alert(message)]
        case (.listingFailed(let message), .away):
            state = .away(.failed(message))
            return []
        case (.listingFailed(let message), .still):
            state = .still(.failed(message))
            return []
        case (.shutDown(let device, isPicked: false), _):
            return [.markShutDown(device)]
        case (.shutDown(let device, isPicked: true), .away):
            state = .away(.shutDown(device.name))
            return [.release, .clearFrame, .markShutDown(device)]
        case (.shutDown(let device, isPicked: true), _):
            state = .still(.shutDown(device.name))
            return [.release, .clearFrame, .markShutDown(device)]

        case (.booted, .away), (.booted, .still), (.booted, .live),
             (.bootRefused, .away), (.bootRefused, .still), (.bootRefused, .live),
             (.bytesArrived, .away), (.bytesArrived, .still), (.bytesArrived, .booting),
             (.frameArrived, .away), (.frameArrived, .still), (.frameArrived, .booting),
             (.streamEnded, .away), (.streamEnded, .still), (.streamEnded, .booting), (.streamEnded, .live),
             (.streamUnavailable, .away), (.streamUnavailable, .still), (.streamUnavailable, .booting),
             (.streamDue, .away), (.streamDue, .still), (.streamDue, .booting), (.streamDue, .live),
             (.inputOpened, .away), (.inputOpened, .still), (.inputOpened, .booting), (.inputOpened, .live),
             (.screenReported, .away), (.screenReported, .still), (.screenReported, .booting), (.screenReported, .live),
             (.inputEnded, .away), (.inputEnded, .still), (.inputEnded, .booting), (.inputEnded, .live),
             (.inputUnavailable, .away), (.inputUnavailable, .still), (.inputUnavailable, .booting), (.inputUnavailable, .live),
             (.inputDue, .away), (.inputDue, .still), (.inputDue, .booting):
            AidenMachineTrace.refused(event, in: state, by: Self.self)
            return []
        }
    }

    private mutating func begin(_ target: Target) -> [Effect] {
        lastRunID += 1
        switch target {
        case .nothing(let message):
            state = .still(.failed(message))
        case .openOnMac:
            state = .still(.openOnMac)
        case .device(let device) where device.booted:
            return [.release, .resetInput] + goLive(lastRunID, device.id)
        case .device(let device):
            state = .booting(lastRunID, device)
            return [.release, .resetInput, .boot(lastRunID, device)]
        }
        return [.release, .resetInput]
    }

    private mutating func goLive(_ id: RunID, _ deviceId: String) -> [Effect] {
        state = .live(id, Live(deviceId: deviceId))
        return [.openStream(id, deviceId: deviceId)]
    }
}

/// One full-screen viewer session: the listing it was opened from, the
/// selected device, the newest decoded frame, and the input socket.
@MainActor
@Observable
final class AidenSimulatorViewerModel: Identifiable {
    enum Phase: Equatable {
        case idle
        case starting(String)
        case connecting
        case streaming
        case openOnMac
        case shutDown(String)
        case failed(String)
    }

    let id = UUID()
    private(set) var listing: AidenSimulatorListing
    private(set) var selectedDeviceId: String?
    private(set) var frame: CGImage?
    private(set) var phase: Phase = .idle
    private(set) var screen: AidenSimulatorScreenConfig?
    private(set) var inputMessage: String?
    private(set) var isShuttingDown = false
    private(set) var isRefreshing = false
    var controls = AidenSimulatorControlsState()
    var alertMessage: String?

    @ObservationIgnored private let client: AidenRemoteClient
    @ObservationIgnored private let makeTransport: () throws -> any AidenSimulatorViewerTransport
    @ObservationIgnored private let pause: @MainActor (TimeInterval) async -> Void
    @ObservationIgnored private var transport: (any AidenSimulatorViewerTransport)?
    @ObservationIgnored private var stream: (any AidenSimulatorFrameSource)?
    @ObservationIgnored private var socket: (any AidenSimulatorInputChannel)?
    @ObservationIgnored private var machine = AidenSimulatorViewerMachine()
    @ObservationIgnored private var boot = AidenTaskSlot<AidenSimulatorViewerMachine.RunID>()
    @ObservationIgnored private var touches = AidenSimulatorTouchTracker()

    init(
        client: AidenRemoteClient,
        listing: AidenSimulatorListing,
        makeTransport: (() throws -> any AidenSimulatorViewerTransport)? = nil,
        pause: @escaping @MainActor (TimeInterval) async -> Void = { try? await Task.sleep(for: .seconds($0)) }
    ) {
        self.client = client
        self.listing = listing
        self.makeTransport = makeTransport ?? { try client.makeSimulatorTransport() }
        self.pause = pause
        selectedDeviceId = listing.defaultViewerDeviceId
    }

    var selectedDevice: AidenSimulatorDevice? {
        listing.devices.first { $0.id == selectedDeviceId }
    }

    var inputConnected: Bool { controls.inputConnected }

    /// Chat devices first, then the Mac's other devices.
    var pickerDevices: (chat: [AidenSimulatorDevice], other: [AidenSimulatorDevice]) {
        let chat = listing.chatDevices
        let chatIDs = Set(chat.map(\.id))
        return (chat, listing.devices.filter { !chatIDs.contains($0.id) })
    }

    var showsPicker: Bool { listing.devices.count > 1 }

    // MARK: Lifecycle

    /// The viewer is visible and the app is in the foreground.
    func activate() { send(.activate(target)) }

    /// The app went to the background or the viewer closed: release the
    /// stream, the socket and their session. The last frame stays on screen.
    func deactivate() { send(.deactivate) }

    func select(_ deviceId: String) {
        guard deviceId != selectedDeviceId,
              let device = listing.devices.first(where: { $0.id == deviceId }),
              device.platform.isViewableOnPhone else { return }
        selectedDeviceId = deviceId
        frame = nil
        send(.restart(target))
    }

    func reload() { send(.restart(target)) }

    /// Explicit refetch of the Mac's listing. It may start an installed hub.
    func retry() async {
        guard !isRefreshing else { return }
        isRefreshing = true
        defer { isRefreshing = false }
        do {
            let refreshed = try await client.simulators()
            listing = refreshed.keepingChatDevices(of: listing)
            if selectedDevice == nil { selectedDeviceId = listing.defaultViewerDeviceId }
            send(.restart(target))
        } catch {
            send(.listingFailed(message: AidenSimulatorViewerCopy.message(for: error)))
        }
    }

    // MARK: Input

    /// `inside` is the normalized point when it lies on the frame; `clamped` is pinned to it.
    func touchChanged(inside: CGPoint?, clamped: CGPoint?) {
        guard inputConnected || touches.isTracking else { return }
        send(touches.changed(inside: inside, clamped: clamped))
    }

    func touchEnded(clamped: CGPoint?) {
        send(touches.ended(clamped: clamped))
    }

    /// The system cancelled the gesture without `onEnded`.
    func touchCancelled() {
        send(touches.cancel())
    }

    private func send(_ touch: AidenSimulatorTouchTracker.Touch?) {
        guard let touch, inputConnected else { return }
        socket?.send(AidenSimulatorHelperMessage.touch(
            touch.phase, x: touch.point.x, y: touch.point.y, screen: screen
        ))
    }

    func home() { press(.home) }

    func appSwitcher() { press(.appSwitcher) }

    func rotate() {
        guard inputConnected else { return }
        socket?.send(AidenSimulatorHelperMessage.rotate(from: screen))
    }

    private func press(_ button: AidenSimulatorButton) {
        guard inputConnected else { return }
        socket?.send(AidenSimulatorHelperMessage.button(button))
    }

    /// The caller has confirmed with the user.
    func shutDown() async {
        guard let device = selectedDevice, !isShuttingDown else { return }
        isShuttingDown = true
        defer { isShuttingDown = false }
        do {
            try await client.shutdownSimulator(deviceId: device.id)
            send(.shutDown(device, isPicked: device.id == selectedDeviceId))
        } catch {
            alertMessage = AidenSimulatorViewerCopy.message(for: error)
        }
    }

    // MARK: Streaming

    private var target: AidenSimulatorViewerMachine.Target {
        guard listing.sharing else { return .nothing(message: AidenSimulatorViewerCopy.sharingOff) }
        guard let device = selectedDevice else { return .nothing(message: AidenSimulatorViewerCopy.generic) }
        return device.platform.isViewableOnPhone ? .device(device) : .openOnMac
    }

    /// `image` is the frame a `frameArrived` is about.
    private func send(_ event: AidenSimulatorViewerMachine.Event, image: CGImage? = nil) {
        let effects = machine.handle(event)
        if phase != machine.phase { phase = machine.phase }
        for effect in effects { perform(effect, image: image) }
    }

    private func perform(_ effect: AidenSimulatorViewerMachine.Effect, image: CGImage?) {
        switch effect {
        case .release:
            boot.cancel()
            dropStream()
            touches.reset()
            transport?.close()
            transport = nil
        // A finger still down when the app leaves is lifted before the socket closes.
        case .liftFinger: touchCancelled()
        case .resetInput:
            inputMessage = nil
            screen = nil
            controls.apply(.connecting)
        case .boot(let run, let device): boot.start(run) { [weak self] in await self?.start(device, run) }
        case .openStream(let run, let deviceId): openStream(deviceId: deviceId, run: run)
        case .reopenStream(let run, let delay): send(.streamDue(run), after: delay)
        case .openInput(let run, let deviceId): openInput(deviceId: deviceId, run: run)
        case .reopenInput(let run, let delay): send(.inputDue(run), after: delay)
        case .dropStream: dropStream()
        case .inputOpened:
            inputMessage = nil
            controls.apply(.inputConnected)
        case .inputEnded:
            socket = nil
            touches.reset()
            if controls.inputConnected { controls.apply(.inputDisconnected) }
        case .showInputMessage(let message): inputMessage = message
        case .setScreen(let config): screen = config
        case .showFrame: if let image { frame = image }
        case .clearFrame: frame = nil
        case .markShutDown(let device): listing = listing.replacing(device.withBooted(false))
        case .alert(let message): alertMessage = message
        }
    }

    private func dropStream() {
        stream?.cancel()
        stream = nil
        socket?.close()
        socket = nil
        if controls.inputConnected { controls.apply(.inputDisconnected) }
    }

    private func start(_ device: AidenSimulatorDevice, _ run: AidenSimulatorViewerMachine.RunID) async {
        do {
            let opened = try await client.openSimulator(deviceId: device.id)
            guard boot.finish(run) else { return }
            listing = listing.replacing(opened)
            send(.booted(run))
        } catch {
            guard boot.finish(run) else { return }
            send(.bootRefused(run, message: AidenSimulatorViewerCopy.message(for: error)))
        }
    }

    private func send(_ event: AidenSimulatorViewerMachine.Event, after delay: TimeInterval) {
        Task { [weak self, pause] in
            await pause(delay)
            self?.send(event)
        }
    }

    private func currentTransport() throws -> any AidenSimulatorViewerTransport {
        if let transport { return transport }
        let created = try makeTransport()
        transport = created
        return created
    }

    private func openStream(deviceId: String, run: AidenSimulatorViewerMachine.RunID) {
        do {
            let request = try client.simulatorStreamRequest(deviceId: deviceId)
            let sink = AidenSimulatorEventSink(self)
            let frames = AidenLatestFrameSlot<CGImage>()
            let stream = try currentTransport().openFrames(request: request) { event in
                if case .frame(let image) = event {
                    // At most one frame waits for the main thread; newer ones replace it.
                    guard frames.offer(image) else { return }
                    DispatchQueue.main.async {
                        MainActor.assumeIsolated {
                            guard let image = frames.take() else { return }
                            sink.model?.handle(.frame(image), run: run)
                        }
                    }
                    return
                }
                DispatchQueue.main.async {
                    MainActor.assumeIsolated { sink.model?.handle(event, run: run) }
                }
            }
            self.stream = stream
            stream.start()
        } catch {
            send(.streamUnavailable(run, message: AidenSimulatorViewerCopy.message(for: error)))
        }
    }

    private func openInput(deviceId: String, run: AidenSimulatorViewerMachine.RunID) {
        do {
            let request = try client.simulatorInputRequest(deviceId: deviceId)
            let sink = AidenSimulatorEventSink(self)
            let socket = try currentTransport().openInput(request: request) { event in
                DispatchQueue.main.async {
                    MainActor.assumeIsolated { sink.model?.handle(event, run: run) }
                }
            }
            self.socket = socket
            socket.start()
        } catch {
            send(.inputUnavailable(run, message: AidenSimulatorViewerCopy.message(for: error)))
        }
    }

    fileprivate func handle(_ event: AidenSimulatorFrameStream.Event, run: AidenSimulatorViewerMachine.RunID) {
        switch event {
        case .receiving: send(.bytesArrived(run))
        case .frame(let image): send(.frameArrived(run, at: Self.now()), image: image)
        case .failed(let failure): send(.streamEnded(run, failure, at: Self.now()))
        }
    }

    fileprivate func handle(_ event: AidenSimulatorInputSocket.Event, run: AidenSimulatorViewerMachine.RunID) {
        switch event {
        case .connected: send(.inputOpened(run, at: Self.now()))
        case .screen(let config): send(.screenReported(run, config))
        case .closed(let code, let status): send(.inputEnded(run, closeCode: code, httpStatus: status, at: Self.now()))
        }
    }

    private static func now() -> TimeInterval { ProcessInfo.processInfo.systemUptime }
}

/// Hands background stream events to the viewer model without keeping it alive.
private final class AidenSimulatorEventSink: @unchecked Sendable {
    weak var model: AidenSimulatorViewerModel?

    init(_ model: AidenSimulatorViewerModel) {
        self.model = model
    }
}

private extension AidenSimulatorDevice {
    func withBooted(_ booted: Bool) -> AidenSimulatorDevice {
        AidenSimulatorDevice(id: id, name: name, platform: platform, version: version, booted: booted, kind: kind)
    }
}

extension AidenSimulatorListing {
    /// The listing with one device replaced by a fresher copy.
    func replacing(_ device: AidenSimulatorDevice) -> AidenSimulatorListing {
        AidenSimulatorListing(
            sharing: sharing,
            status: status,
            detail: detail,
            devices: devices.map { $0.id == device.id ? device : $0 },
            chatDeviceIds: chatDeviceIds,
            toolVersions: toolVersions
        )
    }
}
