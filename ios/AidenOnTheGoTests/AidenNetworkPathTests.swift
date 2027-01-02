import XCTest
@testable import AidenOnTheGo

@MainActor
final class AidenNetworkPathTests: XCTestCase {
    func testDecisionTableParksOfflineAndSpendsBackoffOnlyOnline() {
        var policy = AidenStreamRecoveryPolicy()
        XCTAssertEqual(policy.afterStreamFailure(isNetworkAvailable: false), .waitForNetwork)
        XCTAssertEqual(policy.afterStreamFailure(isNetworkAvailable: true), .probeStatus)

        XCTAssertEqual(policy.afterProbeFailure(isNetworkAvailable: false), .waitForNetwork)
        XCTAssertEqual(policy.afterProbeFailure(isNetworkAvailable: false), .waitForNetwork)
        XCTAssertEqual(policy.afterProbeFailure(isNetworkAvailable: true), .backoff(attempt: 0))
        XCTAssertEqual(policy.afterProbeFailure(isNetworkAvailable: true), .backoff(attempt: 1))

        policy.backoffInterruptedByNetworkLoss()
        XCTAssertEqual(policy.afterProbeFailure(isNetworkAvailable: true), .backoff(attempt: 1))

        policy.recordHealthy()
        XCTAssertEqual(policy.afterProbeFailure(isNetworkAvailable: true), .backoff(attempt: 0))
    }

    func testOfflineStreamFailureParksWithoutProbingThenReconnectsWhenOnline() async throws {
        let path = AidenNetworkAvailability(isNetworkAvailable: false)
        let sleeper = ManualSleeper()
        let recovery = AidenStreamNetworkRecovery(path: path, sleep: sleeper.sleep)
        let recorder = WaitRecorder()

        let parked = Task { try await recovery.shouldProbeAfterStreamFailure(onWaiting: recorder.record) }
        try await eventually { recorder.states == [true] }
        path.setAvailable(true)

        let shouldProbe = try await parked.value
        XCTAssertFalse(shouldProbe, "network return reopens the stream directly, without a status probe")
        XCTAssertEqual(recorder.states, [true, false])
        XCTAssertTrue(sleeper.requests.isEmpty)
        XCTAssertEqual(recovery.policy.retryAttempt, 0)

        let online = try await recovery.shouldProbeAfterStreamFailure(onWaiting: recorder.record)
        XCTAssertTrue(online)
        XCTAssertEqual(recorder.states, [true, false], "an online failure never reports waiting")
    }

    func testFlappingPathWakesTheParkedConsumerOnceAndNeverSpendsBackoff() async throws {
        let path = AidenNetworkAvailability(isNetworkAvailable: false)
        let sleeper = ManualSleeper()
        let recovery = AidenStreamNetworkRecovery(path: path, sleep: sleeper.sleep)
        let recorder = WaitRecorder()
        let wakes = Counter()

        let first = Task { [recovery] in
            let probe = try await recovery.shouldProbeAfterStreamFailure(onWaiting: recorder.record)
            wakes.value += 1
            return probe
        }
        try await eventually { recorder.states == [true] }
        // Online, offline, online, online before the parked consumer even runs.
        path.setAvailable(true)
        path.setAvailable(false)
        path.setAvailable(true)
        path.setAvailable(true)
        let firstProbe = try await first.value
        XCTAssertFalse(firstProbe)
        for _ in 0..<20 { await Task.yield() }
        XCTAssertEqual(wakes.value, 1, "one parked consumer reconnects once however often the path flaps")

        // The reopened stream fails again because the path dropped once more:
        // a probe failure while offline parks again instead of backing off.
        path.setAvailable(false)
        let second = Task { [recovery] in
            var recovery = recovery
            let outcome = try await recovery.recoverAfterProbeFailure(
                onBackoff: { XCTFail("no backoff while offline") },
                onWaiting: recorder.record
            )
            return (outcome, recovery.policy.retryAttempt)
        }
        try await eventually { recorder.states == [true, false, true] }
        path.setAvailable(true)
        let (outcome, attempt) = try await second.value
        XCTAssertEqual(outcome, .networkReturned)
        XCTAssertEqual(attempt, 0)
        XCTAssertTrue(sleeper.requests.isEmpty)
        XCTAssertEqual(recorder.states, [true, false, true, false])
    }

    func testPathDropDuringBackoffRefundsTheAttemptAndWaitsForNetwork() async throws {
        let path = AidenNetworkAvailability(isNetworkAvailable: true)
        let sleeper = ManualSleeper()
        let recovery = AidenStreamNetworkRecovery(
            path: path,
            sleep: sleeper.sleep,
            delayMilliseconds: { 1_000 * ($0 + 1) }
        )
        let recorder = WaitRecorder()
        let backoffs = Counter()

        let interrupted = Task { [recovery] in
            var recovery = recovery
            let outcome = try await recovery.recoverAfterProbeFailure(
                onBackoff: { backoffs.value += 1 },
                onWaiting: recorder.record
            )
            return (outcome, recovery)
        }
        try await eventually { sleeper.requests == [1_000] }
        XCTAssertEqual(backoffs.value, 1)
        path.setAvailable(false)
        try await eventually { recorder.states == [true] }
        XCTAssertTrue(sleeper.wasCancelled, "the backoff sleep ends as soon as the path drops")
        path.setAvailable(true)
        var (outcome, resumed) = try await interrupted.value
        XCTAssertEqual(outcome, .networkReturned)
        XCTAssertEqual(recorder.states, [true, false])
        XCTAssertEqual(resumed.policy.retryAttempt, 0, "the interrupted backoff is refunded")

        // The next online failure starts from the same first delay.
        sleeper.completesImmediately = true
        let next = try await resumed.recoverAfterProbeFailure(onBackoff: { backoffs.value += 1 }, onWaiting: recorder.record)
        XCTAssertEqual(next, .backoffElapsed)
        XCTAssertEqual(sleeper.requests, [1_000, 1_000])
    }

    func testOnlineProbeFailuresKeepGrowingTheBackoff() async throws {
        let path = AidenNetworkAvailability(isNetworkAvailable: true)
        let sleeper = ManualSleeper()
        sleeper.completesImmediately = true
        var recovery = AidenStreamNetworkRecovery(path: path, sleep: sleeper.sleep, delayMilliseconds: { 1_000 * ($0 + 1) })
        let recorder = WaitRecorder()
        for _ in 0..<3 {
            let outcome = try await recovery.recoverAfterProbeFailure(onBackoff: {}, onWaiting: recorder.record)
            XCTAssertEqual(outcome, .backoffElapsed)
        }
        XCTAssertEqual(sleeper.requests, [1_000, 2_000, 3_000])
        XCTAssertTrue(recorder.states.isEmpty)
        recovery.recordHealthy()
        _ = try await recovery.recoverAfterProbeFailure(onBackoff: {}, onWaiting: recorder.record)
        XCTAssertEqual(sleeper.requests.last, 1_000)
    }

    func testServerRequestedDelayIsAFloorUnderTheBackoff() async throws {
        let path = AidenNetworkAvailability(isNetworkAvailable: true)
        let sleeper = ManualSleeper()
        sleeper.completesImmediately = true
        var recovery = AidenStreamNetworkRecovery(path: path, sleep: sleeper.sleep, delayMilliseconds: { 1_000 * ($0 + 1) })
        let recorder = WaitRecorder()
        _ = try await recovery.recoverAfterProbeFailure(minimumDelayMilliseconds: 5_000, onBackoff: {}, onWaiting: recorder.record)
        _ = try await recovery.recoverAfterProbeFailure(minimumDelayMilliseconds: 0, onBackoff: {}, onWaiting: recorder.record)
        _ = try await recovery.recoverAfterProbeFailure(minimumDelayMilliseconds: 1_500, onBackoff: {}, onWaiting: recorder.record)
        // A busy server's delay is waited out; a longer backoff is kept.
        XCTAssertEqual(sleeper.requests, [5_000, 2_000, 3_000])
    }

    func testNetworkFlapPreservesServerRequestedDelay() async throws {
        let path = AidenNetworkAvailability(isNetworkAvailable: true)
        let sleeper = ManualSleeper()
        let recorder = WaitRecorder()
        let clock = Counter()
        let recovery = AidenStreamNetworkRecovery(
            path: path,
            sleep: sleeper.sleep,
            delayMilliseconds: { _ in 1_000 },
            nowMilliseconds: { Double(clock.value) }
        )
        let task = Task { [recovery] in
            var recovery = recovery
            return try await recovery.recoverAfterProbeFailure(
                minimumDelayMilliseconds: 5_000, onBackoff: {}, onWaiting: recorder.record
            )
        }
        try await eventually { sleeper.requests == [5_000] }
        clock.value = 400
        path.setAvailable(false)
        try await eventually { recorder.states == [true] }
        clock.value = 1_000
        path.setAvailable(true)
        try await eventually { sleeper.requests == [5_000, 4_000] }
        task.cancel()
        do {
            _ = try await task.value
            XCTFail("The server delay must still be awaited after the network returns")
        } catch is CancellationError {}
        XCTAssertEqual(recorder.states, [true, false])
    }

    func testOfflineTimeCountsTowardServerDelay() async throws {
        let path = AidenNetworkAvailability(isNetworkAvailable: false)
        let sleeper = ManualSleeper()
        sleeper.completesImmediately = true
        let recorder = WaitRecorder()
        let clock = Counter()
        let recovery = AidenStreamNetworkRecovery(path: path, sleep: sleeper.sleep, nowMilliseconds: { Double(clock.value) })
        let task = Task { [recovery] in
            var recovery = recovery
            return try await recovery.recoverAfterProbeFailure(
                minimumDelayMilliseconds: 5_000, onBackoff: {}, onWaiting: recorder.record
            )
        }
        try await eventually { recorder.states == [true] }
        clock.value = 1_000
        path.setAvailable(true)
        let outcome = try await task.value
        XCTAssertEqual(outcome, .networkReturned)
        XCTAssertEqual(sleeper.requests, [4_000])

        path.setAvailable(false)
        let second = Task { [recovery] in
            var recovery = recovery
            return try await recovery.recoverAfterProbeFailure(
                minimumDelayMilliseconds: 5_000, onBackoff: {}, onWaiting: recorder.record
            )
        }
        try await eventually { recorder.states == [true, false, true] }
        clock.value = 7_000
        path.setAvailable(true)
        let secondOutcome = try await second.value
        XCTAssertEqual(secondOutcome, .networkReturned)
        XCTAssertEqual(sleeper.requests, [4_000], "a long offline period consumes the server delay")
    }

    func testDeviceSleepCountsTowardServerDelay() async throws {
        let path = AidenNetworkAvailability(isNetworkAvailable: true)
        let sleeper = ManualSleeper()
        let recorder = WaitRecorder()
        let continuousClock = Counter()
        let recovery = AidenStreamNetworkRecovery(
            path: path,
            sleep: sleeper.sleep,
            delayMilliseconds: { _ in 1_000 },
            nowMilliseconds: { Double(continuousClock.value) }
        )
        let task = Task { [recovery] in
            var recovery = recovery
            return try await recovery.recoverAfterProbeFailure(
                minimumDelayMilliseconds: 5_000, onBackoff: {}, onWaiting: recorder.record
            )
        }
        try await eventually { sleeper.requests == [5_000] }
        path.setAvailable(false)
        try await eventually { recorder.states == [true] }
        continuousClock.value = 60_000 // simulated sleep, without advancing the sleeper
        path.setAvailable(true)
        let outcome = try await task.value
        XCTAssertEqual(outcome, .networkReturned)
        XCTAssertEqual(sleeper.requests, [5_000], "sleep consumed the deadline without another wait")
        XCTAssertEqual(recorder.states, [true, false])
    }

    func testNetworkLossDuringRemainingServerDelayParksAgain() async throws {
        let path = AidenNetworkAvailability(isNetworkAvailable: false)
        let recorder = WaitRecorder()
        let clock = Counter()
        let recovery = AidenStreamNetworkRecovery(
            path: path,
            sleep: { _ in path.setAvailable(false) },
            nowMilliseconds: { Double(clock.value) }
        )
        let task = Task { [recovery] in
            var recovery = recovery
            return try await recovery.recoverAfterProbeFailure(
                minimumDelayMilliseconds: 5_000, onBackoff: {}, onWaiting: recorder.record
            )
        }
        try await eventually { recorder.states == [true] }
        clock.value = 1_000
        path.setAvailable(true)
        try await eventually { recorder.states == [true, false, true] }
        path.setAvailable(true)
        let outcome = try await task.value
        XCTAssertEqual(outcome, .networkReturned)
        XCTAssertEqual(recorder.states, [true, false, true, false])
    }

    func testOnlyARateLimitAsksForAServerDelay() throws {
        func error(status: Int, json: String) throws -> Error {
            let envelope = try AidenRemoteJSONDecoder.decode(AidenRemoteErrorEnvelope.self, from: Data(json.utf8))
            return AidenRemoteClientError.server(statusCode: status, body: envelope.error)
        }
        let busy = try error(status: 429, json: #"{"error":{"code":"rate_limited","message":"Busy","requestId":"r","retryable":true,"details":{"retryAfterSeconds":5}}}"#)
        XCTAssertEqual(AidenStreamNetworkRecovery.serverRequestedDelayMilliseconds(after: busy), 5_000)
        let unavailable = try error(status: 503, json: #"{"error":{"code":"internal_error","message":"Down","requestId":"r","retryable":true,"details":{"retryAfterSeconds":5}}}"#)
        XCTAssertEqual(AidenStreamNetworkRecovery.serverRequestedDelayMilliseconds(after: unavailable), 0)
        XCTAssertEqual(AidenStreamNetworkRecovery.serverRequestedDelayMilliseconds(after: URLError(.timedOut)), 0)
    }

    func testCancellingAParkedConsumerEndsTheWaitAndClearsTheWaitingState() async throws {
        let path = AidenNetworkAvailability(isNetworkAvailable: false)
        let recovery = AidenStreamNetworkRecovery(path: path, sleep: { _ in })
        let recorder = WaitRecorder()
        let parked = Task { try await recovery.shouldProbeAfterStreamFailure(onWaiting: recorder.record) }
        try await eventually { recorder.states == [true] }
        parked.cancel()
        do {
            _ = try await parked.value
            XCTFail("a cancelled wait must not report a reconnect")
        } catch is CancellationError {}
        XCTAssertEqual(recorder.states, [true, false])
        XCTAssertFalse(path.isNetworkAvailable)
    }

    private func eventually(
        _ condition: () -> Bool,
        file: StaticString = #filePath,
        line: UInt = #line
    ) async throws {
        for _ in 0..<400 {
            if condition() { return }
            try await Task.sleep(for: .milliseconds(5))
        }
        XCTFail("condition not met", file: file, line: line)
    }

    // MARK: - Telling listeners the route changed

    private let wifi = AidenNetworkRouteSignature(primaryInterfaceName: "en0", primaryInterfaceType: "wifi", gateways: ["192.168.1.1"])
    private let cellular = AidenNetworkRouteSignature(primaryInterfaceName: "pdp_ip0", primaryInterfaceType: "cellular")

    func testANewRouteIsReportedOnceItHasHeld() async throws {
        let routes = RouteMonitorHarness()
        routes.satisfied(wifi)
        routes.satisfied(wifi)
        routes.satisfied(nil)
        try await settle()
        XCTAssertEqual(routes.debounces, 0, "the first route, the same one and an unreadable one aren't a switch")

        routes.satisfied(cellular)
        try await eventually { routes.isDebouncing }
        XCTAssertEqual(routes.switches.value, 0)
        routes.elapse()
        try await eventually { routes.switches.value == 1 }

        routes.satisfied(cellular)
        try await settle()
        XCTAssertEqual(routes.debounces, 1)
    }

    func testAnotherUpdateOnTheNewRouteLeavesTheDebounceRunning() async throws {
        let routes = RouteMonitorHarness()
        routes.satisfied(wifi)
        routes.satisfied(cellular)
        try await eventually { routes.isDebouncing }
        routes.satisfied(cellular)
        routes.satisfied(nil)
        try await settle()
        XCTAssertEqual(routes.debounces, 1, "nothing restarts it")
        routes.elapse()
        try await eventually { routes.switches.value == 1 }
    }

    func testMovingAwayAndBackInsideTheDebounceReportsOneSwitch() async throws {
        let routes = RouteMonitorHarness()
        routes.satisfied(wifi)
        routes.satisfied(cellular)
        try await eventually { routes.debounces == 1 && routes.isDebouncing }
        routes.satisfied(wifi)
        try await eventually { routes.debounces == 2 && routes.isDebouncing }
        routes.elapse()
        try await eventually { routes.switches.value == 1 }
    }

    func testReturningToTheSameRouteAfterAnOutageIsNoSwitch() async throws {
        let routes = RouteMonitorHarness()
        routes.satisfied(wifi)
        routes.unsatisfied()
        XCTAssertFalse(routes.monitor.availability.isNetworkAvailable)
        routes.satisfied(wifi)
        try await settle()
        XCTAssertEqual(routes.debounces, 0)
        XCTAssertEqual(routes.switches.value, 0)
    }

    func testReturningToTheFirstRouteAfterASwitchWasCutShortStillReportsOne() async throws {
        let routes = RouteMonitorHarness()
        routes.satisfied(wifi)
        routes.satisfied(cellular)
        try await eventually { routes.isDebouncing }
        routes.unsatisfied()
        try await eventually { !routes.isDebouncing }
        routes.satisfied(wifi)
        try await eventually { routes.isDebouncing }
        routes.elapse()
        try await eventually { routes.switches.value == 1 }
    }

    func testReturningOnTheNewRouteAfterASwitchWasCutShortStillReportsIt() async throws {
        let routes = RouteMonitorHarness()
        routes.satisfied(wifi)
        routes.satisfied(cellular)
        try await eventually { routes.isDebouncing }
        routes.unsatisfied()
        routes.unsatisfied()
        try await eventually { !routes.isDebouncing }
        routes.satisfied(nil)
        try await eventually { routes.isDebouncing }
        routes.satisfied(cellular)
        routes.elapse()
        try await eventually { routes.switches.value == 1 }

        routes.unsatisfied()
        routes.satisfied(cellular)
        try await settle()
        XCTAssertEqual(routes.debounces, 2, "once told, nothing is owed")
    }

    func testEverySatisfiedPathIsAPathChangeAndALostOneIsNot() async throws {
        let routes = RouteMonitorHarness()
        try await settle()
        for (index, path) in [wifi, wifi, nil, cellular].enumerated() {
            routes.satisfied(path)
            try await eventually { routes.pathChanges.value == index + 1 }
        }
        routes.unsatisfied()
        try await settle()
        XCTAssertEqual(routes.pathChanges.value, 4)
    }

    func testEveryRouteStateAnswersEveryUpdate() {
        typealias Machine = AidenNetworkRouteMachine
        func machine(_ events: Machine.Event...) -> Machine {
            var machine = Machine()
            for event in events { _ = machine.handle(event) }
            return machine
        }
        let starts: [(String, Machine)] = [
            ("unknown", machine()),
            ("settled", machine(.satisfied(wifi))),
            ("switching", machine(.satisfied(wifi), .satisfied(cellular))),
            ("offline, no route", machine(.unsatisfied)),
            ("offline", machine(.satisfied(wifi), .unsatisfied)),
            ("offline, owing", machine(.satisfied(wifi), .satisfied(cellular), .unsatisfied)),
        ]
        let debounce = [Machine.Effect.notifyPathChanged, .startDebounce(1)]
        let expected: [String: [(Machine.Event, Machine.State, [Machine.Effect])]] = [
            "unknown": [
                (.satisfied(nil), .unknown, [.notifyPathChanged]),
                (.satisfied(wifi), .settled(wifi), [.notifyPathChanged]),
                (.unsatisfied, .offline(nil), []),
            ],
            "settled": [
                (.satisfied(nil), .settled(wifi), [.notifyPathChanged]),
                (.satisfied(wifi), .settled(wifi), [.notifyPathChanged]),
                (.satisfied(cellular), .switching(to: cellular, 1), debounce),
                (.unsatisfied, .offline(wifi), []),
            ],
            "switching": [
                (.satisfied(nil), .switching(to: cellular, 1), [.notifyPathChanged]),
                (.satisfied(cellular), .switching(to: cellular, 1), [.notifyPathChanged]),
                (.satisfied(wifi), .switching(to: wifi, 2), [.notifyPathChanged, .startDebounce(2)]),
                (.debounceElapsed(1), .settled(cellular), [.notifySwitched]),
                (.unsatisfied, .offlineOwingSwitch(cellular), [.cancelDebounce]),
            ],
            "offline, no route": [
                (.satisfied(nil), .unknown, [.notifyPathChanged]),
                (.satisfied(wifi), .settled(wifi), [.notifyPathChanged]),
                (.unsatisfied, .offline(nil), []),
            ],
            "offline": [
                (.satisfied(nil), .settled(wifi), [.notifyPathChanged]),
                (.satisfied(wifi), .settled(wifi), [.notifyPathChanged]),
                (.satisfied(cellular), .switching(to: cellular, 1), debounce),
                (.unsatisfied, .offline(wifi), []),
            ],
            "offline, owing": [
                (.satisfied(nil), .switching(to: cellular, 2), [.notifyPathChanged, .startDebounce(2)]),
                (.satisfied(cellular), .switching(to: cellular, 2), [.notifyPathChanged, .startDebounce(2)]),
                (.satisfied(wifi), .switching(to: wifi, 2), [.notifyPathChanged, .startDebounce(2)]),
                (.unsatisfied, .offlineOwingSwitch(cellular), []),
            ],
        ]
        for (name, start) in starts {
            for (event, state, effects) in expected[name] ?? [] {
                var machine = start
                XCTAssertEqual(machine.handle(event), effects, "\(name) + \(event)")
                XCTAssertEqual(machine.state, state, "\(name) + \(event)")
            }
            var machine = start
            XCTAssertEqual(machine.handle(.debounceElapsed(99)), [], "\(name) heard a debounce it didn't start")
            XCTAssertEqual(machine, start)
        }
    }

    private func settle() async throws {
        for _ in 0..<20 { await Task.yield() }
        try await Task.sleep(for: .milliseconds(10))
    }
}

@MainActor
private final class WaitRecorder {
    private(set) var states: [Bool] = []
    func record(_ waiting: Bool) async { states.append(waiting) }
}

@MainActor
private final class Counter {
    var value = 0
}

/// Records requested delays and suspends until cancelled, unless told to
/// complete immediately.
@MainActor
private final class ManualSleeper {
    private(set) var requests: [Int] = []
    private(set) var wasCancelled = false
    var completesImmediately = false

    func sleep(_ milliseconds: Int) async throws {
        requests.append(milliseconds)
        if completesImmediately { return }
        do {
            try await Task.sleep(for: .seconds(60))
        } catch {
            wasCancelled = true
            throw error
        }
    }
}

/// A path monitor fed by the test, with what its listeners were told.
@MainActor
private final class RouteMonitorHarness {
    let monitor: AidenNetworkPathMonitor
    let switches = Counter()
    let pathChanges = Counter()
    private let gate: DebounceGate
    private var listeners: [Task<Void, Never>] = []

    init() {
        let gate = DebounceGate()
        self.gate = gate
        monitor = AidenNetworkPathMonitor(debouncer: AidenInterfaceSwitchDebouncer { _ in try await gate.wait() })
        let switched = monitor.interfaceSwitches()
        let changed = monitor.pathChanges()
        listeners = [
            Task { [switches] in for await _ in switched { switches.value += 1 } },
            Task { [pathChanges] in for await _ in changed { pathChanges.value += 1 } },
        ]
    }

    deinit { listeners.forEach { $0.cancel() } }

    var debounces: Int { gate.started }
    var isDebouncing: Bool { !gate.waiting.isEmpty }

    func satisfied(_ route: AidenNetworkRouteSignature?) {
        monitor.handlePathUpdate(available: true, constrained: false, signature: route)
    }

    func unsatisfied() {
        monitor.handlePathUpdate(available: false, constrained: false, signature: nil)
    }

    func elapse() { gate.open() }
}

/// Holds every debounce until the test lets it elapse or it is cancelled.
@MainActor
private final class DebounceGate {
    private(set) var started = 0
    private(set) var waiting: [Int: CheckedContinuation<Void, Error>] = [:]

    func wait() async throws {
        started += 1
        let id = started
        try await withTaskCancellationHandler {
            try await withCheckedThrowingContinuation { (continuation: CheckedContinuation<Void, Error>) in
                MainActor.assumeIsolated {
                    if Task.isCancelled {
                        continuation.resume(throwing: CancellationError())
                    } else {
                        waiting[id] = continuation
                    }
                }
            }
        } onCancel: {
            Task { @MainActor in
                self.waiting.removeValue(forKey: id)?.resume(throwing: CancellationError())
            }
        }
    }

    func open() {
        let held = waiting
        waiting = [:]
        for continuation in held.values { continuation.resume() }
    }
}
