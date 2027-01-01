import Foundation
import Network

/// The device's network reachability as stream recovery sees it.
///
/// Only a path the system positively reports as unsatisfied counts as
/// offline; an unknown or not-yet-reported path counts as available, so a
/// missing signal never blocks a reconnect.
@MainActor
protocol AidenNetworkPathSource: AnyObject {
    var isNetworkAvailable: Bool { get }
    /// Suspends until availability equals `available`, returning at once when
    /// it already does. Throws `CancellationError` when the task is cancelled.
    func waitUntil(available: Bool) async throws
}

/// Primary network route identity derived from `NWPath`: the highest-priority
/// available interface (name + type) and the sorted gateway endpoint
/// descriptions. Secondary interface blips (such as cellular or VPN interfaces
/// appearing behind an unchanged primary Wi-Fi route) leave this signature
/// unchanged, while primary interface handovers and Wi-Fi gateway changes
/// produce a distinct value.
struct AidenNetworkRouteSignature: Equatable, Sendable {
    struct InterfaceDescriptor: Equatable, Sendable {
        let name: String
        let type: String
    }

    let primaryInterfaceName: String
    let primaryInterfaceType: String
    let gateways: [String]

    init(primaryInterfaceName: String, primaryInterfaceType: String, gateways: [String] = []) {
        self.primaryInterfaceName = primaryInterfaceName
        self.primaryInterfaceType = primaryInterfaceType
        self.gateways = Array(Set(gateways)).sorted()
    }

    init?(availableInterfaces: [InterfaceDescriptor], gateways: [String] = []) {
        guard let primary = availableInterfaces.first, !primary.name.isEmpty else {
            return nil
        }
        self.init(
            primaryInterfaceName: primary.name,
            primaryInterfaceType: primary.type,
            gateways: gateways
        )
    }

    init?(path: NWPath) {
        guard path.status != .unsatisfied else { return nil }
        let descriptors = path.availableInterfaces.map {
            InterfaceDescriptor(name: $0.name, type: Self.typeName($0.type))
        }
        self.init(
            availableInterfaces: descriptors,
            gateways: path.gateways.map { String(describing: $0) }
        )
    }

    private static func typeName(_ type: NWInterface.InterfaceType) -> String {
        switch type {
        case .wifi: return "wifi"
        case .cellular: return "cellular"
        case .wiredEthernet: return "wiredEthernet"
        case .loopback: return "loopback"
        case .other: return "other"
        @unknown default: return "unknown"
        }
    }
}

/// Coalesces rapid primary-route flaps on the main actor before notifying
/// listeners.
@MainActor
final class AidenInterfaceSwitchDebouncer {
    static let defaultDelay: Duration = .milliseconds(500)

    private let delay: Duration
    private let sleep: @MainActor (Duration) async throws -> Void
    private var pendingTask: Task<Void, Never>?

    init(
        delay: Duration = AidenInterfaceSwitchDebouncer.defaultDelay,
        sleep: @escaping @MainActor (Duration) async throws -> Void = { try await Task.sleep(for: $0) }
    ) {
        self.delay = delay
        self.sleep = sleep
    }

    deinit {
        pendingTask?.cancel()
    }

    func schedule(_ action: @escaping @MainActor () -> Void) {
        pendingTask?.cancel()
        let delay = delay
        let sleep = sleep
        pendingTask = Task { @MainActor [weak self] in
            do {
                try await sleep(delay)
            } catch {
                return
            }
            guard let self, !Task.isCancelled else { return }
            self.pendingTask = nil
            action()
        }
    }

    func cancel() {
        pendingTask?.cancel()
        pendingTask = nil
    }
}

/// Main-actor availability state plus its waiters. The production path
/// monitor feeds it; tests drive it directly through `setAvailable(_:)`.
@MainActor
final class AidenNetworkAvailability: AidenNetworkPathSource {
    private(set) var isNetworkAvailable: Bool
    /// Low Data Mode: optional background reads such as transcript prefetch
    /// stay off while the system asks apps to save data.
    private(set) var isConstrained = false
    private var waiters: [UUID: (available: Bool, continuation: CheckedContinuation<Void, Error>)] = [:]

    init(isNetworkAvailable: Bool = true) {
        self.isNetworkAvailable = isNetworkAvailable
    }

    func setAvailable(_ available: Bool) {
        // Repeated identical paths change nothing and wake nobody.
        guard available != isNetworkAvailable else { return }
        isNetworkAvailable = available
        let ready = waiters.filter { $0.value.available == available }
        for (id, waiter) in ready {
            waiters[id] = nil
            waiter.continuation.resume()
        }
    }

    func setConstrained(_ constrained: Bool) {
        isConstrained = constrained
    }

    func waitUntil(available: Bool) async throws {
        try Task.checkCancellation()
        if isNetworkAvailable == available { return }
        let id = UUID()
        try await withTaskCancellationHandler {
            try await withCheckedThrowingContinuation { (continuation: CheckedContinuation<Void, Error>) in
                MainActor.assumeIsolated {
                    if Task.isCancelled {
                        continuation.resume(throwing: CancellationError())
                    } else if isNetworkAvailable == available {
                        continuation.resume()
                    } else {
                        waiters[id] = (available, continuation)
                    }
                }
            }
        } onCancel: {
            Task { @MainActor [weak self] in self?.cancelWaiter(id) }
        }
    }

    private func cancelWaiter(_ id: UUID) {
        guard let waiter = waiters.removeValue(forKey: id) else { return }
        waiter.continuation.resume(throwing: CancellationError())
    }
}

/// The route the phone is on, and whether its listeners still have to hear of it.
struct AidenNetworkRouteMachine: Equatable, Sendable {
    typealias Route = AidenNetworkRouteSignature
    typealias DebounceID = Int

    enum State: Equatable, Sendable {
        /// No route seen yet.
        case unknown
        case settled(Route)
        /// On a new route listeners hear of once it has held.
        case switching(to: Route, DebounceID)
        /// The last route seen, and nothing reaches it now.
        case offline(Route?)
        /// Went offline on a new route before listeners heard of it. They are
        /// told once a path is back, whichever route it takes.
        case offlineOwingSwitch(Route)
    }

    enum Event: Equatable, Sendable {
        /// Nil when the path works but its route can't be read.
        case satisfied(Route?)
        case unsatisfied
        case debounceElapsed(DebounceID)
    }

    enum Effect: Equatable, Sendable {
        case notifyPathChanged
        case startDebounce(DebounceID)
        case cancelDebounce
        case notifySwitched
    }

    private(set) var state: State = .unknown
    private var lastDebounceID: DebounceID = 0

    mutating func handle(_ event: Event) -> [Effect] {
        switch (event, state) {
        case (.satisfied(let route), .unknown), (.satisfied(let route), .offline(nil)):
            state = route.map(State.settled) ?? .unknown
            return [.notifyPathChanged]
        case (.satisfied(let route), .settled(let last)), (.satisfied(let route), .offline(let last?)):
            guard let route, route != last else {
                state = .settled(last)
                return [.notifyPathChanged]
            }
            return [.notifyPathChanged] + startSwitch(to: route)
        case (.satisfied(let route), .offlineOwingSwitch(let last)):
            return [.notifyPathChanged] + startSwitch(to: route ?? last)
        case (.satisfied(let route), .switching(let next, _)):
            guard let route, route != next else { return [.notifyPathChanged] }
            return [.notifyPathChanged] + startSwitch(to: route)

        case (.unsatisfied, .unknown):
            state = .offline(nil)
            return []
        case (.unsatisfied, .settled(let route)):
            state = .offline(route)
            return []
        case (.unsatisfied, .switching(let route, _)):
            state = .offlineOwingSwitch(route)
            return [.cancelDebounce]
        case (.unsatisfied, .offline), (.unsatisfied, .offlineOwingSwitch):
            return []

        case (.debounceElapsed(let id), .switching(let route, let current)) where id == current:
            state = .settled(route)
            return [.notifySwitched]
        case (.debounceElapsed, _):
            return []
        }
    }

    private mutating func startSwitch(to route: Route) -> [Effect] {
        lastDebounceID += 1
        state = .switching(to: route, lastDebounceID)
        return [.startDebounce(lastDebounceID)]
    }
}

/// Process-wide `NWPathMonitor` that publishes into `AidenNetworkAvailability`.
@MainActor
final class AidenNetworkPathMonitor {
    static let shared = AidenNetworkPathMonitor()

    let availability = AidenNetworkAvailability()
    private let monitor = NWPathMonitor()
    private var route = AidenNetworkRouteMachine()
    private let interfaceSwitchDebouncer: AidenInterfaceSwitchDebouncer
    private var pathChangeListeners: [UUID: AsyncStream<Void>.Continuation] = [:]
    private var interfaceSwitchListeners: [UUID: AsyncStream<Void>.Continuation] = [:]

    private init() {
        interfaceSwitchDebouncer = AidenInterfaceSwitchDebouncer()
        // Deliver on the main queue and apply synchronously: hopping through
        // unstructured Tasks would not keep rapid path changes in order, so a
        // stale "unsatisfied" could land after a newer "satisfied".
        monitor.pathUpdateHandler = { [weak self] path in
            let available = path.status != .unsatisfied
            let constrained = path.isConstrained
            let signature = AidenNetworkRouteSignature(path: path)
            MainActor.assumeIsolated {
                self?.handlePathUpdate(
                    available: available,
                    constrained: constrained,
                    signature: signature
                )
            }
        }
        monitor.start(queue: .main)
    }

    #if DEBUG
    /// A monitor that never watches the system's path; tests feed it updates.
    init(debouncer: AidenInterfaceSwitchDebouncer) {
        interfaceSwitchDebouncer = debouncer
    }
    #endif

    func handlePathUpdate(
        available: Bool,
        constrained: Bool,
        signature: AidenNetworkRouteSignature?
    ) {
        availability.setAvailable(available)
        availability.setConstrained(constrained)
        send(available ? .satisfied(signature) : .unsatisfied)
    }

    private func send(_ event: AidenNetworkRouteMachine.Event) {
        for effect in route.handle(event) {
            switch effect {
            case .notifyPathChanged:
                pathChangeListeners.values.forEach { $0.yield() }
            case .startDebounce(let id):
                interfaceSwitchDebouncer.schedule { [weak self] in self?.send(.debounceElapsed(id)) }
            case .cancelDebounce:
                interfaceSwitchDebouncer.cancel()
            case .notifySwitched:
                interfaceSwitchListeners.values.forEach { $0.yield() }
            }
        }
    }

    /// Yields each time the path changes to one that may reach somewhere new:
    /// a network returning, or Wi-Fi handing over to cellular. A path going
    /// away reaches nothing, so it yields nothing.
    func pathChanges() -> AsyncStream<Void> {
        let (stream, continuation) = AsyncStream<Void>.makeStream(bufferingPolicy: .bufferingNewest(1))
        let id = UUID()
        pathChangeListeners[id] = continuation
        continuation.onTermination = { [weak self] _ in
            Task { @MainActor in self?.pathChangeListeners[id] = nil }
        }
        return stream
    }

    /// Yields only when the active satisfied interface signature changes
    /// (for example Wi-Fi ↔ cellular or Tailscale tunnel handover), so
    /// already-connected hosts can silently revalidate and active SSE streams
    /// can wake immediately without waiting for TCP timeouts.
    func interfaceSwitches() -> AsyncStream<Void> {
        let (stream, continuation) = AsyncStream<Void>.makeStream(bufferingPolicy: .bufferingNewest(1))
        let id = UUID()
        interfaceSwitchListeners[id] = continuation
        continuation.onTermination = { [weak self] _ in
            Task { @MainActor in self?.interfaceSwitchListeners[id] = nil }
        }
        return stream
    }
}

enum AidenStreamRecoveryDecision: Equatable {
    /// Park without probing, warning, or spending backoff until the path returns.
    case waitForNetwork
    /// Ask the Mac for the stream's status before deciding.
    case probeStatus
    /// Sleep the jittered delay for this attempt, then reopen the stream.
    case backoff(attempt: Int)
}

/// The reconnect decision table shared with Android's `AidenStreamRecoveryPolicy`.
///
/// | Event                          | Offline          | Online                     |
/// |--------------------------------|------------------|----------------------------|
/// | Event stream failed            | waitForNetwork   | probeStatus                |
/// | Status probe failed            | waitForNetwork   | backoff(attempt), attempt+1|
/// | Path dropped during a backoff  | refund attempt, waitForNetwork               |
/// | Healthy event or status        | attempt reset to 0                           |
///
/// Network return reopens the stream from its last applied sequence through
/// the one consumer loop, so a flapping path cannot start a second stream.
struct AidenStreamRecoveryPolicy: Equatable {
    private(set) var retryAttempt = 0

    func afterStreamFailure(isNetworkAvailable: Bool) -> AidenStreamRecoveryDecision {
        isNetworkAvailable ? .probeStatus : .waitForNetwork
    }

    mutating func afterProbeFailure(isNetworkAvailable: Bool) -> AidenStreamRecoveryDecision {
        guard isNetworkAvailable else { return .waitForNetwork }
        defer { retryAttempt += 1 }
        return .backoff(attempt: retryAttempt)
    }

    /// A backoff the path cut short never reached its reconnect, so it does
    /// not count toward the growing delay.
    mutating func backoffInterruptedByNetworkLoss() {
        retryAttempt = max(0, retryAttempt - 1)
    }

    mutating func recordHealthy() {
        retryAttempt = 0
    }
}

/// Runs the decision table's waits against an injected path source and
/// sleeper. The chat stream consumer owns one value per stream, so every
/// reconnect it triggers is the consumer's own single-flight next iteration.
@MainActor
struct AidenStreamNetworkRecovery {
    enum ProbeFailureOutcome: Equatable {
        /// The path was offline (or dropped mid-backoff) and has returned.
        case networkReturned
        /// The backoff delay elapsed while online.
        case backoffElapsed
    }

    let path: AidenNetworkPathSource
    private(set) var policy = AidenStreamRecoveryPolicy()
    private let sleep: @MainActor (Int) async throws -> Void
    private let delayMilliseconds: (Int) -> Int
    private let nowMilliseconds: @MainActor () -> Double
    private static let clockOrigin = ContinuousClock.now

    init(
        path: AidenNetworkPathSource,
        sleep: @escaping @MainActor (Int) async throws -> Void = { try await Task.sleep(for: .milliseconds($0)) },
        delayMilliseconds: @escaping (Int) -> Int = { AidenTerminalReconciliation.retryDelayMilliseconds(attempt: $0) },
        nowMilliseconds: @escaping @MainActor () -> Double = {
            let elapsed = clockOrigin.duration(to: .now).components
            return Double(elapsed.seconds) * 1_000 + Double(elapsed.attoseconds) / 1e15
        }
    ) {
        self.path = path
        self.sleep = sleep
        self.delayMilliseconds = delayMilliseconds
        self.nowMilliseconds = nowMilliseconds
    }

    mutating func recordHealthy() { policy.recordHealthy() }

    /// The wait a 429 asked for (`details.retryAfterSeconds`, else the
    /// `Retry-After` header, clamped), or 0 for any other failure.
    nonisolated static func serverRequestedDelayMilliseconds(after error: Error) -> Int {
        guard let seconds = (error as? AidenRemoteClientError)?.serverRetryAfterSeconds else { return 0 }
        return seconds * 1_000
    }

    /// Whether a stream failure now would park until the path returns.
    var parksAfterStreamFailure: Bool {
        policy.afterStreamFailure(isNetworkAvailable: path.isNetworkAvailable) == .waitForNetwork
    }

    /// After the event stream fails. Returns `true` when the caller should
    /// probe status, or `false` after parking offline until the path returned,
    /// in which case the caller reopens the stream directly.
    func shouldProbeAfterStreamFailure(onWaiting: (Bool) async -> Void) async throws -> Bool {
        guard parksAfterStreamFailure else { return true }
        try await park(onWaiting: onWaiting)
        return false
    }

    /// After the status probe fails. `onBackoff` runs before an online backoff
    /// sleep (the caller's warning); offline parking never calls it. A server
    /// that asked for a longer wait (a retryable 429's `Retry-After`) passes it
    /// as `minimumDelayMilliseconds`, so the reconnect never comes sooner.
    mutating func recoverAfterProbeFailure(
        minimumDelayMilliseconds: Int = 0,
        onBackoff: () async -> Void,
        onWaiting: (Bool) async -> Void
    ) async throws -> ProbeFailureOutcome {
        let deadline = nowMilliseconds() + Double(max(0, minimumDelayMilliseconds))
        switch policy.afterProbeFailure(isNetworkAvailable: path.isNetworkAvailable) {
        case .waitForNetwork, .probeStatus:
            try await park(onWaiting: onWaiting)
            try await waitForServerDeadline(deadline, onWaiting: onWaiting)
            return .networkReturned
        case .backoff(let attempt):
            await onBackoff()
            let delay = max(delayMilliseconds(attempt), minimumDelayMilliseconds)
            if try await sleepUnlessNetworkLost(milliseconds: delay) {
                return .backoffElapsed
            }
            policy.backoffInterruptedByNetworkLoss()
            try await park(onWaiting: onWaiting)
            try await waitForServerDeadline(deadline, onWaiting: onWaiting)
            return .networkReturned
        }
    }

    private func waitForServerDeadline(_ deadline: Double, onWaiting: (Bool) async -> Void) async throws {
        while true {
            let remaining = Int(ceil(max(0, deadline - nowMilliseconds())))
            if remaining == 0 { break }
            if try await sleepUnlessNetworkLost(milliseconds: remaining) { break }
            try await park(onWaiting: onWaiting)
        }
        if !path.isNetworkAvailable { try await park(onWaiting: onWaiting) }
    }

    private func park(onWaiting: (Bool) async -> Void) async throws {
        await onWaiting(true)
        do {
            try await path.waitUntil(available: true)
        } catch {
            await onWaiting(false)
            throw error
        }
        await onWaiting(false)
    }

    /// Returns `true` when the delay elapsed, `false` when the path dropped first.
    private func sleepUnlessNetworkLost(milliseconds: Int) async throws -> Bool {
        let path = path
        let sleep = sleep
        let elapsed = await withTaskGroup(of: Bool?.self) { group -> Bool? in
            group.addTask { @MainActor in
                do { try await sleep(milliseconds) } catch { return Task.isCancelled ? nil : true }
                return true
            }
            group.addTask { @MainActor in
                do { try await path.waitUntil(available: false); return false } catch { return nil }
            }
            defer { group.cancelAll() }
            while let result = await group.next() {
                if let result { return result }
                if Task.isCancelled { return nil }
            }
            return nil
        }
        try Task.checkCancellation()
        guard let elapsed else { throw CancellationError() }
        return elapsed
    }
}
