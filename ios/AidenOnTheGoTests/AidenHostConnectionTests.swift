import XCTest
@testable import AidenOnTheGo

#if DEBUG

@MainActor
final class AidenHostConnectionTests: XCTestCase {
    private let revokedJSON = Data("""
    {"error":{"code":"credential_revoked","message":"Pair this device again.",
    "requestId":"request-revoked","retryable":false}}
    """.utf8)

    /// A connection on its own, with no coordinator behind it.
    private func standalone(_ instanceId: String, responder: AidenDemoResponder) -> AidenHostConnection {
        AidenHostConnection(
            installation: AidenDemoHosts.installation(instanceId: instanceId, name: instanceId),
            credential: { "demo-test-credential" },
            clientFactory: { installation, credential in
                AidenRemoteClient(endpoint: installation.endpoint, credential: credential, session: responder.session)
            }
        )
    }

    private func waitForRequest(
        _ request: String,
        instanceId: String,
        responder: AidenDemoResponder
    ) async throws {
        let deadline = Date().addingTimeInterval(30)
        while !responder.requests(instanceId: instanceId).contains(request), Date() < deadline {
            try await Task.sleep(nanoseconds: 10_000_000)
        }
        XCTAssertTrue(responder.requests(instanceId: instanceId).contains(request), "\(request) never arrived")
    }

    func testConnectFillsServerAndWorkspacesForItsOwnInstallation() async throws {
        let responder = AidenDemoResponder()
        _ = AidenDemoHosts.coordinator(.four, responder: responder)
        let connection = standalone("laptop", responder: responder)

        await connection.connect()

        XCTAssertEqual(connection.connectionState, .connected)
        XCTAssertNil(connection.connectionIssue)
        XCTAssertEqual(connection.server?.instanceId, "laptop")
        XCTAssertFalse(connection.workspaces.isEmpty)
        XCTAssertTrue(responder.requests(instanceId: "laptop").contains("GET /server"))
        XCTAssertTrue(responder.requests(instanceId: "studio").isEmpty, "Another machine must not be asked")
    }

    func testAnUnreachableMachineGoesOfflineWithAnIssue() async throws {
        let responder = AidenDemoResponder()
        _ = AidenDemoHosts.coordinator(.four, responder: responder)
        let connection = standalone("build", responder: responder)

        await connection.connect()

        guard case .offline = connection.connectionState else {
            return XCTFail("Expected offline, got \(connection.connectionState)")
        }
        XCTAssertNotNil(connection.connectionIssue)
        XCTAssertNil(connection.server)
    }

    func testAMachineIsKnownOnlineOnlyOnceItHasAnswered() async throws {
        let responder = AidenDemoResponder()
        _ = AidenDemoHosts.coordinator(.four, responder: responder)
        let connection = standalone("laptop", responder: responder)
        XCTAssertFalse(connection.isKnownOnline)

        await connection.connect()

        XCTAssertTrue(connection.isKnownOnline)
    }

    func testAReconnectingMachineStaysKnownOnlineUntilTheAttemptFails() async throws {
        let responder = AidenDemoResponder()
        _ = AidenDemoHosts.coordinator(.four, responder: responder)
        let connection = standalone("laptop", responder: responder)
        await connection.connect()
        let release = responder.hold(instanceId: "laptop", path: "/server")
        defer { release() }

        let attempt = Task { await connection.connect() }
        let deadline = Date().addingTimeInterval(30)
        while !connection.isRevalidating, Date() < deadline {
            try await Task.sleep(nanoseconds: 10_000_000)
        }
        // Revalidating a connected machine never flaps `.connected → .connecting`.
        XCTAssertEqual(connection.connectionState, .connected)
        XCTAssertTrue(connection.isRevalidating)
        XCTAssertTrue(connection.isConnectInFlight)
        XCTAssertTrue(connection.isKnownOnline)

        responder.fail(instanceId: "laptop", path: "/server", code: .notConnectedToInternet)
        release()
        await attempt.value

        XCTAssertFalse(connection.isRevalidating)
        XCTAssertFalse(connection.isKnownOnline)
        guard case .offline = connection.connectionState else {
            return XCTFail("Expected offline after failed revalidation, got \(connection.connectionState)")
        }
    }

    fileprivate final class SharedETagURLProtocol: URLProtocol {
        nonisolated(unsafe) static var handler: ((URLRequest) -> (HTTPURLResponse, Data))?
        nonisolated(unsafe) static var failHandler: ((URLRequest) -> Error?)?

        override class func canInit(with request: URLRequest) -> Bool { true }
        override class func canonicalRequest(for request: URLRequest) -> URLRequest { request }

        override func startLoading() {
            if let error = Self.failHandler?(request) {
                client?.urlProtocol(self, didFailWithError: error)
                return
            }
            guard let handler = Self.handler else {
                client?.urlProtocol(self, didFailWithError: URLError(.badServerResponse))
                return
            }
            let (response, data) = handler(request)
            client?.urlProtocol(self, didReceive: response, cacheStoragePolicy: .notAllowed)
            if !data.isEmpty {
                client?.urlProtocol(self, didLoad: data)
            }
            client?.urlProtocolDidFinishLoading(self)
        }

        override func stopLoading() {}
    }

    fileprivate nonisolated static func requestBody(_ request: URLRequest) -> Data {
        if let body = request.httpBody { return body }
        guard let stream = request.httpBodyStream else { return Data() }
        stream.open()
        defer { stream.close() }
        var data = Data()
        var buffer = [UInt8](repeating: 0, count: 4096)
        while stream.hasBytesAvailable {
            let read = stream.read(&buffer, maxLength: buffer.count)
            if read <= 0 { break }
            data.append(buffer, count: read)
        }
        return data
    }

    func testClientAndProbeClientShareConditionalETagCache() async throws {
        let responder = AidenDemoResponder()
        _ = AidenDemoHosts.coordinator(.one, responder: responder)
        let captureLock = NSLock()
        var capturedIfNoneMatch: [String?] = []
        var capturedStatuses: [Int] = []
        let config = URLSessionConfiguration.ephemeral
        config.protocolClasses = [SharedETagURLProtocol.self]
        let session = URLSession(configuration: config)
        let etag = #"W/"shared-bots-v1""#
        let botsJSON = Data("""
        {"bots":[],"maxBots":\(AidenBotWire.maxBots)}
        """.utf8)
        SharedETagURLProtocol.handler = { request in
            let header = request.value(forHTTPHeaderField: "If-None-Match")
            let status = header == etag ? 304 : 200
            captureLock.withLock {
                capturedIfNoneMatch.append(header)
                capturedStatuses.append(status)
            }
            let response = HTTPURLResponse(
                url: request.url!,
                statusCode: status,
                httpVersion: "HTTP/1.1",
                headerFields: ["Content-Type": "application/json", "ETag": etag]
            )!
            return (response, status == 304 ? Data() : botsJSON)
        }
        defer { SharedETagURLProtocol.handler = nil }

        let connection = AidenHostConnection(
            installation: AidenDemoHosts.installation(instanceId: "studio", name: "studio"),
            credential: { "demo-test-credential" },
            clientFactory: { installation, credential in
                AidenRemoteClient(endpoint: installation.endpoint, credential: credential, session: session)
            },
            probeClientFactory: { installation, credential in
                AidenRemoteClient(endpoint: installation.endpoint, credential: credential, session: session)
            }
        )

        // (a) Probe client caches E1 and response bytes in the shared cache.
        let first = try await connection.probeClient().botsConditional()
        guard case .modified(let firstList, let returnedETag) = first else {
            return XCTFail("Expected initial modified response")
        }
        XCTAssertEqual(returnedETag, etag)

        // (b) Interactive client calling with `ifNoneMatch == nil` still sends E1
        // from the shared cache and hits HTTP 304 on the wire, yet decodes cached
        // bytes into `.modified` so a caller that has not applied E1 never gets stale UI.
        let second = try await connection.client().botsConditional(ifNoneMatch: nil)
        guard case .modified(let secondList, let secondETag) = second else {
            return XCTFail("Expected decoded `.modified` on shared-cache 304 when ifNoneMatch is nil")
        }
        XCTAssertEqual(secondList, firstList)
        XCTAssertEqual(secondETag, etag)

        // (c) Passing explicit `ifNoneMatch: E1` short-circuits 304 to `.notModified`.
        let third = try await connection.client().botsConditional(ifNoneMatch: etag)
        XCTAssertEqual(third, .notModified)

        let (recordedHeaders, recordedStatuses) = captureLock.withLock {
            (capturedIfNoneMatch, capturedStatuses)
        }
        XCTAssertEqual(recordedHeaders, [nil, etag, etag])
        XCTAssertEqual(recordedStatuses, [200, 304, 304])
    }

    func testDisconnectMovesGenerationSoOldContextsGoStale() async throws {
        let responder = AidenDemoResponder()
        _ = AidenDemoHosts.coordinator(.one, responder: responder)
        let connection = standalone("studio", responder: responder)
        await connection.connect()
        let old = try connection.requestContext()
        let oldClient = try connection.client()

        connection.disconnect()

        let fresh = try connection.requestContext()
        XCTAssertEqual(old.generation + 1, connection.generation)
        XCTAssertEqual(fresh.generation, connection.generation)
        XCTAssertNotEqual(fresh, old)
        XCTAssertNil(connection.server)
        XCTAssertTrue(connection.workspaces.isEmpty)
        XCTAssertFalse(try connection.client() === oldClient, "A new lease needs a new client")
    }

    func testReconnectingKeepsTheGeneration() async throws {
        let responder = AidenDemoResponder()
        _ = AidenDemoHosts.coordinator(.one, responder: responder)
        let connection = standalone("studio", responder: responder)
        await connection.connect()
        let context = try connection.requestContext()

        await connection.connect()

        XCTAssertEqual(try connection.requestContext(), context)
    }

    func testAnAnswerThatArrivesAfterDisconnectIsDropped() async throws {
        let responder = AidenDemoResponder()
        _ = AidenDemoHosts.coordinator(.one, responder: responder)
        let connection = standalone("studio", responder: responder)
        let release = responder.hold(instanceId: "studio", path: "/server")
        let connecting = Task { await connection.connect() }
        try await waitForRequest("GET /server", instanceId: "studio", responder: responder)

        connection.disconnect()
        release()
        await connecting.value

        XCTAssertNil(connection.server)
        XCTAssertTrue(connection.workspaces.isEmpty)
        XCTAssertNotEqual(connection.connectionState, .connected)
    }

    func testARevokedMachineIssuesNoContextOrClientAndStopsConnecting() async throws {
        let responder = AidenDemoResponder()
        _ = AidenDemoHosts.coordinator(.one, responder: responder)
        responder.reply(instanceId: "studio", path: "/server", status: 401, json: revokedJSON)
        let connection = standalone("studio", responder: responder)

        await connection.connect()

        XCTAssertTrue(connection.isRevoked)
        XCTAssertEqual(connection.connectionState, .needsPairing)
        XCTAssertThrowsError(try connection.requestContext())
        XCTAssertThrowsError(try connection.client())
        let requestsBefore = responder.requests(instanceId: "studio").count
        await connection.connect()
        XCTAssertEqual(responder.requests(instanceId: "studio").count, requestsBefore)
    }

    func testCoordinatorForwardsTheSelectedConnectionsState() async throws {
        let responder = AidenDemoResponder()
        let coordinator = AidenDemoHosts.coordinator(.four, responder: responder)
        await coordinator.start()
        let studio = try XCTUnwrap(coordinator.selectedConnection)

        XCTAssertEqual(studio.instanceId, "studio")
        XCTAssertNotNil(coordinator.server)
        XCTAssertEqual(coordinator.server, studio.server)
        XCTAssertEqual(coordinator.connectionState, studio.connectionState)
        XCTAssertEqual(coordinator.connectionState, .connected)
        XCTAssertFalse(coordinator.workspaces.isEmpty)
        XCTAssertEqual(coordinator.workspaces, studio.workspaces)

        await coordinator.switchInstallation(to: "build")

        let build = try XCTUnwrap(coordinator.selectedConnection)
        XCTAssertEqual(build.instanceId, "build")
        XCTAssertEqual(coordinator.connectionState, build.connectionState)
        XCTAssertEqual(coordinator.connectionIssue, build.connectionIssue)
        XCTAssertNotNil(coordinator.connectionIssue)
    }

    func testRequestContextsComeFromTheSelectedConnection() async throws {
        let responder = AidenDemoResponder()
        let coordinator = AidenDemoHosts.coordinator(.one, responder: responder)
        await coordinator.start()
        let connection = try XCTUnwrap(coordinator.selectedConnection)

        XCTAssertEqual(try coordinator.requestContext(), try connection.requestContext())
        XCTAssertTrue(try coordinator.remoteClient() === connection.client())
    }

    func testReconnectingLeavesACoordinatorContextCurrent() async throws {
        let responder = AidenDemoResponder()
        let coordinator = AidenDemoHosts.coordinator(.one, responder: responder)
        await coordinator.start()
        let context = try coordinator.requestContext()

        await coordinator.connectActiveInstallation()

        XCTAssertTrue(coordinator.isCurrent(context))
    }

    func testSwitchingAwayAndBackNeverReissuesAnOldContext() async throws {
        let responder = AidenDemoResponder()
        let coordinator = AidenDemoHosts.coordinator(.four, responder: responder)
        await coordinator.start()
        let first = try coordinator.requestContext()

        await coordinator.switchInstallation(to: "laptop")
        XCTAssertFalse(coordinator.isCurrent(first))
        await coordinator.switchInstallation(to: "studio")

        XCTAssertEqual(coordinator.selectedConnection?.instanceId, "studio")
        XCTAssertFalse(coordinator.isCurrent(first))
        XCTAssertNotEqual(try coordinator.requestContext(), first)

        // The first context sits at the starting generation, so only a second
        // round shows the count carrying across replaced connections.
        let second = try coordinator.requestContext()
        let attempt = try XCTUnwrap(coordinator.selectedConnection).connectionGeneration

        await coordinator.switchInstallation(to: "laptop")
        await coordinator.switchInstallation(to: "studio")

        XCTAssertFalse(coordinator.isCurrent(second))
        let third = try coordinator.requestContext()
        XCTAssertGreaterThan(third.generation, second.generation)
        XCTAssertGreaterThan(try XCTUnwrap(coordinator.selectedConnection).connectionGeneration, attempt)
    }

    func testALateAnswerFromTheOldSelectionNeverReachesTheNewOne() async throws {
        let responder = AidenDemoResponder()
        let coordinator = AidenDemoHosts.coordinator(.four, responder: responder)
        let release = responder.hold(instanceId: "studio", path: "/server")
        let connecting = Task { await coordinator.start() }
        try await waitForRequest("GET /server", instanceId: "studio", responder: responder)

        await coordinator.switchInstallation(to: "laptop")
        let savedStudio = coordinator.installationStore.installations.first { $0.id == "studio" }
        let revision = coordinator.workspaceSnapshotRevision
        release()
        await connecting.value

        XCTAssertEqual(coordinator.server?.instanceId, "laptop")
        XCTAssertEqual(coordinator.connectionState, .connected)
        XCTAssertNotNil(savedStudio)
        XCTAssertEqual(coordinator.installationStore.installations.first { $0.id == "studio" }, savedStudio)
        XCTAssertEqual(coordinator.workspaceSnapshotRevision, revision)
    }

    func testForgettingTheLastMachineDropsTheConnectionAndAsksForPairing() async throws {
        let responder = AidenDemoResponder()
        let coordinator = AidenDemoHosts.coordinator(.one, responder: responder)
        await coordinator.start()

        await coordinator.removeInstallation("studio")

        XCTAssertNil(coordinator.selectedConnection)
        XCTAssertEqual(coordinator.connectionState, .needsPairing)
        XCTAssertNil(coordinator.server)
        XCTAssertTrue(coordinator.workspaces.isEmpty)
        XCTAssertThrowsError(try coordinator.requestContext())
    }

    func testExpireAfterRevokeLeavesConnectionAtNeedsPairing() async throws {
        let responder = AidenDemoResponder()
        _ = AidenDemoHosts.coordinator(.one, responder: responder)
        let connection = standalone("studio", responder: responder)
        let releaseServer = responder.hold(instanceId: "studio", path: "/server")
        var deadlinePassed = false
        connection.waitForDeadline = { _ in
            while !deadlinePassed, !Task.isCancelled {
                try? await Task.sleep(nanoseconds: 1_000_000)
            }
        }

        let attempt = Task { await connection.connect(over: .probe, timeout: 10) }
        try await waitForRequest("GET /server", instanceId: "studio", responder: responder)
        XCTAssertTrue(connection.isConnectInFlight)

        connection.markRevokedWithPurgePending()
        XCTAssertTrue(connection.isRevoked)
        XCTAssertTrue(connection.isPurgePending)
        XCTAssertFalse(connection.isConnectInFlight)
        XCTAssertEqual(connection.connectionState, .needsPairing)

        deadlinePassed = true
        releaseServer()
        await attempt.value

        XCTAssertTrue(connection.isRevoked)
        XCTAssertTrue(connection.isPurgePending)
        XCTAssertEqual(connection.connectionState, .needsPairing)
        XCTAssertNil(connection.connectionIssue)
        XCTAssertNil(connection.server)
    }
}
#endif

final class AidenHostConnectionLifecycleTests: XCTestCase {
    private let sampleIssue = AidenConnectionIssue(
        title: "Computer unavailable",
        message: "Offline.",
        canRetry: true
    )

    func testRevokeDuringConnectInvalidatesInFlightAttemptAndBlocksReconnect() {
        var lifecycle = AidenHostConnectionLifecycle(
            generation: 2,
            hostGeneration: 3,
            connectionGeneration: 4,
            connectionState: .connected
        )

        let started = lifecycle.beginConnect(over: .interactive)
        XCTAssertEqual(started, .init(attempt: 5, notifyWillConnect: true))
        XCTAssertTrue(lifecycle.isConnectInFlight)
        XCTAssertTrue(lifecycle.isKnownOnline)
        XCTAssertTrue(lifecycle.isCurrent(attempt: 5))

        lifecycle.markRevoked()

        XCTAssertEqual(lifecycle.custody, .revoked(purgePending: false))
        XCTAssertTrue(lifecycle.isRevoked)
        XCTAssertFalse(lifecycle.isPurgePending)
        XCTAssertFalse(lifecycle.isConnectInFlight)
        XCTAssertFalse(lifecycle.isCurrent(attempt: 5))
        XCTAssertEqual(lifecycle.hostGeneration, 4)
        XCTAssertEqual(lifecycle.connectionGeneration, 6)
        XCTAssertFalse(lifecycle.markConnected(attempt: 5))
        XCTAssertNil(lifecycle.beginConnect(over: .interactive))
        XCTAssertNil(lifecycle.beginConnect(over: .probe))
    }

    func testExpireAfterRevokeIsNoOpAndPreservesNeedsPairing() {
        var lifecycle = AidenHostConnectionLifecycle()
        let started = lifecycle.beginConnect(over: .probe)
        XCTAssertEqual(started, .init(attempt: 1, notifyWillConnect: false))

        let notifyNeedsPairing = lifecycle.markRevokedWithPurgePending()
        XCTAssertTrue(notifyNeedsPairing)
        XCTAssertEqual(lifecycle.connectionState, .needsPairing)
        let generationAfterRevoke = lifecycle.connectionGeneration

        XCTAssertFalse(lifecycle.expireConnect(attempt: 1))
        XCTAssertFalse(lifecycle.recordNonRevocationFailure(isServerError: false, issue: sampleIssue))
        XCTAssertEqual(lifecycle.connectionState, .needsPairing)
        XCTAssertNil(lifecycle.connectionIssue)
        XCTAssertEqual(lifecycle.connectionGeneration, generationAfterRevoke)
        XCTAssertFalse(lifecycle.acceptsPollError(sinceConnect: generationAfterRevoke, isRevocation: false))
        XCTAssertFalse(lifecycle.acceptsPollError(sinceConnect: generationAfterRevoke, isRevocation: true))
    }

    func testBackgroundRevokeWithPurgePendingTransitionsCleanlyThroughPurgeStarted() {
        var lifecycle = AidenHostConnectionLifecycle(connectionState: .connected)

        // Active host ignores purgeStarted without changing custody.
        lifecycle.purgeStarted()
        XCTAssertEqual(lifecycle.custody, .active)

        XCTAssertTrue(lifecycle.markRevokedWithPurgePending())
        XCTAssertEqual(lifecycle.custody, .revoked(purgePending: true))
        XCTAssertTrue(lifecycle.isRevoked)
        XCTAssertTrue(lifecycle.isPurgePending)
        XCTAssertEqual(lifecycle.connectionState, .needsPairing)
        XCTAssertNil(lifecycle.connectionIssue)
        XCTAssertFalse(lifecycle.isKnownOnline)
        XCTAssertFalse(lifecycle.isKnownOffline)

        // Subsequent markRevoked preserves pending purge until purgeStarted runs.
        let hostGenBefore = lifecycle.hostGeneration
        lifecycle.markRevoked()
        XCTAssertEqual(lifecycle.custody, .revoked(purgePending: true))
        XCTAssertGreaterThan(lifecycle.hostGeneration, hostGenBefore)

        // Revoked host refuses non-pairing state adoptions.
        XCTAssertFalse(lifecycle.adopt(connectionState: .connected))
        XCTAssertEqual(lifecycle.connectionState, .needsPairing)
        XCTAssertTrue(lifecycle.adopt(connectionState: .needsPairing))

        // Starting purge clears purgePending while keeping terminal revocation.
        lifecycle.purgeStarted()
        XCTAssertEqual(lifecycle.custody, .revoked(purgePending: false))
        XCTAssertTrue(lifecycle.isRevoked)
        XCTAssertFalse(lifecycle.isPurgePending)

        // Disconnecting a revoked host keeps it at .needsPairing.
        lifecycle.disconnect()
        XCTAssertTrue(lifecycle.isRevoked)
        XCTAssertEqual(lifecycle.connectionState, .needsPairing)
    }

    /// Every state the coordinator can find a machine in, with what it learns
    /// about it there.
    func testWhatTheCoordinatorLearnsMovesEachStateOneWay() {
        typealias Event = AidenHostConnectionLifecycle.OwnerEvent
        let offline = AidenRemoteConnectionState.offline(message: sampleIssue.message)
        let states: [AidenRemoteConnectionState] = [.connecting, .connected, offline, .needsPairing]
        _ = AidenMachineTrace.take(from: AidenHostConnectionLifecycle.self)

        func after(_ event: Event, from state: AidenRemoteConnectionState, revoked: Bool) -> AidenHostConnectionLifecycle {
            var lifecycle = AidenHostConnectionLifecycle(
                connectionState: state,
                connectionIssue: sampleIssue,
                custody: revoked ? .revoked(purgePending: true) : .active
            )
            let before = lifecycle
            let effects = lifecycle.apply(event)
            XCTAssertEqual(effects, event == .credentialMissing ? [.notifyNeedsPairing] : [], "\(event) from \(state)")
            XCTAssertEqual(lifecycle.custody, before.custody)
            XCTAssertEqual(lifecycle.hostGeneration, before.hostGeneration)
            XCTAssertEqual(lifecycle.connectionGeneration, before.connectionGeneration)
            return lifecycle
        }

        for state in states {
            let answered = after(.answered, from: state, revoked: false)
            XCTAssertEqual(answered.connectionState, .connected)
            XCTAssertNil(answered.connectionIssue)

            let missing = after(.credentialMissing, from: state, revoked: false)
            XCTAssertEqual(missing.connectionState, .needsPairing)
            XCTAssertEqual(missing.connectionIssue, sampleIssue)

            let arrived = after(.arrivedAfterRemoval, from: state, revoked: false)
            XCTAssertEqual(arrived.connectionState, state == .connected ? .connected : .connecting)
            XCTAssertEqual(arrived.connectionIssue, state == .connected ? sampleIssue : nil)

            let next = after(.connectFollows, from: state, revoked: false)
            XCTAssertEqual(next.connectionState, .connecting)
            XCTAssertEqual(next.connectionIssue, sampleIssue)
        }
        XCTAssertTrue(AidenMachineTrace.take(from: AidenHostConnectionLifecycle.self).isEmpty)

        for state in states {
            XCTAssertEqual(after(.credentialMissing, from: state, revoked: true).connectionState, .needsPairing)
            XCTAssertEqual(after(.arrivedAfterRemoval, from: state, revoked: true).connectionState, state)
            XCTAssertEqual(after(.connectFollows, from: state, revoked: true).connectionState, state)
            XCTAssertTrue(AidenMachineTrace.take(from: AidenHostConnectionLifecycle.self).isEmpty)
            XCTAssertEqual(after(.answered, from: state, revoked: true).connectionState, state)
            XCTAssertEqual(
                AidenMachineTrace.take(from: AidenHostConnectionLifecycle.self).map(\.event),
                ["answered"],
                "A revoked machine never comes back"
            )
        }
    }

    /// What the coordinator learns replaces the state a cancelled connect
    /// would have gone back to.
    func testACancelledConnectNeverGoesBackPastWhatTheCoordinatorLearned() {
        var lifecycle = AidenHostConnectionLifecycle(connectionState: .offline(message: "Away"))
        _ = lifecycle.beginConnect(over: .interactive)
        XCTAssertEqual(lifecycle.apply(.answered), [])
        XCTAssertNil(lifecycle.settledState)

        XCTAssertNotNil(lifecycle.cancelConnect())
        XCTAssertEqual(lifecycle.connectionState, .connected)
    }

    func testGenerationMonotonicityAcrossConnectCancelExpireDisconnectAndRevoke() {
        var lifecycle = AidenHostConnectionLifecycle(
            generation: 10,
            hostGeneration: 20,
            connectionGeneration: 30
        )

        var lastGen = lifecycle.generation
        var lastHost = lifecycle.hostGeneration
        var lastConn = lifecycle.connectionGeneration

        func assertMonotonic(file: StaticString = #filePath, line: UInt = #line) {
            XCTAssertGreaterThanOrEqual(lifecycle.generation, lastGen, file: file, line: line)
            XCTAssertGreaterThanOrEqual(lifecycle.hostGeneration, lastHost, file: file, line: line)
            XCTAssertGreaterThanOrEqual(lifecycle.connectionGeneration, lastConn, file: file, line: line)
            lastGen = lifecycle.generation
            lastHost = lifecycle.hostGeneration
            lastConn = lifecycle.connectionGeneration
        }

        let first = lifecycle.beginConnect(over: .probe)
        XCTAssertEqual(first?.attempt, 31)
        assertMonotonic()

        // Route-filtered cancel for interactive does not cancel an in-flight probe.
        XCTAssertNil(lifecycle.cancelConnect(over: .interactive))
        XCTAssertTrue(lifecycle.isConnectInFlight)
        assertMonotonic()

        let cancelled = lifecycle.cancelConnect(over: .probe)
        XCTAssertEqual(cancelled, .init(cancelledAttempt: 31, route: .probe))
        XCTAssertGreaterThan(lifecycle.connectionGeneration, lastConn)
        assertMonotonic()

        let second = lifecycle.beginConnect(over: .interactive)
        XCTAssertEqual(second?.attempt, 33)
        assertMonotonic()

        XCTAssertTrue(lifecycle.expireConnect(attempt: 33))
        XCTAssertGreaterThan(lifecycle.connectionGeneration, lastConn)
        assertMonotonic()

        XCTAssertTrue(lifecycle.recordNonRevocationFailure(isServerError: false, issue: sampleIssue))
        XCTAssertTrue(lifecycle.isKnownOffline)
        assertMonotonic()

        // Reconnect from offline stays isKnownOffline and restores offline on cancel.
        let third = lifecycle.beginConnect(over: .probe)
        XCTAssertEqual(third?.attempt, 35)
        XCTAssertTrue(lifecycle.isKnownOffline)
        XCTAssertNotNil(lifecycle.cancelConnect(over: .probe))
        XCTAssertEqual(lifecycle.connectionState, .offline(message: sampleIssue.message))
        XCTAssertEqual(lifecycle.connectionIssue, sampleIssue)
        assertMonotonic()

        // Connecting and settling keeps .connected if cancelled during negotiation.
        let fourth = lifecycle.beginConnect(over: .interactive)
        XCTAssertEqual(fourth?.attempt, 37)
        XCTAssertTrue(lifecycle.markConnected(attempt: 37))
        XCTAssertNotNil(lifecycle.cancelConnect(over: .interactive))
        XCTAssertEqual(lifecycle.connectionState, .connected)
        assertMonotonic()

        lifecycle.disconnect()
        XCTAssertGreaterThan(lifecycle.generation, lastGen)
        XCTAssertGreaterThan(lifecycle.hostGeneration, lastHost)
        XCTAssertGreaterThan(lifecycle.connectionGeneration, lastConn)
        XCTAssertEqual(lifecycle.connectionState, .connecting)
        assertMonotonic()

        lifecycle.revokeStandalone()
        XCTAssertGreaterThan(lifecycle.generation, lastGen)
        XCTAssertGreaterThan(lifecycle.hostGeneration, lastHost)
        XCTAssertGreaterThan(lifecycle.connectionGeneration, lastConn)
        XCTAssertTrue(lifecycle.isRevoked)
        XCTAssertEqual(lifecycle.connectionState, .needsPairing)
        assertMonotonic()
    }

    func testRevalidatingFromConnectedNeverFlapsStateAndExpiresBeforeSettlement() {
        var lifecycle = AidenHostConnectionLifecycle(connectionState: .connected)

        let reval = lifecycle.beginConnect(over: .interactive)
        XCTAssertEqual(reval, .init(attempt: 1, notifyWillConnect: true))
        XCTAssertEqual(lifecycle.connectionState, .connected)
        XCTAssertTrue(lifecycle.isRevalidating)
        XCTAssertTrue(lifecycle.isConnectInFlight)
        XCTAssertTrue(lifecycle.isKnownOnline)

        // Expiring a stalled revalidation must succeed and move it offline on failure.
        XCTAssertTrue(lifecycle.expireConnect(attempt: 1))
        XCTAssertFalse(lifecycle.isRevalidating)
        XCTAssertTrue(lifecycle.recordNonRevocationFailure(isServerError: false, issue: sampleIssue))
        XCTAssertEqual(lifecycle.connectionState, .offline(message: sampleIssue.message))

        // Reconnect from offline -> connected -> revalidating -> markConnected settles it.
        let reconnect = lifecycle.beginConnect(over: .probe)
        XCTAssertEqual(lifecycle.connectionState, .connecting)
        XCTAssertFalse(lifecycle.isRevalidating)
        XCTAssertTrue(lifecycle.markConnected(attempt: reconnect!.attempt))
        XCTAssertFalse(lifecycle.expireConnect(attempt: reconnect!.attempt), "Settled attempt cannot expire")
        lifecycle.finishConnect(attempt: reconnect!.attempt)

        let secondReval = lifecycle.beginConnect(over: .probe)
        XCTAssertEqual(lifecycle.connectionState, .connected)
        XCTAssertTrue(lifecycle.isRevalidating)
        XCTAssertTrue(lifecycle.markConnected(attempt: secondReval!.attempt))
        XCTAssertFalse(lifecycle.isRevalidating, "markConnected clears revalidating while negotiation finishes")
        XCTAssertTrue(lifecycle.isConnectInFlight)
        XCTAssertFalse(lifecycle.expireConnect(attempt: secondReval!.attempt))
    }

    func testServerErrorDuringRevalidationKeepsInteractiveConnectedButTakesConnectAttemptOffline() {
        var lifecycle = AidenHostConnectionLifecycle(connectionState: .connected)

        let reval = lifecycle.beginConnect(over: .probe)
        XCTAssertNotNil(reval)
        XCTAssertEqual(lifecycle.connectionState, .connected)
        XCTAssertTrue(lifecycle.isRevalidating)

        // An interactive 4xx/5xx from another screen while silent revalidation is
        // in flight must not drop the host offline.
        XCTAssertTrue(
            lifecycle.recordNonRevocationFailure(
                isServerError: true,
                fromConnectAttempt: false,
                issue: sampleIssue
            )
        )
        XCTAssertEqual(lifecycle.connectionState, .connected)
        XCTAssertNil(lifecycle.connectionIssue)
        XCTAssertTrue(lifecycle.isRevalidating)

        // A server error from the revalidation connect attempt itself takes the
        // host offline.
        XCTAssertTrue(
            lifecycle.recordNonRevocationFailure(
                isServerError: true,
                fromConnectAttempt: true,
                issue: sampleIssue
            )
        )
        XCTAssertEqual(lifecycle.connectionState, .offline(message: sampleIssue.message))
        XCTAssertEqual(lifecycle.connectionIssue, sampleIssue)
        XCTAssertFalse(lifecycle.isRevalidating)

        // Even if an interactive transport error already took the host offline
        // during revalidation (clearing `isRevalidating`), a subsequent server
        // error from the unsettled connect attempt must stay offline and never
        // falsely transition back to `.connected`.
        var raceLifecycle = AidenHostConnectionLifecycle(connectionState: .connected)
        XCTAssertNotNil(raceLifecycle.beginConnect(over: .probe))
        XCTAssertTrue(raceLifecycle.isRevalidating)
        XCTAssertTrue(raceLifecycle.recordNonRevocationFailure(isServerError: false, fromConnectAttempt: false, issue: sampleIssue))
        XCTAssertEqual(raceLifecycle.connectionState, .offline(message: sampleIssue.message))
        XCTAssertFalse(raceLifecycle.isRevalidating)
        XCTAssertTrue(raceLifecycle.recordNonRevocationFailure(isServerError: true, fromConnectAttempt: true, issue: sampleIssue))
        XCTAssertEqual(raceLifecycle.connectionState, .offline(message: sampleIssue.message))
    }

    @MainActor
    private final class NegotiationCaptureDelegate: AidenHostConnectionDelegate {
        var installation: AidenInstallation
        var failedErrors: [Error] = []
        var failDidNegotiateWith: Error?

        init(installation: AidenInstallation) {
            self.installation = installation
        }

        func hostConnectionIsSelected(_ connection: AidenHostConnection) -> Bool { true }
        func hostConnectionSavedInstallation(_ connection: AidenHostConnection) -> AidenInstallation? { installation }
        func hostConnectionSavedWorkspaces(_ connection: AidenHostConnection) async -> [AidenWorkspace]? { nil }
        func hostConnectionWillConnect(_ connection: AidenHostConnection) {}
        func hostConnection(_ connection: AidenHostConnection, didReceive server: AidenServer) throws {
            let refreshed = Set(server.capabilities)
            installation.deviceCapabilities.removeAll { !refreshed.contains($0) }
            installation.serverCapabilities = server.serverCapabilities
            installation.serverFeatures = server.features
        }
        func hostConnection(
            _ connection: AidenHostConnection,
            didNegotiate capabilities: [AidenRemoteCapability],
            confirmedBy server: AidenServer
        ) throws {
            if let error = failDidNegotiateWith {
                throw error
            }
            installation.deviceCapabilities = capabilities
            installation.serverCapabilities = server.serverCapabilities
            installation.serverFeatures = server.features
        }
        func hostConnectionDidApplyWorkspaceSnapshot(_ connection: AidenHostConnection) {}
        func hostConnection(_ connection: AidenHostConnection, didFailWith error: Error) {
            failedErrors.append(error)
        }
        func hostConnectionWasRevoked(_ connection: AidenHostConnection, over route: AidenHostConnection.ConnectRoute) async {}
        func hostConnectionWasRevokedInBackground(_ connection: AidenHostConnection) async {}
        func hostConnectionNeedsPairing(_ connection: AidenHostConnection) {}
    }

    @MainActor
    func testNegotiateAdvertisedCapabilitiesSurfacesLocalValidationErrorAndUpdatesServer() async throws {
        let captureLock = NSLock()
        var postCount = 0
        var granted: [String] = ["server:read", "chat:read", "workspace:read"]
        let advertised: [String] = ["server:read", "chat:read", "workspace:read", "inbox:events", "runs:prompt-snapshot"]

        let config = URLSessionConfiguration.ephemeral
        config.protocolClasses = [AidenHostConnectionTests.SharedETagURLProtocol.self]
        let session = URLSession(configuration: config)
        AidenHostConnectionTests.SharedETagURLProtocol.handler = { request in
            let path = request.url?.path ?? ""
            if request.httpMethod == "POST", path.hasSuffix("/device/capabilities") {
                captureLock.withLock {
                    postCount += 1
                    granted = advertised
                }
                let capsJSON = advertised.map { "\"\($0)\"" }.joined(separator: ",")
                let response = HTTPURLResponse(url: request.url!, statusCode: 200, httpVersion: "HTTP/1.1", headerFields: ["Content-Type": "application/json"])!
                return (response, Data("{\"capabilities\":[\(capsJSON)]}".utf8))
            }
            if request.httpMethod == "GET", path.hasSuffix("/server") {
                let currentGranted = captureLock.withLock { granted }
                let capsJSON = currentGranted.map { "\"\($0)\"" }.joined(separator: ",")
                let advJSON = advertised.map { "\"\($0)\"" }.joined(separator: ",")
                let serverJSON = """
                {"protocolVersion":1,"instanceId":"studio","name":"Studio Refreshed","appVersion":"0.73.0","capabilities":[\(capsJSON)],"serverCapabilities":[\(advJSON)],"connectionMode":"lan","serverTime":"2026-12-09T20:00:00Z","features":[]}
                """
                let response = HTTPURLResponse(url: request.url!, statusCode: 200, httpVersion: "HTTP/1.1", headerFields: ["Content-Type": "application/json"])!
                return (response, Data(serverJSON.utf8))
            }
            let response = HTTPURLResponse(url: request.url!, statusCode: 200, httpVersion: "HTTP/1.1", headerFields: ["Content-Type": "application/json"])!
            return (response, Data("{\"workspaces\":[]}".utf8))
        }
        defer { AidenHostConnectionTests.SharedETagURLProtocol.handler = nil }

        var baseInstallation = AidenDemoHosts.installation(instanceId: "studio", name: "studio")
        baseInstallation.deviceCapabilities = [.serverRead, .chatRead, .workspaceRead]
        baseInstallation.serverCapabilities = [.serverRead, .chatRead, .workspaceRead]
        let delegate = NegotiationCaptureDelegate(installation: baseInstallation)
        delegate.failDidNegotiateWith = AidenRemoteClientError.invalidResponse

        let connection = AidenHostConnection(
            installation: baseInstallation,
            credential: { "demo-test-credential" },
            clientFactory: { installation, credential in
                AidenRemoteClient(endpoint: installation.endpoint, credential: credential, session: session)
            }
        )
        connection.delegate = delegate

        await connection.connect()

        XCTAssertEqual(captureLock.withLock { postCount }, 1)
        XCTAssertEqual(connection.server?.name, "Studio Refreshed")
        XCTAssertEqual(delegate.failedErrors.count, 1)
        if case AidenRemoteClientError.invalidResponse = delegate.failedErrors[0] {
            // Expected local validation error surfaced instead of silently ignored.
        } else {
            XCTFail("Expected AidenRemoteClientError.invalidResponse, got \(delegate.failedErrors[0])")
        }

        // Now allow persistence and verify subsequent reconnect issues 0 POST /device/capabilities calls.
        delegate.failDidNegotiateWith = nil
        delegate.failedErrors.removeAll()
        await connection.connect()
        XCTAssertTrue(delegate.installation.hasNegotiatedAccess(to: .inboxEvents))
        XCTAssertTrue(delegate.installation.hasNegotiatedAccess(to: .runsPromptSnapshot))

        captureLock.withLock { postCount = 0 }
        await connection.connect()
        XCTAssertEqual(captureLock.withLock { postCount }, 0, "Foreground reconnect must send 0 POST /device/capabilities requests")
    }

    @MainActor
    func testNegotiateAdvertisedCapabilitiesFallsBackPerGroupOn500AndTimeout() async throws {
        for mode in ["500", "timeout"] {
            let captureLock = NSLock()
            var failedBatch = false
            var postBodies: [[String]] = []
            let base = ["server:read", "chat:read", "workspace:read"]
            let advertised = base + ["schedule:cards", "bot:images", "approval:cards"]
            var granted = base

            let config = URLSessionConfiguration.ephemeral
            config.protocolClasses = [AidenHostConnectionTests.SharedETagURLProtocol.self]
            let session = URLSession(configuration: config)
            AidenHostConnectionTests.SharedETagURLProtocol.failHandler = { request in
                guard mode == "timeout", request.httpMethod == "POST",
                      (request.url?.path ?? "").hasSuffix("/device/capabilities") else { return nil }
                let shouldFail = captureLock.withLock { () -> Bool in
                    if failedBatch { return false }
                    failedBatch = true
                    return true
                }
                return shouldFail ? URLError(.timedOut) : nil
            }
            AidenHostConnectionTests.SharedETagURLProtocol.handler = { request in
                let path = request.url?.path ?? ""
                if request.httpMethod == "POST", path.hasSuffix("/device/capabilities") {
                    let body = AidenHostConnectionTests.requestBody(request)
                    let object = (try? JSONSerialization.jsonObject(with: body)) as? [String: Any]
                    let accepts = (object?["accepts"] as? [String]) ?? []
                    let shouldFail: Bool = captureLock.withLock {
                        postBodies.append(accepts)
                        if mode == "500", !failedBatch {
                            failedBatch = true
                            return true
                        }
                        return false
                    }
                    if shouldFail {
                        let response = HTTPURLResponse(url: request.url!, statusCode: 500, httpVersion: "HTTP/1.1", headerFields: ["Content-Type": "application/json"])!
                        return (response, Data(#"{"error":{"code":"internal_error","message":"Boom","requestId":"req-1","retryable":true}}"#.utf8))
                    }
                    captureLock.withLock {
                        for cap in accepts where !granted.contains(cap) { granted.append(cap) }
                    }
                    let capsJSON = captureLock.withLock { granted.map { "\"\($0)\"" }.joined(separator: ",") }
                    let response = HTTPURLResponse(url: request.url!, statusCode: 200, httpVersion: "HTTP/1.1", headerFields: ["Content-Type": "application/json"])!
                    return (response, Data("{\"capabilities\":[\(capsJSON)]}".utf8))
                }
                if request.httpMethod == "GET", path.hasSuffix("/server") {
                    let capsJSON = captureLock.withLock { granted.map { "\"\($0)\"" }.joined(separator: ",") }
                    let advJSON = advertised.map { "\"\($0)\"" }.joined(separator: ",")
                    let serverJSON = """
                    {"protocolVersion":1,"instanceId":"studio","name":"Studio","appVersion":"0.73.0","capabilities":[\(capsJSON)],"serverCapabilities":[\(advJSON)],"connectionMode":"lan","serverTime":"2026-12-09T20:00:00Z","features":[]}
                    """
                    let response = HTTPURLResponse(url: request.url!, statusCode: 200, httpVersion: "HTTP/1.1", headerFields: ["Content-Type": "application/json"])!
                    return (response, Data(serverJSON.utf8))
                }
                let response = HTTPURLResponse(url: request.url!, statusCode: 200, httpVersion: "HTTP/1.1", headerFields: ["Content-Type": "application/json"])!
                return (response, Data("{\"workspaces\":[]}".utf8))
            }
            defer {
                AidenHostConnectionTests.SharedETagURLProtocol.handler = nil
                AidenHostConnectionTests.SharedETagURLProtocol.failHandler = nil
            }

            var baseInstallation = AidenDemoHosts.installation(instanceId: "studio", name: "studio")
            baseInstallation.deviceCapabilities = [.serverRead, .chatRead, .workspaceRead]
            baseInstallation.serverCapabilities = [.serverRead, .chatRead, .workspaceRead]
            let delegate = NegotiationCaptureDelegate(installation: baseInstallation)
            let connection = AidenHostConnection(
                installation: baseInstallation,
                credential: { "demo-test-credential" },
                clientFactory: { installation, credential in
                    AidenRemoteClient(endpoint: installation.endpoint, credential: credential, session: session)
                }
            )
            connection.delegate = delegate

            await connection.connect()

            XCTAssertTrue(delegate.installation.hasNegotiatedAccess(to: .scheduleCards), "\(mode): schedule:cards")
            XCTAssertTrue(delegate.installation.hasNegotiatedAccess(to: .botImages), "\(mode): bot:images")
            XCTAssertTrue(delegate.installation.hasNegotiatedAccess(to: .approvalCards), "\(mode): approval:cards")
            XCTAssertTrue(delegate.failedErrors.isEmpty, "\(mode): fallback succeeded without surfacing an error")
            let bodies = captureLock.withLock { postBodies }
            let singleGroupBodies = bodies.filter { $0.count == 1 }
            XCTAssertEqual(
                Set(singleGroupBodies.map { $0.joined(separator: ",") }),
                Set(["schedule:cards", "bot:images", "approval:cards"]),
                "\(mode): each fallback request should name one group, without re-sending others; bodies=\(bodies)"
            )
            if mode == "500" {
                XCTAssertEqual(bodies.count, 4, "\(mode): one failed batch plus three per-group fallbacks")
            } else {
                XCTAssertEqual(bodies.count, 3, "\(mode): three per-group fallbacks after the timed-out batch")
            }
        }
    }

    @MainActor
    func testProbeNegotiationFailureDoesNotRaiseAppWideError() async throws {
        let config = URLSessionConfiguration.ephemeral
        config.protocolClasses = [AidenHostConnectionTests.SharedETagURLProtocol.self]
        let session = URLSession(configuration: config)
        let advertised = ["server:read", "chat:read", "workspace:read", "bot:images"]
        AidenHostConnectionTests.SharedETagURLProtocol.handler = { request in
            let path = request.url?.path ?? ""
            if request.httpMethod == "POST", path.hasSuffix("/device/capabilities") {
                let capsJSON = advertised.map { "\"\($0)\"" }.joined(separator: ",")
                let response = HTTPURLResponse(url: request.url!, statusCode: 200, httpVersion: "HTTP/1.1", headerFields: ["Content-Type": "application/json"])!
                return (response, Data("{\"capabilities\":[\(capsJSON)]}".utf8))
            }
            if request.httpMethod == "GET", path.hasSuffix("/server") {
                let capsJSON = advertised.map { "\"\($0)\"" }.joined(separator: ",")
                let serverJSON = """
                {"protocolVersion":1,"instanceId":"studio","name":"Studio","appVersion":"0.73.0","capabilities":["server:read","chat:read","workspace:read"],"serverCapabilities":[\(capsJSON)],"connectionMode":"lan","serverTime":"2026-12-09T20:00:00Z","features":[]}
                """
                let response = HTTPURLResponse(url: request.url!, statusCode: 200, httpVersion: "HTTP/1.1", headerFields: ["Content-Type": "application/json"])!
                return (response, Data(serverJSON.utf8))
            }
            let response = HTTPURLResponse(url: request.url!, statusCode: 200, httpVersion: "HTTP/1.1", headerFields: ["Content-Type": "application/json"])!
            return (response, Data("{\"workspaces\":[]}".utf8))
        }
        defer { AidenHostConnectionTests.SharedETagURLProtocol.handler = nil }

        var baseInstallation = AidenDemoHosts.installation(instanceId: "studio", name: "studio")
        baseInstallation.deviceCapabilities = [.serverRead, .chatRead, .workspaceRead]
        baseInstallation.serverCapabilities = [.serverRead, .chatRead, .workspaceRead]
        let delegate = NegotiationCaptureDelegate(installation: baseInstallation)
        delegate.failDidNegotiateWith = AidenRemoteClientError.invalidResponse
        let connection = AidenHostConnection(
            installation: baseInstallation,
            credential: { "demo-test-credential" },
            clientFactory: { installation, credential in
                AidenRemoteClient(endpoint: installation.endpoint, credential: credential, session: session)
            }
        )
        connection.delegate = delegate

        await connection.connect(over: .probe)

        XCTAssertTrue(delegate.failedErrors.isEmpty, "Probe negotiation must not surface an app-wide error banner")
    }

    @MainActor
    func testSilentInteractiveReconnectNegotiationFailureDoesNotRaiseAppWideError() async throws {
        enum Scenario: String, CaseIterable {
            case delegateThrows
            case invalidResponse
            case mismatchedInstance
        }

        for scenario in Scenario.allCases {
            let config = URLSessionConfiguration.ephemeral
            config.protocolClasses = [AidenHostConnectionTests.SharedETagURLProtocol.self]
            let session = URLSession(configuration: config)
            let advertised = ["server:read", "chat:read", "workspace:read", "bot:images", "schedule:cards"]
            let lock = NSLock()
            var serverCallCount = 0
            AidenHostConnectionTests.SharedETagURLProtocol.handler = { request in
                let path = request.url?.path ?? ""
                if request.httpMethod == "POST", path.hasSuffix("/device/capabilities") {
                    if scenario == .invalidResponse {
                        let response = HTTPURLResponse(url: request.url!, statusCode: 200, httpVersion: "HTTP/1.1", headerFields: ["Content-Type": "application/json"])!
                        return (response, Data("not-json".utf8))
                    }
                    let capsJSON = advertised.map { "\"\($0)\"" }.joined(separator: ",")
                    let response = HTTPURLResponse(url: request.url!, statusCode: 200, httpVersion: "HTTP/1.1", headerFields: ["Content-Type": "application/json"])!
                    return (response, Data("{\"capabilities\":[\(capsJSON)]}".utf8))
                }
                if request.httpMethod == "GET", path.hasSuffix("/server") {
                    let callNumber = lock.withLock {
                        serverCallCount += 1
                        return serverCallCount
                    }
                    let returnedInstanceId = (scenario == .mismatchedInstance && callNumber > 1) ? "other-mac" : "studio"
                    let capsJSON = advertised.map { "\"\($0)\"" }.joined(separator: ",")
                    let serverJSON = """
                    {"protocolVersion":1,"instanceId":"\(returnedInstanceId)","name":"Studio","appVersion":"0.73.0","capabilities":["server:read","chat:read","workspace:read"],"serverCapabilities":[\(capsJSON)],"connectionMode":"lan","serverTime":"2026-12-09T20:00:00Z","features":["chat-tasks-v1"]}
                    """
                    let response = HTTPURLResponse(url: request.url!, statusCode: 200, httpVersion: "HTTP/1.1", headerFields: ["Content-Type": "application/json"])!
                    return (response, Data(serverJSON.utf8))
                }
                let response = HTTPURLResponse(url: request.url!, statusCode: 200, httpVersion: "HTTP/1.1", headerFields: ["Content-Type": "application/json"])!
                return (response, Data("{\"workspaces\":[]}".utf8))
            }
            defer { AidenHostConnectionTests.SharedETagURLProtocol.handler = nil }

            var baseInstallation = AidenDemoHosts.installation(instanceId: "studio", name: "studio")
            baseInstallation.deviceCapabilities = [.serverRead, .chatRead, .workspaceRead]
            baseInstallation.serverCapabilities = [.serverRead, .chatRead, .workspaceRead]
            let delegate = NegotiationCaptureDelegate(installation: baseInstallation)
            if scenario == .delegateThrows {
                delegate.failDidNegotiateWith = AidenRemoteClientError.invalidResponse
            }
            let connection = AidenHostConnection(
                installation: baseInstallation,
                credential: { "demo-test-credential" },
                clientFactory: { installation, credential in
                    AidenRemoteClient(endpoint: installation.endpoint, credential: credential, session: session)
                }
            )
            connection.delegate = delegate

            await connection.connect(over: .interactive, errorReporting: .none)

            XCTAssertTrue(
                delegate.failedErrors.isEmpty,
                "\(scenario.rawValue): foreground reconnect with errorReporting .none must not raise an alert"
            )
        }
    }
}
