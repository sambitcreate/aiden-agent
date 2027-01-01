import CoreGraphics
import Foundation
import ImageIO

/// The installation's pinned trust, copied from the client that made it.
struct AidenSimulatorTransportTrust: Sendable {
    let host: String
    let port: Int?
    let fingerprint: String
    let policy: AidenServerTrustPolicy
}

/// One viewer's pinned URLSession for the hub relay's MJPEG stream and input
/// socket. Trust and redirects go through `AidenPinnedServerSessionDelegate`,
/// exactly as for every other Aiden request. Close it when the viewer closes.
final class AidenSimulatorTransport: @unchecked Sendable {
    /// Idle limit between bytes. A static simulator screen may send nothing
    /// for a while, so the stream is bounded by the viewer, not the clock.
    static let idleTimeout: TimeInterval = 60 * 60

    let session: URLSession
    private let router: AidenSimulatorSessionRouter

    init(trust: AidenSimulatorTransportTrust, protocolClasses: [AnyClass]? = nil) {
        router = AidenSimulatorSessionRouter(trust: AidenPinnedServerSessionDelegate(
            expectedHost: trust.host,
            expectedPort: trust.port,
            expectedFingerprint: trust.fingerprint,
            trustPolicy: trust.policy
        ))
        let configuration = URLSessionConfiguration.ephemeral
        if let protocolClasses { configuration.protocolClasses = protocolClasses }
        configuration.waitsForConnectivity = false
        configuration.timeoutIntervalForRequest = Self.idleTimeout
        configuration.timeoutIntervalForResource = 24 * 60 * 60
        configuration.httpCookieAcceptPolicy = .never
        configuration.httpShouldSetCookies = false
        configuration.urlCache = nil
        configuration.requestCachePolicy = .reloadIgnoringLocalCacheData
        let queue = OperationQueue()
        queue.maxConcurrentOperationCount = 1
        queue.qualityOfService = .userInitiated
        queue.name = "AidenSimulatorTransport"
        session = URLSession(configuration: configuration, delegate: router, delegateQueue: queue)
    }

    deinit {
        session.invalidateAndCancel()
    }

    func close() {
        session.invalidateAndCancel()
    }

    func makeFrameStream(
        request: URLRequest,
        onEvent: @escaping @Sendable (AidenSimulatorFrameStream.Event) -> Void
    ) -> AidenSimulatorFrameStream {
        AidenSimulatorFrameStream(session: session, router: router, request: request, onEvent: onEvent)
    }

    func makeInputSocket(
        request: URLRequest,
        onEvent: @escaping @Sendable (AidenSimulatorInputSocket.Event) -> Void
    ) -> AidenSimulatorInputSocket {
        AidenSimulatorInputSocket(session: session, router: router, request: request, onEvent: onEvent)
    }
}

protocol AidenSimulatorFrameSource: AnyObject {
    func start()
    func cancel()
}

protocol AidenSimulatorInputChannel: AnyObject {
    func start()
    func send(_ message: Data)
    func close()
}

/// What one viewer session opens its stream and input socket through.
protocol AidenSimulatorViewerTransport: AnyObject {
    func openFrames(
        request: URLRequest,
        onEvent: @escaping @Sendable (AidenSimulatorFrameStream.Event) -> Void
    ) -> any AidenSimulatorFrameSource
    func openInput(
        request: URLRequest,
        onEvent: @escaping @Sendable (AidenSimulatorInputSocket.Event) -> Void
    ) -> any AidenSimulatorInputChannel
    func close()
}

extension AidenSimulatorFrameStream: AidenSimulatorFrameSource {}
extension AidenSimulatorInputSocket: AidenSimulatorInputChannel {}

extension AidenSimulatorTransport: AidenSimulatorViewerTransport {
    func openFrames(
        request: URLRequest,
        onEvent: @escaping @Sendable (AidenSimulatorFrameStream.Event) -> Void
    ) -> any AidenSimulatorFrameSource {
        makeFrameStream(request: request, onEvent: onEvent)
    }

    func openInput(
        request: URLRequest,
        onEvent: @escaping @Sendable (AidenSimulatorInputSocket.Event) -> Void
    ) -> any AidenSimulatorInputChannel {
        makeInputSocket(request: request, onEvent: onEvent)
    }
}

/// Per-task callbacks routed by the transport's session delegate.
protocol AidenSimulatorTaskReceiver: AnyObject, Sendable {
    func didReceive(response: URLResponse) -> URLSession.ResponseDisposition
    func didReceive(data: Data)
    func didOpenSocket()
    func didCloseSocket(code: Int)
    func didComplete(task: URLSessionTask, error: Error?)
}

extension AidenSimulatorTaskReceiver {
    func didReceive(response: URLResponse) -> URLSession.ResponseDisposition { .allow }
    func didReceive(data: Data) {}
    func didOpenSocket() {}
    func didCloseSocket(code: Int) {}
}

final class AidenSimulatorSessionRouter: NSObject, URLSessionDataDelegate, URLSessionWebSocketDelegate,
    @unchecked Sendable {
    private let trust: AidenPinnedServerSessionDelegate
    private let lock = NSLock()
    private var receivers: [Int: any AidenSimulatorTaskReceiver] = [:]

    init(trust: AidenPinnedServerSessionDelegate) {
        self.trust = trust
    }

    func register(_ receiver: any AidenSimulatorTaskReceiver, for task: URLSessionTask) {
        lock.withLock { receivers[task.taskIdentifier] = receiver }
    }

    private func receiver(for task: URLSessionTask) -> (any AidenSimulatorTaskReceiver)? {
        lock.withLock { receivers[task.taskIdentifier] }
    }

    func urlSession(
        _ session: URLSession,
        didReceive challenge: URLAuthenticationChallenge,
        completionHandler: @escaping @Sendable (URLSession.AuthChallengeDisposition, URLCredential?) -> Void
    ) {
        trust.urlSession(session, didReceive: challenge, completionHandler: completionHandler)
    }

    func urlSession(
        _ session: URLSession,
        task: URLSessionTask,
        didReceive challenge: URLAuthenticationChallenge,
        completionHandler: @escaping @Sendable (URLSession.AuthChallengeDisposition, URLCredential?) -> Void
    ) {
        trust.urlSession(session, task: task, didReceive: challenge, completionHandler: completionHandler)
    }

    func urlSession(
        _ session: URLSession,
        task: URLSessionTask,
        willPerformHTTPRedirection response: HTTPURLResponse,
        newRequest request: URLRequest,
        completionHandler: @escaping @Sendable (URLRequest?) -> Void
    ) {
        // The relay never redirects; refuse rather than re-send the bearer.
        completionHandler(nil)
    }

    func urlSession(
        _ session: URLSession,
        dataTask: URLSessionDataTask,
        didReceive response: URLResponse,
        completionHandler: @escaping @Sendable (URLSession.ResponseDisposition) -> Void
    ) {
        completionHandler(receiver(for: dataTask)?.didReceive(response: response) ?? .cancel)
    }

    func urlSession(_ session: URLSession, dataTask: URLSessionDataTask, didReceive data: Data) {
        receiver(for: dataTask)?.didReceive(data: data)
    }

    func urlSession(
        _ session: URLSession,
        webSocketTask: URLSessionWebSocketTask,
        didOpenWithProtocol protocol: String?
    ) {
        receiver(for: webSocketTask)?.didOpenSocket()
    }

    func urlSession(
        _ session: URLSession,
        webSocketTask: URLSessionWebSocketTask,
        didCloseWith closeCode: URLSessionWebSocketTask.CloseCode,
        reason: Data?
    ) {
        receiver(for: webSocketTask)?.didCloseSocket(code: closeCode.rawValue)
    }

    func urlSession(_ session: URLSession, task: URLSessionTask, didCompleteWithError error: Error?) {
        let receiver = lock.withLock { receivers.removeValue(forKey: task.taskIdentifier) }
        receiver?.didComplete(task: task, error: error)
    }
}

/// Holds at most one JPEG waiting for the decoder. A frame offered while a
/// decode runs replaces the waiting one, so the viewer never falls behind.
struct AidenLatestFrameMailbox {
    private(set) var pending: Data?
    private(set) var isDecoding = false

    /// Returns true when the caller should start a decode pass.
    mutating func offer(_ frame: Data) -> Bool {
        pending = frame
        guard !isDecoding else { return false }
        isDecoding = true
        return true
    }

    /// The next frame to decode, or nil when the pass is over.
    mutating func take() -> Data? {
        guard let frame = pending else {
            isDecoding = false
            return nil
        }
        pending = nil
        return frame
    }
}

/// Hands decoded frames to the main thread one at a time. Only one main-queue
/// hop is outstanding; a frame decoded while it waits replaces the older one,
/// so a stalled main thread holds at most one full-size image, not a backlog.
final class AidenLatestFrameSlot<Frame>: @unchecked Sendable {
    private let lock = NSLock()
    private var latest: Frame?
    private var hopPending = false

    /// Stores `frame` as the newest. Returns true when the caller must schedule
    /// the hop that will `take()` it; false when one is already on its way.
    func offer(_ frame: Frame) -> Bool {
        lock.withLock {
            latest = frame
            guard !hopPending else { return false }
            hopPending = true
            return true
        }
    }

    /// Called by the hop: the newest frame, after which the next offer schedules a new hop.
    func take() -> Frame? {
        lock.withLock {
            hopPending = false
            defer { latest = nil }
            return latest
        }
    }
}

/// Decodes JPEGs on a background queue, newest first, dropping stale frames.
final class AidenSimulatorFrameDecoder: @unchecked Sendable {
    private let queue = DispatchQueue(label: "AidenSimulatorFrameDecoder", qos: .userInitiated)
    private let lock = NSLock()
    private var mailbox = AidenLatestFrameMailbox()
    private let output: @Sendable (CGImage) -> Void

    init(output: @escaping @Sendable (CGImage) -> Void) {
        self.output = output
    }

    func submit(_ jpeg: Data) {
        guard lock.withLock({ mailbox.offer(jpeg) }) else { return }
        queue.async { [self] in
            while let next = lock.withLock({ mailbox.take() }) {
                if let image = Self.decode(next) { output(image) }
            }
        }
    }

    static func decode(_ jpeg: Data) -> CGImage? {
        guard let source = CGImageSourceCreateWithData(
            jpeg as CFData,
            [kCGImageSourceShouldCache: false] as CFDictionary
        ) else { return nil }
        return CGImageSourceCreateImageAtIndex(
            source,
            0,
            [kCGImageSourceShouldCacheImmediately: true] as CFDictionary
        )
    }
}

enum AidenSimulatorStreamFailure: Error, Equatable, Sendable {
    /// HTTP 401/403: the credential or `simulators:mobile` grant was refused.
    case refused
    /// HTTP 404: sharing is off or the device is no longer listed.
    case notFound
    /// HTTP 429: the relay's per-device handle limit.
    case capacity
    case status(Int)
    case partTooLarge
    case disconnected

    init(httpStatus: Int) {
        switch httpStatus {
        case 401, 403: self = .refused
        case 404: self = .notFound
        case 429: self = .capacity
        default: self = .status(httpStatus)
        }
    }
}

/// One stream's connection, used once and never reopened. The parser and the
/// decoder are the stream's: a part can be megabytes.
struct AidenSimulatorFrameStreamMachine: Equatable, Sendable {
    enum State: Equatable, Sendable {
        case ready
        case connecting
        case receiving
        /// The connection is gone, with a frame maybe still decoding.
        case dropped
        case finished
    }

    enum Event: Equatable, Sendable {
        case start
        case refused(AidenSimulatorStreamFailure)
        case bytes
        case unreadable
        case frame
        case completed
        case cancel
    }

    enum Effect: Equatable, Sendable {
        case connect
        case disconnect
        case reportReceiving
        case reportFrame
        case reportFailure(AidenSimulatorStreamFailure)
    }

    private(set) var state: State = .ready

    mutating func handle(_ event: Event) -> [Effect] {
        switch (event, state) {
        case (.start, .ready):
            state = .connecting
            return [.connect]
        case (.refused(let failure), .connecting):
            state = .finished
            return [.reportFailure(failure), .disconnect]
        case (.bytes, .connecting):
            state = .receiving
            return [.reportReceiving]
        case (.bytes, .receiving):
            return []
        case (.unreadable, .receiving):
            state = .finished
            return [.reportFailure(.partTooLarge), .disconnect]
        case (.frame, .receiving), (.frame, .dropped):
            return [.reportFrame]
        case (.completed, .connecting), (.completed, .receiving):
            state = .dropped
            return [.reportFailure(.disconnected)]
        case (.cancel, .ready), (.cancel, .connecting), (.cancel, .receiving), (.cancel, .dropped):
            state = .finished
            return [.disconnect]

        // The connection and the decoder are still winding down.
        case (.refused, .finished), (.bytes, .finished), (.unreadable, .finished), (.frame, .finished),
             (.completed, .finished), (.cancel, .finished):
            return []

        case (.start, .connecting), (.start, .receiving), (.start, .dropped), (.start, .finished),
             (.refused, .ready), (.refused, .receiving), (.refused, .dropped),
             (.bytes, .ready), (.bytes, .dropped),
             (.unreadable, .ready), (.unreadable, .connecting), (.unreadable, .dropped),
             (.frame, .ready), (.frame, .connecting),
             (.completed, .ready), (.completed, .dropped):
            AidenMachineTrace.refused(event, in: state, by: Self.self)
            return []
        }
    }
}

/// The MJPEG stream of one device: parses parts on the session's delegate
/// queue and hands only the newest JPEG to the background decoder.
final class AidenSimulatorFrameStream: AidenSimulatorTaskReceiver, @unchecked Sendable {
    enum Event: Sendable {
        /// The first body bytes arrived, so screen capture is running and the
        /// input socket may connect.
        case receiving
        case frame(CGImage)
        case failed(AidenSimulatorStreamFailure)
    }

    private let session: URLSession
    private let router: AidenSimulatorSessionRouter
    private let request: URLRequest
    private let onEvent: @Sendable (Event) -> Void
    private let lock = NSLock()
    private var task: URLSessionDataTask?
    private var parser = AidenMJPEGMultipartParser()
    private var machine = AidenSimulatorFrameStreamMachine()
    private lazy var decoder = AidenSimulatorFrameDecoder { [weak self] image in
        self?.send(.frame, image: image)
    }

    fileprivate init(
        session: URLSession,
        router: AidenSimulatorSessionRouter,
        request: URLRequest,
        onEvent: @escaping @Sendable (Event) -> Void
    ) {
        self.session = session
        self.router = router
        self.request = request
        self.onEvent = onEvent
    }

    func start() { send(.start) }

    func cancel() { send(.cancel) }

    private func send(_ event: AidenSimulatorFrameStreamMachine.Event, image: CGImage? = nil) {
        for effect in lock.withLock({ machine.handle(event) }) {
            switch effect {
            case .connect:
                let task = session.dataTask(with: request)
                lock.withLock { self.task = task }
                router.register(self, for: task)
                task.resume()
            case .disconnect: lock.withLock { task }?.cancel()
            case .reportReceiving: onEvent(.receiving)
            case .reportFrame: if let image { onEvent(.frame(image)) }
            case .reportFailure(let failure): onEvent(.failed(failure))
            }
        }
    }

    func didReceive(response: URLResponse) -> URLSession.ResponseDisposition {
        guard let http = response as? HTTPURLResponse else {
            send(.refused(.disconnected))
            return .cancel
        }
        guard http.statusCode == 200 else {
            send(.refused(AidenSimulatorStreamFailure(httpStatus: http.statusCode)))
            return .cancel
        }
        let boundary = AidenMJPEGMultipartParser.boundary(
            fromContentType: http.value(forHTTPHeaderField: "Content-Type")
        )
        lock.withLock { parser = AidenMJPEGMultipartParser(boundary: boundary) }
        return .allow
    }

    func didReceive(data: Data) {
        send(.bytes)
        guard let frames = lock.withLock({ try? parser.append(data) }) else {
            send(.unreadable)
            return
        }
        // Only the newest complete frame of a chunk is worth decoding.
        if let latest = frames.last { decoder.submit(latest) }
    }

    func didComplete(task: URLSessionTask, error: Error?) {
        send(.completed)
    }
}

/// One input socket's connection, used once and never reopened.
struct AidenSimulatorInputSocketMachine: Equatable, Sendable {
    enum State: Equatable, Sendable {
        case ready
        case connecting
        case open
        /// The helper said why it's closing; the connection hasn't ended yet.
        case closing(code: Int)
        case closed
    }

    enum Event: Equatable, Sendable {
        case start
        case opened
        case screen(AidenSimulatorScreenConfig)
        case peerClosed(code: Int)
        case completed(httpStatus: Int?)
        case close
    }

    enum Effect: Equatable, Sendable {
        case connect
        case turnHardwareKeyboardOff
        case disconnect
        case reportConnected
        case reportScreen(AidenSimulatorScreenConfig)
        case reportClosed(code: Int?, httpStatus: Int?)
    }

    private(set) var state: State = .ready

    mutating func handle(_ event: Event) -> [Effect] {
        switch (event, state) {
        case (.start, .ready):
            state = .connecting
            return [.connect]
        case (.opened, .connecting):
            state = .open
            return [.turnHardwareKeyboardOff, .reportConnected]
        // A message can be handed over before the notice that the socket opened.
        case (.screen(let screen), .connecting), (.screen(let screen), .open), (.screen(let screen), .closing):
            return [.reportScreen(screen)]
        case (.peerClosed(let code), .connecting), (.peerClosed(let code), .open):
            state = .closing(code: code)
            return []
        case (.completed(let status), .connecting), (.completed(let status), .open):
            state = .closed
            return [.reportClosed(code: nil, httpStatus: status)]
        case (.completed(let status), .closing(let code)):
            state = .closed
            return [.reportClosed(code: code, httpStatus: status)]
        // Closing it from here isn't news to whoever asked.
        case (.close, .ready), (.close, .connecting), (.close, .open), (.close, .closing):
            state = .closed
            return [.disconnect]

        // The connection is still winding down.
        case (.opened, .closed), (.screen, .closed), (.peerClosed, .closed), (.completed, .closed), (.close, .closed):
            return []

        case (.start, .connecting), (.start, .open), (.start, .closing), (.start, .closed),
             (.opened, .ready), (.opened, .open), (.opened, .closing),
             (.screen, .ready), (.peerClosed, .ready), (.peerClosed, .closing), (.completed, .ready):
            AidenMachineTrace.refused(event, in: state, by: Self.self)
            return []
        }
    }
}

/// The helper input socket of one device.
final class AidenSimulatorInputSocket: AidenSimulatorTaskReceiver, @unchecked Sendable {
    enum Event: Sendable {
        case connected
        case screen(AidenSimulatorScreenConfig)
        case closed(closeCode: Int?, httpStatus: Int?)
    }

    private let session: URLSession
    private let router: AidenSimulatorSessionRouter
    private let request: URLRequest
    private let onEvent: @Sendable (Event) -> Void
    private let lock = NSLock()
    private var task: URLSessionWebSocketTask?
    private var machine = AidenSimulatorInputSocketMachine()

    fileprivate init(
        session: URLSession,
        router: AidenSimulatorSessionRouter,
        request: URLRequest,
        onEvent: @escaping @Sendable (Event) -> Void
    ) {
        self.session = session
        self.router = router
        self.request = request
        self.onEvent = onEvent
    }

    func start() { handle(.start) }

    func send(_ message: Data) {
        let task = lock.withLock { machine.state == .open ? self.task : nil }
        task?.send(.data(message)) { _ in }
    }

    func close() { handle(.close) }

    private func handle(_ event: AidenSimulatorInputSocketMachine.Event) {
        for effect in lock.withLock({ machine.handle(event) }) {
            switch effect {
            case .connect:
                let task = session.webSocketTask(with: request)
                task.maximumMessageSize = 64 * 1_024
                lock.withLock { self.task = task }
                router.register(self, for: task)
                task.resume()
                receive(on: task)
            case .turnHardwareKeyboardOff:
                lock.withLock { task }?
                    .send(.data(AidenSimulatorHelperMessage.hardwareKeyboard(enabled: false))) { _ in }
            case .disconnect: lock.withLock { task }?.cancel(with: .normalClosure, reason: nil)
            case .reportConnected: onEvent(.connected)
            case .reportScreen(let screen): onEvent(.screen(screen))
            case .reportClosed(let code, let status): onEvent(.closed(closeCode: code, httpStatus: status))
            }
        }
    }

    private func receive(on task: URLSessionWebSocketTask) {
        task.receive { [weak self] result in
            guard let self, case .success(let message) = result else { return }
            if case .data(let data) = message,
               let screen = AidenSimulatorHelperMessage.screenConfig(from: data) {
                handle(.screen(screen))
            }
            guard lock.withLock({ self.machine.state != .closed }) else { return }
            receive(on: task)
        }
    }

    func didOpenSocket() { handle(.opened) }

    func didCloseSocket(code: Int) { handle(.peerClosed(code: code)) }

    func didComplete(task: URLSessionTask, error: Error?) {
        handle(.completed(httpStatus: (task.response as? HTTPURLResponse)?.statusCode))
    }
}
