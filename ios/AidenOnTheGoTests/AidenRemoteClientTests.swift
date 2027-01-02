import Foundation
import ImageIO
import UIKit
import XCTest
import zlib
@testable import AidenOnTheGo

final class AidenRemoteClientTests: XCTestCase {
    override func setUp() {
        super.setUp()
        AidenRemoteMockURLProtocol.handler = nil
        AidenRemoteMockURLProtocol.hold = nil
        AidenRemoteMockURLProtocol.epoch = UUID().uuidString
    }

    override func tearDown() {
        AidenRemoteMockURLProtocol.handler = nil
        AidenRemoteMockURLProtocol.hold = nil
        // Ends this test's epoch, which fails any request it left held.
        AidenRemoteMockURLProtocol.epoch = UUID().uuidString
        super.tearDown()
    }

    func testQuietProgressResumeCarriesEpochAndReportsOpenWithoutASnapshot() async throws {
        let opened = expectation(description: "Recognized progress cursor is live")
        AidenRemoteMockURLProtocol.handler = { request in
            XCTAssertEqual(request.value(forHTTPHeaderField: "Aiden-Progress-Epoch"), "epoch-original")
            XCTAssertEqual(request.value(forHTTPHeaderField: "Last-Event-ID"), "42")
            return (
                HTTPURLResponse(
                    url: request.url!, statusCode: 200, httpVersion: nil,
                    headerFields: ["Content-Type": "text/event-stream", "Aiden-Progress-Resumed": "true"])!, Data()
            )
        }
        for try await _ in makeClient().progressEvents(
            chatId: "chat-1", after: 42, epoch: "epoch-original",
            onOpen: { resumed in
                XCTAssertTrue(resumed)
                opened.fulfill()
            })
        { XCTFail("A quiet resumed channel must not manufacture a snapshot") }
        await fulfillment(of: [opened], timeout: 1)
    }

    func testRateLimitedProgressStreamCarriesTheServerDelayFromBodyOrHeader() async throws {
        func respondRateLimited(details: String?, retryAfter: String?, retryable: Bool = true) {
            AidenRemoteMockURLProtocol.handler = { request in
                var headers = ["Content-Type": "application/json"]
                if let retryAfter { headers["Retry-After"] = retryAfter }
                let detailsJSON = details.map { #","details":\#($0)"# } ?? ""
                let body =
                    #"{"error":{"code":"rate_limited","message":"Too many progress connections","requestId":"request-1","retryable":\#(retryable)\#(detailsJSON)}}"#
                return (
                    HTTPURLResponse(url: request.url!, statusCode: 429, httpVersion: nil, headerFields: headers)!,
                    Data(body.utf8)
                )
            }
        }
        func failure() async -> AidenRemoteClientError? {
            do {
                for try await _ in makeClient().progressEvents(chatId: "chat-1", after: 0, epoch: nil, onOpen: { _ in })
                {}
                XCTFail("A 429 must end the progress stream with an error")
                return nil
            } catch {
                return error as? AidenRemoteClientError
            }
        }

        respondRateLimited(details: #"{"retryAfterSeconds":5}"#, retryAfter: "9")
        var error = await failure()
        XCTAssertEqual(error?.isRetryableRateLimit, true)
        XCTAssertEqual(error?.serverRetryAfterSeconds, 5, "The envelope's delay wins over the header")

        respondRateLimited(details: nil, retryAfter: " 7 ")
        error = await failure()
        XCTAssertEqual(error?.serverRetryAfterSeconds, 7, "Without an envelope delay the header is used")

        respondRateLimited(details: #"{"retryAfterSeconds":3600}"#, retryAfter: nil)
        error = await failure()
        XCTAssertEqual(error?.serverRetryAfterSeconds, 60, "A long delay is clamped to a minute")

        respondRateLimited(details: nil, retryAfter: "0")
        error = await failure()
        XCTAssertEqual(error?.serverRetryAfterSeconds, 1, "A zero delay still waits a second")

        respondRateLimited(details: nil, retryAfter: "Wed, 21 Oct 2026 07:28:00 GMT")
        error = await failure()
        XCTAssertNil(error?.serverRetryAfterSeconds, "An HTTP-date Retry-After is ignored")

        respondRateLimited(details: #"{"retryAfterSeconds":5}"#, retryAfter: "5", retryable: false)
        error = await failure()
        XCTAssertEqual(error?.isRetryableRateLimit, false, "The server's retryable flag is kept as sent")
    }

    func testConditionalReadReusesValidatedBytesAndRejectsUnsolicited304() async throws {
        let client = makeClient()
        AidenRemoteMockURLProtocol.handler = { request in
            let cached = request.value(forHTTPHeaderField: "If-None-Match") != nil
            let response = HTTPURLResponse(
                url: request.url!, statusCode: cached ? 304 : 200, httpVersion: nil,
                headerFields: ["ETag": "W/\"snapshot\""])!
            let body =
                #"{"protocolVersion":1,"instanceId":"instance-1","name":"Home","appVersion":"1","capabilities":["server:read"],"serverCapabilities":["server:read"],"connectionMode":"lan","serverTime":"2026-10-06T00:00:00Z"}"#
            return (response, cached ? Data() : Data(body.utf8))
        }
        let first = try await client.server()
        let second = try await client.server()
        XCTAssertEqual(first.name, "Home")
        XCTAssertEqual(second.name, "Home")
        AidenRemoteMockURLProtocol.handler = { request in
            XCTAssertNil(request.value(forHTTPHeaderField: "If-None-Match"))
            return (HTTPURLResponse(url: request.url!, statusCode: 304, httpVersion: nil, headerFields: nil)!, Data())
        }
        do {
            _ = try await makeClient().server()
            XCTFail("A new client must not reuse another client's private bytes")
        } catch {}
    }

    func testClientDeviceIdentityPrefersSpecificUserAssignedName() {
        XCTAssertEqual(
            AidenClientDeviceIdentity.displayName(
                userAssignedName: "  Sambit’s   iPhone ",
                hostName: "fallback-phone.local",
                deviceType: .iphone,
                vendorIdentifier: nil
            ),
            "Sambit’s iPhone"
        )
    }

    func testClientDeviceIdentityUsesHostnameWhenUIKitNameIsGeneric() {
        XCTAssertEqual(
            AidenClientDeviceIdentity.displayName(
                userAssignedName: "iPhone",
                hostName: "Sambits-iPhone.local.",
                deviceType: .iphone,
                vendorIdentifier: nil
            ),
            "Sambits-iPhone"
        )
    }

    func testClientDeviceIdentityUsesStableTypedFallbackWhenNamesAreGeneric() {
        let identifier = UUID(uuidString: "12345678-90AB-CDEF-1234-567890ABCDEF")
        XCTAssertEqual(
            AidenClientDeviceIdentity.displayName(
                userAssignedName: "iPad",
                hostName: "localhost",
                deviceType: .ipad,
                vendorIdentifier: identifier
            ),
            "iPad · 123456"
        )
        XCTAssertEqual(
            AidenClientDeviceIdentity.displayName(
                userAssignedName: "Aiden On The Go",
                hostName: "iPhone.local",
                deviceType: .iphone,
                vendorIdentifier: nil
            ),
            "iPhone for Aiden"
        )
    }

    func testClientDeviceIdentityRejectsInvisibleNamesAndBoundsVisibleNames() {
        XCTAssertEqual(
            AidenClientDeviceIdentity.displayName(
                userAssignedName: "Unsafe\u{0000}Name",
                hostName: String(repeating: "A", count: 100),
                deviceType: .iphone,
                vendorIdentifier: nil
            ).count,
            80
        )
    }

    func testAuthenticatedDeviceIdentityRefreshUsesBoundedRoute() async throws {
        let session = makeSession()
        AidenRemoteMockURLProtocol.handler = { request in
            XCTAssertEqual(
                request.url?.absoluteString,
                "https://aiden.test/api/aiden/v1/device/identity"
            )
            XCTAssertEqual(request.httpMethod, "PATCH")
            XCTAssertEqual(
                request.value(forHTTPHeaderField: "Authorization"), "Bearer \(String(repeating: "C", count: 43))")
            let object = try XCTUnwrap(
                JSONSerialization.jsonObject(with: Self.bodyData(request)) as? [String: Any]
            )
            XCTAssertEqual(object as NSDictionary, ["name": "Sambit’s iPhone"] as NSDictionary)
            return Self.response(
                for: request,
                status: 200,
                json: #"{"name":"Sambit’s iPhone"}"#
            )
        }
        let client = AidenRemoteClient(
            endpoint: try XCTUnwrap(URL(string: "https://aiden.test/api/aiden/v1")),
            credential: String(repeating: "C", count: 43),
            session: session
        )
        try await client.updateDeviceIdentity(name: "Sambit’s iPhone")
    }

    func testPairingUsesBootstrapSecretWithoutBearerAndValidatesExchange() async throws {
        let now = Date(timeIntervalSince1970: 1_787_100_000)
        let bootstrap = makeBootstrap(now: now)
        let payload = makePairingPayload(bootstrap: bootstrap)
        let session = makeSession()
        AidenRemoteMockURLProtocol.handler = { request in
            XCTAssertEqual(request.url?.absoluteString, "https://aiden.test/api/aiden/v1/pairing/exchange")
            XCTAssertEqual(request.httpMethod, "POST")
            XCTAssertEqual(request.value(forHTTPHeaderField: "Aiden-Protocol-Version"), "1")
            XCTAssertNil(request.value(forHTTPHeaderField: "Authorization"))
            let body = try Self.bodyData(request)
            let object = try XCTUnwrap(JSONSerialization.jsonObject(with: body) as? [String: Any])
            XCTAssertEqual(object["secret"] as? String, String(repeating: "B", count: 43))
            XCTAssertEqual(object["deviceName"] as? String, "Sambit's iPhone")
            XCTAssertEqual(object["deviceType"] as? String, "iphone")
            XCTAssertEqual(object["clientVersion"] as? String, "1.0")
            XCTAssertEqual(object["acceptsDisplayName"] as? Bool, true)
            XCTAssertEqual(object["acceptsBotCapabilities"] as? Bool, true)
            XCTAssertEqual(object["acceptsProgressCapabilities"] as? Bool, true)
            return Self.response(
                for: request,
                status: 200,
                json: """
                    {
                      "protocolVersion": 1,
                      "instanceId": "instance-1",
                      "deviceId": "device-1",
                      "credential": "\(String(repeating: "C", count: 43))",
                      "capabilities": ["server:read", "workspace:read", "workspace:manage"],
                      "endpoint": "https://aiden.test/api/aiden/v1",
                      "serverSpkiSha256": "\(bootstrap.serverSpkiSha256)",
                      "futurePairingMetadata": {"safe": true}
                    }
                    """
            )
        }

        let exchange = try await AidenRemoteClient.pair(
            payload: payload,
            deviceName: "Sambit's iPhone",
            deviceType: .iphone,
            clientVersion: "1.0",
            session: session,
            now: now
        )

        XCTAssertEqual(exchange.instanceId, "instance-1")
        XCTAssertEqual(exchange.deviceId, "device-1")
        XCTAssertEqual(exchange.capabilities, [.serverRead, .workspaceRead, .workspaceManage])
    }

    func testPairingOmitsBotCapabilityOptInWhenMobileRolloutIsDisabled() async throws {
        let now = Date(timeIntervalSince1970: 1_787_100_000)
        let bootstrap = makeBootstrap(now: now)
        let session = makeSession()
        AidenRemoteMockURLProtocol.handler = { request in
            let body = try Self.bodyData(request)
            let object = try XCTUnwrap(JSONSerialization.jsonObject(with: body) as? [String: Any])
            XCTAssertEqual(object["acceptsBotCapabilities"] as? Bool, false)
            return Self.response(
                for: request,
                status: 200,
                json: """
                    {
                      "protocolVersion": 1,
                      "instanceId": "instance-1",
                      "deviceId": "device-1",
                      "credential": "\(String(repeating: "C", count: 43))",
                      "capabilities": ["server:read", "workspace:read"],
                      "endpoint": "https://aiden.test/api/aiden/v1",
                      "serverSpkiSha256": "\(bootstrap.serverSpkiSha256)"
                    }
                    """
            )
        }

        _ = try await AidenRemoteClient.pair(
            payload: makePairingPayload(bootstrap: bootstrap),
            deviceName: "iPhone",
            deviceType: .iphone,
            clientVersion: "1.0",
            acceptsBotCapabilities: false,
            session: session,
            now: now
        )
    }

    func testManualPairingDecryptsSharedNodeVectorAndBindsSelectedEndpoint() async throws {
        let vectorURL = try XCTUnwrap(
            Bundle(for: Self.self).url(forResource: "manual-pairing-vector", withExtension: "json")
        )
        let vectorData = try Data(contentsOf: vectorURL)
        let vector = try XCTUnwrap(
            JSONSerialization.jsonObject(with: vectorData) as? [String: Any]
        )
        let code = try XCTUnwrap(vector["code"] as? String)
        _ = try XCTUnwrap(vector["payload"] as? String)
        let bootstrap = try XCTUnwrap(vector["bootstrap"] as? [String: Any])
        let bootstrapData = try JSONSerialization.data(withJSONObject: bootstrap, options: [.sortedKeys])
        let endpoint = try XCTUnwrap(URL(string: "https://aiden-fixture.example.test/api/aiden/v1"))
        let session = makeSession()
        AidenRemoteMockURLProtocol.handler = { request in
            XCTAssertEqual(
                request.url?.absoluteString,
                "https://aiden-fixture.example.test/api/aiden/v1/pairing/manual-bootstrap"
            )
            XCTAssertEqual(request.httpMethod, "POST")
            XCTAssertNil(request.value(forHTTPHeaderField: "Authorization"))
            XCTAssertEqual(try Self.bodyData(request), Data("{}".utf8))
            let response = try XCTUnwrap(
                HTTPURLResponse(
                    url: try XCTUnwrap(request.url),
                    statusCode: 200,
                    httpVersion: "HTTP/1.1",
                    headerFields: [
                        "Content-Type": "application/json",
                        "Aiden-Protocol-Version": "1",
                    ]
                ))
            return (response, bootstrapData)
        }

        let payload = try await AidenRemoteClient.manualPairingPayload(
            code: code.lowercased(),
            endpoint: endpoint,
            session: session,
            now: Date(timeIntervalSince1970: 1_787_331_600)
        )
        XCTAssertEqual(payload.kind, AidenRemoteContractFixture.PairingPayload.kindValue)
        XCTAssertEqual(payload.bootstrap.instanceId, "instance_fixture_01")
        XCTAssertEqual(payload.bootstrap.endpoint, endpoint)
        XCTAssertEqual(payload.bootstrap.secret, "AQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQE")
        XCTAssertEqual(payload.trust.mode, .system)

        do {
            _ = try await AidenRemoteClient.manualPairingPayload(
                code: "1123-4567-89AB-CDEF-GHJK",
                endpoint: endpoint,
                session: session,
                now: Date(timeIntervalSince1970: 1_787_331_600)
            )
            XCTFail("Wrong setup code unexpectedly decrypted the pairing payload.")
        } catch {
            XCTAssertEqual(error as? AidenManualPairingError, .decryptionFailed)
        }

        let otherEndpoint = try XCTUnwrap(URL(string: "https://other-aiden.example.test/api/aiden/v1"))
        AidenRemoteMockURLProtocol.handler = { request in
            XCTAssertEqual(
                request.url?.absoluteString,
                "https://other-aiden.example.test/api/aiden/v1/pairing/manual-bootstrap"
            )
            let response = try XCTUnwrap(
                HTTPURLResponse(
                    url: try XCTUnwrap(request.url),
                    statusCode: 200,
                    httpVersion: "HTTP/1.1",
                    headerFields: [
                        "Content-Type": "application/json",
                        "Aiden-Protocol-Version": "1",
                    ]
                ))
            return (response, bootstrapData)
        }
        do {
            _ = try await AidenRemoteClient.manualPairingPayload(
                code: code,
                endpoint: otherEndpoint,
                session: session,
                now: Date(timeIntervalSince1970: 1_787_331_600)
            )
            XCTFail("A setup envelope for another Mac endpoint was accepted.")
        } catch {
            XCTAssertEqual(error as? AidenManualPairingError, .endpointMismatch)
        }

        // Nearby discovery reports the Bonjour name with its case; the
        // desktop's payload carries it lowercased. Both name the same Mac.
        let discoveredEndpoint = try XCTUnwrap(URL(string: "https://Aiden-Fixture.Example.Test/api/aiden/v1"))
        AidenRemoteMockURLProtocol.handler = { request in
            XCTAssertEqual(request.url?.path, "/api/aiden/v1/pairing/manual-bootstrap")
            let response = try XCTUnwrap(
                HTTPURLResponse(
                    url: try XCTUnwrap(request.url),
                    statusCode: 200,
                    httpVersion: "HTTP/1.1",
                    headerFields: [
                        "Content-Type": "application/json",
                        "Aiden-Protocol-Version": "1",
                    ]
                ))
            return (response, bootstrapData)
        }
        let discoveredPayload = try await AidenRemoteClient.manualPairingPayload(
            code: code,
            endpoint: discoveredEndpoint,
            session: session,
            now: Date(timeIntervalSince1970: 1_787_331_600)
        )
        XCTAssertEqual(discoveredPayload.bootstrap.endpoint, endpoint)
    }

    func testManualPairingCodeRejectsAmbiguousUnicodeAndInvalidLength() throws {
        XCTAssertEqual(
            try AidenRemoteClient.normalizeManualPairingCode("0123-4567-89ab-cdef-ghjk"),
            "0123456789ABCDEFGHJK"
        )
        for invalid in [
            "0123-4567-89AB-CDEF-GHJI",
            "0123-4567-89AB-CDEF-GHJＫ",
            "ß123-4567-89AB-CDEF-GHJK",
            "ﬀ23-4567-89AB-CDEF-GHJK",
            "ſ123-4567-89AB-CDEF-GHJK",
            "0123-4567-89AB-CDEF",
            "0123-4567-89AB-CDEF-GHJK-X",
        ] {
            XCTAssertThrowsError(try AidenRemoteClient.normalizeManualPairingCode(invalid)) {
                XCTAssertEqual($0 as? AidenManualPairingError, .invalidCode)
            }
        }
    }

    func testManualPairingBootstrapRequiresCanonicalUnpaddedBase64URL() throws {
        let vectorURL = try XCTUnwrap(
            Bundle(for: Self.self).url(forResource: "manual-pairing-vector", withExtension: "json")
        )
        let vector = try XCTUnwrap(
            JSONSerialization.jsonObject(with: Data(contentsOf: vectorURL)) as? [String: Any]
        )
        let original = try XCTUnwrap(vector["bootstrap"] as? [String: Any])
        XCTAssertNoThrow(
            try AidenRemoteJSONDecoder.decodeManualPairingBootstrap(
                from: JSONSerialization.data(withJSONObject: original)
            ))

        var padded = original
        padded["salt"] = try XCTUnwrap(original["salt"] as? String) + "=="
        XCTAssertThrowsError(
            try AidenRemoteJSONDecoder.decodeManualPairingBootstrap(
                from: JSONSerialization.data(withJSONObject: padded)
            ))

        var standardAlphabet = original
        standardAlphabet["ciphertext"] = try XCTUnwrap(original["ciphertext"] as? String)
            .replacingOccurrences(of: "-", with: "+")
            .replacingOccurrences(of: "_", with: "/")
        XCTAssertThrowsError(
            try AidenRemoteJSONDecoder.decodeManualPairingBootstrap(
                from: JSONSerialization.data(withJSONObject: standardAlphabet)
            ))
    }

    func testManualPairingBootstrapStopsAtTheTransportByteLimit() async throws {
        let endpoint = try XCTUnwrap(URL(string: "https://bounded-aiden.example.test/api/aiden/v1"))
        let session = makeSession()
        AidenRemoteMockURLProtocol.handler = { request in
            let response = try XCTUnwrap(
                HTTPURLResponse(
                    url: try XCTUnwrap(request.url),
                    statusCode: 200,
                    httpVersion: "HTTP/1.1",
                    headerFields: [
                        "Content-Type": "application/json",
                        "Content-Length": "20000",
                        "Aiden-Protocol-Version": "1",
                    ]
                ))
            return (response, Data(repeating: 0x41, count: 20_000))
        }
        do {
            _ = try await AidenRemoteClient.manualPairingPayload(
                code: "0123-4567-89AB-CDEF-GHJK",
                endpoint: endpoint,
                session: session
            )
            XCTFail("An oversized unauthenticated bootstrap response was buffered.")
        } catch {
            XCTAssertEqual(error as? AidenRemoteContractError, .payloadTooLarge)
        }
    }

    func testPairingRetriesFrozenFourFieldShapeForStrictEarlyV1Server() async throws {
        let now = Date(timeIntervalSince1970: 1_787_100_000)
        let bootstrap = makeBootstrap(now: now)
        let payload = makePairingPayload(bootstrap: bootstrap)
        let session = makeSession()
        var attempts = 0
        AidenRemoteMockURLProtocol.handler = { request in
            attempts += 1
            let object = try XCTUnwrap(
                JSONSerialization.jsonObject(with: Self.bodyData(request)) as? [String: Any]
            )
            if attempts == 1 {
                XCTAssertEqual(object["acceptsDisplayName"] as? Bool, true)
                XCTAssertEqual(object["acceptsBotCapabilities"] as? Bool, true)
                return Self.response(
                    for: request,
                    status: 400,
                    json:
                        #"{"error":{"code":"invalid_request","message":"Pairing details are invalid.","requestId":"request-legacy","retryable":false}}"#
                )
            }
            XCTAssertEqual(Set(object.keys), ["secret", "deviceName", "deviceType", "clientVersion"])
            return Self.response(
                for: request,
                status: 200,
                json: """
                    {
                      "protocolVersion": 1,
                      "instanceId": "instance-1",
                      "deviceId": "device-1",
                      "credential": "\(String(repeating: "C", count: 43))",
                      "capabilities": ["server:read"],
                      "endpoint": "https://aiden.test/api/aiden/v1",
                      "serverSpkiSha256": "\(bootstrap.serverSpkiSha256)"
                    }
                    """
            )
        }

        let exchange = try await AidenRemoteClient.pair(
            payload: payload,
            deviceName: "Legacy Test Phone",
            deviceType: .iphone,
            clientVersion: "1.0",
            session: session,
            now: now
        )
        XCTAssertEqual(attempts, 2)
        XCTAssertNil(exchange.displayName)
    }

    func testServerSeparatesDeviceGrantsFromSupportAndIgnoresAdditiveFields() async throws {
        let client = makeClient()
        AidenRemoteMockURLProtocol.handler = { request in
            XCTAssertEqual(request.url?.absoluteString, "https://aiden.test/api/aiden/v1/server")
            return Self.response(
                for: request,
                status: 200,
                json: """
                    {
                      "protocolVersion": 1,
                      "instanceId": "instance-1",
                      "name": "Home Mac",
                      "appVersion": "1.0",
                      "capabilities": ["server:read", "bot:read"],
                      "serverCapabilities": ["server:read", "bot:read", "bot:write"],
                      "deviceName": "Sambit’s iPhone",
                      "connectionMode": "lan",
                      "serverTime": "2026-08-19T07:00:00.000Z",
                      "futurePresentation": {"safe": true}
                    }
                    """
            )
        }

        let server = try await client.server()
        XCTAssertEqual(server.capabilities, [.serverRead, .botRead])
        XCTAssertEqual(server.serverCapabilities, [.serverRead, .botRead, .botWrite])
        XCTAssertEqual(server.deviceName, "Sambit’s iPhone")
    }

    func testServerRequiresValidIdentityAndDeviceGrantFields() throws {
        let missingIdentity = Data(
            """
            {"protocolVersion":1,"name":"Mac","appVersion":"1.0",
            "capabilities":["server:read"],"connectionMode":"lan",
            "serverTime":"2026-08-19T07:00:00.000Z"}
            """.utf8)
        XCTAssertThrowsError(try AidenRemoteJSONDecoder.decode(AidenServer.self, from: missingIdentity))

        let missingGrants = Data(
            """
            {"protocolVersion":1,"instanceId":"instance-1","name":"Mac","appVersion":"1.0",
            "connectionMode":"lan","serverTime":"2026-08-19T07:00:00.000Z"}
            """.utf8)
        XCTAssertThrowsError(try AidenRemoteJSONDecoder.decode(AidenServer.self, from: missingGrants))

        let nullSupport = Data(
            """
            {"protocolVersion":1,"instanceId":"instance-1","name":"Mac","appVersion":"1.0",
            "capabilities":["server:read"],"serverCapabilities":null,"connectionMode":"lan",
            "serverTime":"2026-08-19T07:00:00.000Z"}
            """.utf8)
        XCTAssertThrowsError(try AidenRemoteJSONDecoder.decode(AidenServer.self, from: nullSupport))
    }

    func testCanonicalChatSummaryFixtureAndServerFeatureAdvertisementDecode() throws {
        let fixture: AidenRemoteContractFixture = try botFixtureValue(at: [])
        let server = fixture.server
        XCTAssertTrue(server.supportsChatSummaries)
        XCTAssertEqual(
            server.features,
            [
                AidenServer.chatSummariesFeature,
                AidenServer.chatVisualsFeature,
                AidenServer.chatTasksFeature,
                AidenServer.chatAgentsFeature,
                AidenServer.chatRunInputFeature,
                AidenServer.chatQuestionPromptsFeature,
                AidenServer.chatSkillsFeature,
                AidenServer.chatAgentInterruptFeature,
                AidenServer.chatReadStateFeature,
                AidenBotDeletion.hostFeature,
                AidenBotHostFeature.durableSession,
                AidenBotHostFeature.routines,
                AidenBotHostFeature.connectionRequests,
                AidenBotHostFeature.presets,
                AidenBotHostFeature.memory,
                AidenBotHostFeature.proactive,
                AidenServer.speechRequestGzipFeature,
                AidenServer.chatTriageFeature,
            ])
        XCTAssertTrue(server.supportsChatAgentInterrupt)
        XCTAssertTrue(server.supportsChatReadState)
        XCTAssertTrue(server.supportsChatTriage)

        let page = fixture.chatSummaries
        XCTAssertEqual(
            page.summaries.map(\.id),
            [
                "chat_fixture_summary_02",
                "chat_fixture_summary_01",
            ])
        XCTAssertEqual(page.summaries.map(\.activity), [.active, .idle])
        XCTAssertEqual(page.summaries.map(\.titlePending), [true, false])
        XCTAssertEqual(page.summaries.map(\.rowState), [.needsApproval, .idle])
        XCTAssertEqual(page.summaries.map(\.displayRowState), [.needsApproval, .idle])
        XCTAssertEqual(page.summaries.map(\.unread), [false, true])
        XCTAssertEqual(page.summaries.map(\.lastRunFailed), [false, true])
        XCTAssertEqual(page.summaries.map(\.showsFailed), [false, true])
        XCTAssertNotNil(page.nextCursor)
    }

    func testChatSummaryFailedRunIsAdditiveAndSaysFailedOnlyWhileUnread() throws {
        var object = try XCTUnwrap(
            JSONSerialization.jsonObject(with: botFixtureData(at: ["chatSummaries"])) as? [String: Any]
        )
        var summaries = try XCTUnwrap(object["summaries"] as? [[String: Any]])
        // A pre-revision-36 Mac omits the hint: an unread row keeps its dot.
        summaries[1].removeValue(forKey: "lastRunFailed")
        object["summaries"] = summaries
        let data = try JSONSerialization.data(withJSONObject: object, options: [.sortedKeys])
        let page = try AidenRemoteJSONDecoder.decode(AidenChatSummaryPage.self, from: data)
        let legacy = try XCTUnwrap(page.summaries.last)
        XCTAssertTrue(legacy.unread)
        XCTAssertFalse(legacy.lastRunFailed)
        XCTAssertFalse(legacy.showsFailed)

        let fixture: AidenRemoteContractFixture = try botFixtureValue(at: [])
        var failed = try XCTUnwrap(
            fixture.chatSummaries.summaries.first { $0.id == "chat_fixture_summary_01" }
        )
        XCTAssertTrue(failed.showsFailed)
        // Viewing the chat clears unread, and Failed goes with the dot.
        failed.unread = false
        XCTAssertTrue(failed.lastRunFailed)
        XCTAssertFalse(failed.showsFailed)
    }

    func testChatSummaryInboxSignalsDecodeAndAMalformedOrUnknownBucketFallsBackToLocalPlacement() throws {
        // Revision 50 summaries carry the host's Inbox placement and triage.
        var object = try XCTUnwrap(
            JSONSerialization.jsonObject(with: botFixtureData(at: ["chatSummaries"])) as? [String: Any]
        )
        let withSignals = try XCTUnwrap(object["summaries"] as? [[String: Any]])
        let decode = { (summaries: [[String: Any]]) throws -> [AidenChatSummary] in
            object["summaries"] = summaries
            let data = try JSONSerialization.data(withJSONObject: object, options: [.sortedKeys])
            return try AidenRemoteJSONDecoder.decode(AidenChatSummaryPage.self, from: data).summaries
        }
        func timestamp(_ value: Any?) throws -> Date {
            try Self.remoteDate(XCTUnwrap(value as? String))
        }

        let current = try decode(withSignals)
        let approval = try XCTUnwrap(current.first { $0.id == "chat_fixture_summary_02" })
        let failed = try XCTUnwrap(current.first { $0.id == "chat_fixture_summary_01" })
        let approvalJSON = try XCTUnwrap(withSignals.first { $0["id"] as? String == "chat_fixture_summary_02" })
        let failedJSON = try XCTUnwrap(withSignals.first { $0["id"] as? String == "chat_fixture_summary_01" })
        XCTAssertEqual(approval.inbox.bucket, .needsYou)
        XCTAssertEqual(approval.inbox.sortAt, try timestamp(approvalJSON["inboxSortAt"]))
        XCTAssertEqual(approval.inbox.attentionSince, try timestamp(approvalJSON["attentionSince"]))
        XCTAssertEqual(failed.inbox.bucket, .needsYou)
        XCTAssertEqual(failed.inbox.pinnedAt, try timestamp(failedJSON["pinnedAt"]))
        XCTAssertEqual(failed.inbox.snoozedUntil, try timestamp(failedJSON["snoozedUntil"]))
        XCTAssertEqual(failed.inbox.triageRevision, failedJSON["triageRevision"] as? Int)

        // A bucket this build does not know, or a broken field from a buggy
        // host, leaves the row without host placement but still decodes.
        var malformed = withSignals
        let approvalIndex = try XCTUnwrap(malformed.firstIndex { $0["id"] as? String == "chat_fixture_summary_02" })
        let failedIndex = try XCTUnwrap(malformed.firstIndex { $0["id"] as? String == "chat_fixture_summary_01" })
        malformed[approvalIndex]["inboxBucket"] = "later_maybe"
        malformed[approvalIndex]["attentionSince"] = 7
        malformed[failedIndex]["inboxSortAt"] = false
        malformed[failedIndex]["triageRevision"] = "three"
        let degraded = try decode(malformed)
        let unknown = try XCTUnwrap(degraded.first { $0.id == "chat_fixture_summary_02" })
        let unsorted = try XCTUnwrap(degraded.first { $0.id == "chat_fixture_summary_01" })
        XCTAssertNil(unknown.inbox.bucket)
        XCTAssertNil(unknown.inbox.sortAt)
        XCTAssertNil(unknown.inbox.attentionSince)
        XCTAssertNil(unsorted.inbox.bucket, "A bucket without its sort time is not used.")
        XCTAssertNil(unsorted.inbox.triageRevision)
        XCTAssertEqual(unsorted.inbox.pinnedAt, failed.inbox.pinnedAt)
        XCTAssertEqual(degraded.map(\.displayRowState), current.map(\.displayRowState))

        // With no host bucket the phone places the row itself; with one it
        // agrees with the host for a closed chat.
        let now = try timestamp(failedJSON["updatedAt"]).addingTimeInterval(60)
        XCTAssertEqual(AidenInbox.placement(for: unknown, isOpen: false, now: now).section, .needsYou)
        XCTAssertEqual(AidenInbox.placement(for: approval, isOpen: false, now: now).section, .needsYou)
    }

    func testChatSummaryInboxSignalsSurviveTheSummaryCacheAndADetailReconcile() async throws {
        let root = FileManager.default.temporaryDirectory
            .appending(path: "aiden-inbox-cache-tests-\(UUID().uuidString)", directoryHint: .isDirectory)
        defer { try? FileManager.default.removeItem(at: root) }
        let cache = AidenChatCache(root: root)
        let page = try AidenRemoteJSONDecoder.decode(
            AidenChatSummaryPage.self,
            from: botFixtureData(at: ["chatSummaries"])
        )
        var summaries = page.summaries
        // The host sends milliseconds; the cache keeps them, so a cached
        // snooze wakes and a cached pin orders exactly as the Mac's do.
        // `.002` is stored as a double just under it, which a truncating
        // formatter would write back as `.001`.
        let snoozed = try Self.remoteDate("2026-09-10T09:00:00.002Z")
        let pinned = try Self.remoteDate("2026-09-10T09:00:00.123Z")
        summaries[0].inbox.snoozedUntil = snoozed
        summaries[0].inbox.pinnedAt = pinned
        try await cache.saveChatSummaries(
            .init(summaries: summaries, nextCursor: nil),
            instanceId: "inbox", writeToken: cache.reserveChatWrite()
        )
        let restored = await cache.loadChatSummaries(instanceId: "inbox")
        XCTAssertEqual(restored?.summaries.map(\.inbox), summaries.map(\.inbox))
        XCTAssertEqual(restored?.summaries.first?.inbox.snoozedUntil, snoozed)
        XCTAssertEqual(restored?.summaries.first?.inbox.pinnedAt, pinned)
        let encoder = JSONEncoder()
        encoder.dateEncodingStrategy = AidenChatCacheDates.encoding
        XCTAssertEqual(
            String(decoding: try encoder.encode([snoozed, pinned]), as: UTF8.self),
            #"["2026-09-10T09:00:00.002Z","2026-09-10T09:00:00.123Z"]"#
        )

        // Files written by earlier builds kept whole seconds and still load.
        let decoder = JSONDecoder()
        decoder.dateDecodingStrategy = AidenChatCacheDates.decoding
        let legacy = try decoder.decode(
            [Date].self, from: Data(#"["2026-09-10T09:00:00Z","2026-09-10T09:00:00.250Z"]"#.utf8))
        XCTAssertEqual(legacy.map(\.timeIntervalSince1970), [1_789_030_800, 1_789_030_800.25])

        // A detail update rebuilds the row from the chat; its triage stays,
        // and the host placement it no longer describes is dropped.
        let failed = try XCTUnwrap(summaries.first { $0.id == "chat_fixture_summary_01" })
        var detail = sampleChatForInbox(id: failed.id, workspaceId: failed.workspaceId)
        detail.updatedAt = failed.updatedAt.addingTimeInterval(5)
        try await cache.reconcileChatSummary(detail, instanceId: "inbox", writeToken: cache.reserveChatWrite())
        let reloaded = await cache.loadChatSummaries(instanceId: "inbox")
        let reconciled = try XCTUnwrap(reloaded?.summaries.first { $0.id == failed.id })
        XCTAssertEqual(reconciled.inbox.pinnedAt, failed.inbox.pinnedAt)
        XCTAssertEqual(reconciled.inbox.snoozedUntil, failed.inbox.snoozedUntil)
        XCTAssertEqual(reconciled.inbox.triageRevision, 3)
        XCTAssertNil(reconciled.inbox.bucket)
    }

    func testChatSummaryRowStateIsAdditiveAndLocalActivityOutranksAStaleServerState() throws {
        var object = try XCTUnwrap(
            JSONSerialization.jsonObject(with: botFixtureData(at: ["chatSummaries"])) as? [String: Any]
        )
        var summaries = try XCTUnwrap(object["summaries"] as? [[String: Any]])
        // A pre-revision-18 Mac omits both fields; an unknown future state is
        // tolerated rather than failing the whole page.
        summaries[0].removeValue(forKey: "rowState")
        summaries[0].removeValue(forKey: "unread")
        summaries[1]["rowState"] = "needs_coffee"
        object["summaries"] = summaries
        let data = try JSONSerialization.data(withJSONObject: object, options: [.sortedKeys])
        let page = try AidenRemoteJSONDecoder.decode(AidenChatSummaryPage.self, from: data)
        XCTAssertEqual(page.summaries.map(\.rowState), [nil, nil])
        XCTAssertEqual(page.summaries.map(\.unread), [false, true])
        // Old Macs: activity alone still drives Working vs Idle.
        XCTAssertEqual(page.summaries.map(\.displayRowState), [.working, .idle])

        var waiting = try XCTUnwrap(page.summaries.first)
        waiting.rowState = .needsInput
        XCTAssertEqual(waiting.displayRowState, .needsInput)
        // Once the local stream settles, a stale attention state must not linger.
        waiting.activity = .idle
        XCTAssertEqual(waiting.displayRowState, .idle)

        var wrongType = summaries
        wrongType[0]["unread"] = "yes"
        object["summaries"] = wrongType
        let invalid = try JSONSerialization.data(withJSONObject: object, options: [.sortedKeys])
        XCTAssertThrowsError(try AidenRemoteJSONDecoder.decode(AidenChatSummaryPage.self, from: invalid))
    }

    func testReadBoundaryBelongsToOpenedSnapshotEvenWhenLaterOutputSharesItsTimestamp() throws {
        let time = Date(timeIntervalSince1970: 500)
        var chat = AidenChat(
            id: "chat-read", workspaceId: "workspace", title: "Read", providerId: nil, modelId: nil, messages: [],
            createdAt: time, updatedAt: time, revision: "r1")
        XCTAssertNil(chat.lastViewedMessageId)
        chat.messages = [AidenChatMessage(id: "message-1", role: .user, text: "Hello", createdAt: time)]
        let opened = chat
        chat.messages.append(AidenChatMessage(id: "message-2", role: .assistant, text: "Reply", createdAt: time))
        XCTAssertEqual(opened.lastViewedMessageId, "message-1")
        XCTAssertEqual(chat.lastViewedMessageId, "message-2")
    }

    func testMarkChatReadPostsAnEmptyOrTargetedJSONBody() async throws {
        let client = makeClient()
        var bodies: [String] = []
        AidenRemoteMockURLProtocol.handler = { request in
            XCTAssertEqual(request.httpMethod, "POST")
            XCTAssertEqual(request.url?.path, "/api/aiden/v1/chats/chat_fixture_summary_01/read")
            XCTAssertEqual(request.value(forHTTPHeaderField: "Content-Type"), "application/json")
            bodies.append(String(decoding: (try? Self.bodyData(request)) ?? Data(), as: UTF8.self))
            return Self.response(for: request, status: 204, data: Data())
        }

        try await client.markChatRead(id: "chat_fixture_summary_01")
        try await client.markChatRead(id: "chat_fixture_summary_01", throughMessageId: "message-7")
        XCTAssertEqual(bodies, ["{}", #"{"throughMessageId":"message-7"}"#])
    }

    func testLegacyInboxReadUsesBoundedWindowAndRejectsChangedSummary() async throws {
        let client = makeClient()
        let page = try AidenRemoteJSONDecoder.decode(
            AidenChatSummaryPage.self, from: botFixtureData(at: ["chatSummaries"]))
        var row = try XCTUnwrap(page.summaries.first)
        row.inbox.lastAssistantMessageId = nil
        var changed = false
        var reads: [String] = []
        AidenRemoteMockURLProtocol.handler = { request in
            let path = request.url?.path ?? ""
            if path.hasSuffix("/messages") {
                XCTAssertEqual(request.url?.query, "limit=1")
                let json = """
                    {"chatId":"\(row.id)","revision":"\(row.revision)",
                    "messages":[{"id":"last-shown","role":"assistant","text":"reply","createdAt":"2026-08-18T19:01:00.000Z"}],"hasOlder":true}
                    """
                return Self.response(for: request, status: 200, json: json)
            }
            if path.hasSuffix("/chat-summaries") {
                var object =
                    try! JSONSerialization.jsonObject(with: self.botFixtureData(at: ["chatSummaries"]))
                    as! [String: Any]
                var rows = object["summaries"] as! [[String: Any]]
                if changed { rows[0]["revision"] = "rev_XXXXXXXXXXXXXXXXXXXXXXXXXXXXXXXXXXXXXXXXXXX" }
                object["summaries"] = rows
                return Self.response(
                    for: request, status: 200, data: try! JSONSerialization.data(withJSONObject: object))
            }
            if path.hasSuffix("/read") {
                reads.append((try? Self.jsonBody(request))?["throughMessageId"] as? String ?? "")
                return Self.response(for: request, status: 204, data: Data())
            }
            XCTFail("A full transcript was requested: \(path)")
            return Self.response(for: request, status: 413, data: Data())
        }
        try await client.markInboxRead(through: row, supportsMessagesWindow: true)
        XCTAssertEqual(reads, ["last-shown"])
        changed = true
        do {
            try await client.markInboxRead(through: row, supportsMessagesWindow: true)
            XCTFail("A changed row must not be marked read")
        } catch {}
        XCTAssertEqual(reads, ["last-shown"])
    }

    func testSetChatTriageSendsOnlyTheChangedFieldsWithAnIdempotencyKeyAndReadsAConflict() async throws {
        let client = makeClient()
        var bodies: [[String: Any]] = []
        var keys: [String] = []
        var conflict = false
        AidenRemoteMockURLProtocol.handler = { request in
            XCTAssertEqual(request.httpMethod, "POST")
            XCTAssertEqual(request.url?.path, "/api/aiden/v1/chats/chat_fixture_summary_01/triage")
            keys.append(request.value(forHTTPHeaderField: "Idempotency-Key") ?? "")
            let body = (try? Self.bodyData(request)).flatMap { try? JSONSerialization.jsonObject(with: $0) }
            bodies.append(body as? [String: Any] ?? [:])
            if conflict {
                return Self.response(
                    for: request, status: 409,
                    json:
                        #"{"error":{"code":"revision_conflict","message":"Triage changed.","requestId":"r1","retryable":false,"details":{"currentRevision":"5"}}}"#
                )
            }
            return Self.response(
                for: request, status: 200,
                json:
                    #"{"chatId":"chat_fixture_summary_01","revision":4,"updatedAt":"2026-08-18T19:05:00.000Z","doneAt":"2026-08-18T19:05:00.000Z","snoozedUntil":"2026-08-19T09:00:00.000Z"}"#
            )
        }

        let done = try await client.setChatTriage(chatId: "chat_fixture_summary_01", change: .done(true), ifRevision: 3)
        XCTAssertEqual(done.revision, 4)
        XCTAssertEqual(done.doneAt, try Self.remoteDate("2026-08-18T19:05:00.000Z"))
        XCTAssertNil(done.pinnedAt)
        let until = try Self.remoteDate("2026-08-19T09:00:00.000Z")
        _ = try await client.setChatTriage(
            chatId: "chat_fixture_summary_01", change: .snooze(until: until), ifRevision: nil)
        _ = try await client.setChatTriage(chatId: "chat_fixture_summary_01", change: .wake, ifRevision: 0)

        XCTAssertEqual(bodies[0] as NSDictionary, ["done": true, "ifRevision": 3])
        XCTAssertEqual(bodies[1] as NSDictionary, ["snoozeUntil": "2026-08-19T09:00:00.000Z"])
        XCTAssertEqual(bodies[2] as NSDictionary, ["snoozeUntil": NSNull(), "ifRevision": 0])
        let historicalDone = try Self.remoteDate("2026-08-18T18:00:00.000Z")
        _ = try await client.setChatTriage(
            chatId: "chat_fixture_summary_01", change: AidenChatTriageChange(done: true, restoreDoneAt: historicalDone),
            ifRevision: 4)
        XCTAssertEqual(
            bodies[3] as NSDictionary, ["done": true, "restoreDoneAt": "2026-08-18T18:00:00.000Z", "ifRevision": 4])
        // Each write is its own idempotent request, in the host's key alphabet.
        XCTAssertEqual(Set(keys).count, 4)
        for key in keys {
            XCTAssertNotNil(key.range(of: #"^[\x21-\x7e]{16,128}$"#, options: .regularExpression))
        }

        conflict = true
        do {
            _ = try await client.setChatTriage(chatId: "chat_fixture_summary_01", change: .done(true), ifRevision: 3)
            XCTFail("A stale revision must throw.")
        } catch let error as AidenRemoteClientError {
            XCTAssertTrue(error.isRevisionConflict)
        }
    }

    func testATriageAnswerBelowRevisionOneIsRefused() throws {
        // A write always leaves revision 1 or later, so an answer at 0 is not
        // one the phone can base its next ifRevision or Undo on.
        func decode(_ revision: Int) throws -> AidenChatTriageResult {
            try AidenRemoteJSONDecoder.decode(
                AidenChatTriageResult.self,
                from: Data(
                    #"{"chatId":"chat_fixture_summary_01","revision":\#(revision),"updatedAt":"2026-08-18T19:05:00.000Z"}"#
                        .utf8)
            )
        }
        XCTAssertEqual(try decode(1).revision, 1)
        XCTAssertThrowsError(try decode(0))
        XCTAssertThrowsError(try decode(-2))
    }

    func testChatSummaryDecoderToleratesAdditiveFieldsButRejectsMissingRequiredFields() throws {
        var object = try XCTUnwrap(
            JSONSerialization.jsonObject(with: botFixtureData(at: ["chatSummaries"])) as? [String: Any]
        )
        var summaries = try XCTUnwrap(object["summaries"] as? [[String: Any]])
        summaries[0]["futurePresentation"] = ["badge": "safe"]
        object["summaries"] = summaries
        object["futurePageMetadata"] = true
        let additive = try JSONSerialization.data(withJSONObject: object, options: [.sortedKeys])
        XCTAssertNoThrow(try AidenRemoteJSONDecoder.decode(AidenChatSummaryPage.self, from: additive))

        for field in [
            "id", "workspaceId", "title", "titlePending", "createdAt", "updatedAt", "revision", "activity",
        ] {
            var invalid = summaries[0]
            invalid.removeValue(forKey: field)
            let data = try JSONSerialization.data(
                withJSONObject: ["summaries": [invalid]],
                options: [.sortedKeys]
            )
            XCTAssertThrowsError(
                try AidenRemoteJSONDecoder.decode(AidenChatSummaryPage.self, from: data),
                "Missing required field \(field) must fail closed."
            )
        }

        object["nextCursor"] = NSNull()
        let nullCursor = try JSONSerialization.data(withJSONObject: object, options: [.sortedKeys])
        XCTAssertThrowsError(try AidenRemoteJSONDecoder.decode(AidenChatSummaryPage.self, from: nullCursor))
    }

    func testChatSummaryDecoderRecursivelyRejectsPrivateProjectionFields() throws {
        var object = try XCTUnwrap(
            JSONSerialization.jsonObject(with: botFixtureData(at: ["chatSummaries"])) as? [String: Any]
        )
        var summaries = try XCTUnwrap(object["summaries"] as? [[String: Any]])
        summaries[0]["futurePresentation"] = [
            "nested": ["subagentProjectionNotices": ["private Mac-only context"]]
        ]
        object["summaries"] = summaries
        let data = try JSONSerialization.data(withJSONObject: object, options: [.sortedKeys])

        XCTAssertThrowsError(try AidenRemoteJSONDecoder.decode(AidenChatSummaryPage.self, from: data)) {
            guard case AidenRemoteContractError.unsafePayloadField("subagentProjectionNotices") = $0 else {
                return XCTFail("Expected the recursive private-field denial, got \($0)")
            }
        }

        var fixtureRoot = try XCTUnwrap(
            JSONSerialization.jsonObject(with: botFixtureData(at: [])) as? [String: Any]
        )
        fixtureRoot["chatSummaries"] = object
        let fixtureData = try JSONSerialization.data(withJSONObject: fixtureRoot, options: [.sortedKeys])
        XCTAssertThrowsError(
            try AidenRemoteJSONDecoder.decode(AidenRemoteContractFixture.self, from: fixtureData)
        )

        for forbiddenField in [
            "messages", "attachments", "htmlArtifacts", "outcome", "timeline", "reasoning",
            "botId", "providerId", "modelId", "preview",
        ] {
            var forbiddenObject = try XCTUnwrap(
                JSONSerialization.jsonObject(with: botFixtureData(at: ["chatSummaries"])) as? [String: Any]
            )
            var forbiddenSummaries = try XCTUnwrap(forbiddenObject["summaries"] as? [[String: Any]])
            forbiddenSummaries[0]["futurePresentation"] = [
                "nested": [forbiddenField: "private detail"]
            ]
            forbiddenObject["summaries"] = forbiddenSummaries
            let forbiddenData = try JSONSerialization.data(
                withJSONObject: forbiddenObject,
                options: [.sortedKeys]
            )
            XCTAssertThrowsError(
                try AidenRemoteJSONDecoder.decode(AidenChatSummaryPage.self, from: forbiddenData),
                "Summary payload field \(forbiddenField) must fail closed."
            )
        }

        for privateAlias in [
            "childParentRunId",
            "children_latest_messages",
            "subagentProjectionNotices",
            "subagent-run-history",
            "childTimedOut",
        ] {
            var aliasObject = try XCTUnwrap(
                JSONSerialization.jsonObject(with: botFixtureData(at: ["chatSummaries"])) as? [String: Any]
            )
            var aliasSummaries = try XCTUnwrap(aliasObject["summaries"] as? [[String: Any]])
            aliasSummaries[0]["futurePresentation"] = [
                "nested": [[privateAlias: "private child state"]]
            ]
            aliasObject["summaries"] = aliasSummaries
            let aliasData = try JSONSerialization.data(withJSONObject: aliasObject, options: [.sortedKeys])
            XCTAssertThrowsError(
                try AidenRemoteJSONDecoder.decode(AidenChatSummaryPage.self, from: aliasData),
                "Segmented private alias \(privateAlias) must fail closed."
            )
        }

        var harmlessObject = try XCTUnwrap(
            JSONSerialization.jsonObject(with: botFixtureData(at: ["chatSummaries"])) as? [String: Any]
        )
        var harmlessSummaries = try XCTUnwrap(harmlessObject["summaries"] as? [[String: Any]])
        harmlessSummaries[0]["futurePresentation"] = [
            "nested": ["agentStatus": "safe", "childhood": "safe", "childrenPlayground": "safe"]
        ]
        harmlessObject["summaries"] = harmlessSummaries
        XCTAssertNoThrow(
            try AidenRemoteJSONDecoder.decode(
                AidenChatSummaryPage.self,
                from: JSONSerialization.data(withJSONObject: harmlessObject, options: [.sortedKeys])
            ))
    }

    func testRegularChatDecoderRejectsNestedPrivateChildAliases() throws {
        let chat = Data(
            """
            {"id":"chat-regular","workspaceId":"workspace-regular","title":"Regular",
            "messages":[],"createdAt":"2026-08-19T07:00:00.000Z",
            "updatedAt":"2026-08-19T07:01:00.000Z","revision":"legacy-revision",
            "futurePresentation":{"nested":[{"childParentRunId":"private-run"}]}}
            """.utf8)
        XCTAssertThrowsError(try AidenRemoteJSONDecoder.decode(AidenChat.self, from: chat)) {
            guard case AidenRemoteContractError.unsafePayloadField("childParentRunId") = $0 else {
                return XCTFail("Expected private child alias rejection, got \($0)")
            }
        }
    }

    func testLegacyChatListFallbackRejectsNestedPrivateChildAliases() async throws {
        let client = makeClient()
        AidenRemoteMockURLProtocol.handler = { request in
            Self.response(
                for: request,
                status: 200,
                json: """
                    {"chats":[{"id":"chat-regular","workspaceId":"workspace-regular","title":"Regular",
                    "messages":[],"createdAt":"2026-08-19T07:00:00.000Z",
                    "updatedAt":"2026-08-19T07:01:00.000Z","revision":"legacy-revision",
                    "futurePresentation":{"nested":{"childrenLatestMessages":[]}}}]}
                    """
            )
        }

        do {
            _ = try await client.preferredChatSummaries(advertised: false)
            XCTFail("Legacy chat lists must reject private child projections.")
        } catch AidenRemoteClientError.invalidResponse {
            // The HTTP client reports contract rejection through its public error.
        }
    }

    func testChatSummaryDecoderRejectsInvalidActivityOrderingDuplicatesAndBounds() throws {
        let valid = try XCTUnwrap(
            JSONSerialization.jsonObject(with: botFixtureData(at: ["chatSummaries"])) as? [String: Any]
        )
        let summaries = try XCTUnwrap(valid["summaries"] as? [[String: Any]])

        var unknownActivity = summaries[0]
        unknownActivity["activity"] = "working"
        XCTAssertThrowsError(
            try AidenRemoteJSONDecoder.decode(
                AidenChatSummaryPage.self,
                from: JSONSerialization.data(withJSONObject: ["summaries": [unknownActivity]])
            ))

        XCTAssertThrowsError(
            try AidenRemoteJSONDecoder.decode(
                AidenChatSummaryPage.self,
                from: JSONSerialization.data(withJSONObject: ["summaries": Array(summaries.reversed())])
            ))
        XCTAssertThrowsError(
            try AidenRemoteJSONDecoder.decode(
                AidenChatSummaryPage.self,
                from: JSONSerialization.data(withJSONObject: ["summaries": [summaries[0], summaries[0]]])
            ))

        var oversizedTitle = summaries[0]
        oversizedTitle["title"] = String(repeating: "x", count: 1_025)
        XCTAssertThrowsError(
            try AidenRemoteJSONDecoder.decode(
                AidenChatSummaryPage.self,
                from: JSONSerialization.data(withJSONObject: ["summaries": [oversizedTitle]])
            ))

        for (field, value) in [
            ("id", "unsafe/id"),
            ("workspaceId", "unsafe workspace"),
            ("revision", "legacy-revision"),
        ] {
            var invalid = summaries[0]
            invalid[field] = value
            XCTAssertThrowsError(
                try AidenRemoteJSONDecoder.decode(
                    AidenChatSummaryPage.self,
                    from: JSONSerialization.data(withJSONObject: ["summaries": [invalid]])
                ))
        }

        var invalidCursorPage = valid
        invalidCursorPage["nextCursor"] = "cur_missing-signature"
        XCTAssertThrowsError(
            try AidenRemoteJSONDecoder.decode(
                AidenChatSummaryPage.self,
                from: JSONSerialization.data(withJSONObject: invalidCursorPage)
            ))
    }

    func testServerFeaturesTolerateUnknownBoundedTokensAndRejectInvalidSets() throws {
        var serverObject = try XCTUnwrap(
            JSONSerialization.jsonObject(with: botFixtureData(at: ["server"])) as? [String: Any]
        )
        serverObject["features"] = ["chat-summaries-v1", "future-safe-feature"]
        let additive = try JSONSerialization.data(withJSONObject: serverObject, options: [.sortedKeys])
        let server = try AidenRemoteJSONDecoder.decode(AidenServer.self, from: additive)
        XCTAssertTrue(server.supportsChatSummaries)
        XCTAssertEqual(server.features.last, "future-safe-feature")

        serverObject["features"] = (0..<32).map { "feature-\($0)" }
        XCTAssertNoThrow(
            try AidenRemoteJSONDecoder.decode(
                AidenServer.self,
                from: JSONSerialization.data(withJSONObject: serverObject, options: [.sortedKeys])
            ))

        let invalidFeatureSets: [Any] = [
            ["chat-summaries-v1", "chat-summaries-v1"],
            ["Uppercase"],
            [String(repeating: "x", count: 65)],
            (0..<33).map { "feature-\($0)" },
            NSNull(),
        ]
        for invalidFeatures in invalidFeatureSets {
            serverObject["features"] = invalidFeatures
            let data = try JSONSerialization.data(withJSONObject: serverObject, options: [.sortedKeys])
            XCTAssertThrowsError(try AidenRemoteJSONDecoder.decode(AidenServer.self, from: data))
        }
    }

    func testPreferredChatSummariesUsesAdvertisedEndpointAndFallsBackForOldMacs() async throws {
        let client = makeClient()
        let fixture = try botFixtureData(at: ["chatSummaries"])
        var step = 0
        AidenRemoteMockURLProtocol.handler = { request in
            step += 1
            switch step {
            case 1:
                XCTAssertEqual(request.url?.path, "/api/aiden/v1/chat-summaries")
                XCTAssertEqual(
                    URLComponents(url: request.url!, resolvingAgainstBaseURL: false)?.queryItems,
                    [URLQueryItem(name: "limit", value: "200")]
                )
                return Self.response(for: request, status: 200, data: fixture)
            case 2:
                XCTAssertEqual(request.url?.path, "/api/aiden/v1/chats")
                return Self.response(for: request, status: 200, json: #"{"chats":[]}"#)
            default:
                XCTFail("Unexpected summary fallback request")
                return Self.response(for: request, status: 500, json: "{}")
            }
        }

        let preferred = try await client.preferredChatSummaries(advertised: true, limit: 200)
        XCTAssertEqual(preferred.summaries.count, 2)
        let oldMac = try await client.preferredChatSummaries(advertised: false)
        XCTAssertEqual(oldMac.summaries, [])
        XCTAssertEqual(step, 2)
    }

    func testAdvertisedChatSummaryFailureSurfacesWithoutLegacyDowngrade() async throws {
        let client = makeClient()
        var requests = 0
        AidenRemoteMockURLProtocol.handler = { request in
            requests += 1
            XCTAssertEqual(request.url?.path, "/api/aiden/v1/chat-summaries")
            return Self.response(
                for: request,
                status: 404,
                json:
                    #"{"error":{"code":"not_found","message":"Unavailable","requestId":"request-1","retryable":false}}"#
            )
        }

        do {
            _ = try await client.preferredChatSummaries(advertised: true)
            XCTFail("An advertised endpoint failure must not be hidden by legacy fallback.")
        } catch let AidenRemoteClientError.server(statusCode, _) {
            XCTAssertEqual(statusCode, 404)
        }
        XCTAssertEqual(requests, 1)
    }

    func testLegacyChatFallbackPreservesRevisionForMutationIfMatch() async throws {
        let client = makeClient()
        let legacyRevision = "legacy-chat-revision-7"
        let legacyChat = """
            {"id":"chat-legacy","workspaceId":"workspace-legacy","title":"Legacy",
            "messages":[],"createdAt":"2026-08-19T07:00:00.000Z",
            "updatedAt":"2026-08-19T07:01:00.000Z","revision":"\(legacyRevision)"}
            """
        var step = 0
        AidenRemoteMockURLProtocol.handler = { request in
            step += 1
            switch step {
            case 1:
                XCTAssertEqual(request.url?.path, "/api/aiden/v1/chats")
                return Self.response(for: request, status: 200, json: "{\"chats\":[\(legacyChat)]}")
            case 2:
                XCTAssertEqual(request.url?.path, "/api/aiden/v1/chats/chat-legacy")
                XCTAssertEqual(request.httpMethod, "PATCH")
                XCTAssertEqual(request.value(forHTTPHeaderField: "If-Match"), legacyRevision)
                return Self.response(for: request, status: 200, json: legacyChat)
            default:
                XCTFail("Unexpected legacy mutation request")
                return Self.response(for: request, status: 500, json: "{}")
            }
        }

        let page = try await client.preferredChatSummaries(advertised: false)
        let summary = try XCTUnwrap(page.summaries.first)
        XCTAssertEqual(summary.revision, legacyRevision)
        _ = try await client.updateChat(id: summary.id, revision: summary.revision, title: "Renamed")
        XCTAssertEqual(step, 2)
    }

    func testWorkspaceListUsesBearerAndStrictAidenProtocolHeader() async throws {
        let client = makeClient()
        AidenRemoteMockURLProtocol.handler = { request in
            XCTAssertEqual(request.url?.absoluteString, "https://aiden.test/api/aiden/v1/workspaces")
            XCTAssertEqual(request.value(forHTTPHeaderField: "Authorization"), "Bearer device-credential")
            XCTAssertEqual(request.value(forHTTPHeaderField: "Aiden-Protocol-Version"), "1")
            return Self.response(
                for: request,
                status: 200,
                json: """
                    {"workspaces":[{
                      "id":"workspace-1","name":"Aiden Agent","permission":"ask",
                      "memoryEnabled":false,
                      "hasFolder":true,"isManagedWorktree":false,
                      "repositoryName":"aiden-agent",
                      "git":{"isRepo":true,"branch":"main","uncommitted":2},
                      "createdAt":"2026-08-19T07:00:00.000Z",
                      "updatedAt":"2026-08-19T07:01:00.000Z","revision":"rev-1"
                    }]}
                    """
            )
        }

        let workspaces = try await client.workspaces()
        XCTAssertEqual(workspaces.count, 1)
        XCTAssertEqual(workspaces[0].permission, .ask)
        XCTAssertFalse(workspaces[0].memoryEnabled)
        XCTAssertEqual(workspaces[0].git?.uncommitted, 2)
    }

    func testMemorySettingsUseRevisionCheckedForegroundMutation() async throws {
        let client = makeClient()
        var step = 0
        AidenRemoteMockURLProtocol.handler = { request in
            defer { step += 1 }
            XCTAssertEqual(request.url?.path, "/api/aiden/v1/memory/settings")
            if step == 0 {
                XCTAssertEqual(request.httpMethod, "GET")
                return Self.response(for: request, status: 200, json: #"{"enabled":true,"revision":"rev_memory_1"}"#)
            }
            XCTAssertEqual(request.httpMethod, "PATCH")
            XCTAssertEqual(request.value(forHTTPHeaderField: "If-Match"), "rev_memory_1")
            let body = try Self.bodyData(request)
            let payload = try XCTUnwrap(JSONSerialization.jsonObject(with: body) as? [String: Any])
            XCTAssertEqual(payload["enabled"] as? Bool, false)
            XCTAssertEqual(payload["confirmedForeground"] as? Bool, true)
            return Self.response(for: request, status: 200, json: #"{"enabled":false,"revision":"rev_memory_2"}"#)
        }

        let current = try await client.memorySettings()
        XCTAssertTrue(current.enabled)
        let saved = try await client.updateMemorySettings(revision: current.revision, enabled: false)
        XCTAssertFalse(saved.enabled)
        XCTAssertEqual(step, 2)
    }

    func testSpendingReadsAndAllowMoreCarryTheRevisionAndAnEmptyBody() async throws {
        let client = makeClient()
        let reached = try botFixtureData(at: ["spending", "chatReached"])
        let allowed = try botFixtureData(at: ["spending", "chatAllowMore", "response"])
        let month = try botFixtureData(at: ["spending", "bot"])
        var step = 0
        AidenRemoteMockURLProtocol.handler = { request in
            step += 1
            switch step {
            case 1:
                XCTAssertEqual(request.httpMethod, "GET")
                XCTAssertEqual(request.url?.path, "/api/aiden/v1/chats/chat_fixture_01/spending")
                return Self.response(for: request, status: 200, data: reached)
            case 2:
                XCTAssertEqual(request.httpMethod, "POST")
                XCTAssertEqual(request.url?.path, "/api/aiden/v1/chats/chat_fixture_01/spending/allow-more")
                XCTAssertEqual(request.value(forHTTPHeaderField: "If-Match"), "sp_fixture_chat_1")
                XCTAssertEqual(try Self.jsonBody(request).count, 0)
                return Self.response(for: request, status: 200, data: allowed)
            default:
                XCTAssertEqual(request.url?.path, "/api/aiden/v1/bots/bot_fixture_01/spending")
                return Self.response(for: request, status: 200, data: month)
            }
        }

        let read = try await client.spending(owner: .chat("chat_fixture_01"))
        let status = try XCTUnwrap(read.spending)
        XCTAssertEqual(status.state, .reached)
        XCTAssertEqual(status.spentUsd, 5.37)
        let allowedMore = try await client.allowMoreSpending(owner: .chat("chat_fixture_01"), revision: status.revision)
        let after = try XCTUnwrap(allowedMore.spending)
        XCTAssertEqual(after.state, .under)
        XCTAssertEqual(after.allowedUsd, 10)
        let botRead = try await client.spending(owner: .bot("bot_fixture_01"))
        let bot = try XCTUnwrap(botRead.spending)
        XCTAssertEqual(bot.period, .month)
        XCTAssertNotNil(bot.periodEnd)
        XCTAssertEqual(step, 3)
    }

    func testSpendingStatusDecodesNoLimitAndRefusesBadAmounts() throws {
        let none: AidenSpendingStatus = try botFixtureValue(at: ["spending", "none"])
        XCTAssertNil(none.spending)
        XCTAssertThrowsError(try AidenRemoteJSONDecoder.decode(AidenSpendingStatus.self, from: Data("{}".utf8)))
        var raw = try XCTUnwrap(
            JSONSerialization.jsonObject(with: botFixtureData(at: ["spending", "chat"])) as? [String: Any]
        )
        var spending = try XCTUnwrap(raw["spending"] as? [String: Any])
        spending["allowedUsd"] = 1
        raw["spending"] = spending
        XCTAssertThrowsError(
            try AidenRemoteJSONDecoder.decode(
                AidenSpendingStatus.self, from: JSONSerialization.data(withJSONObject: raw))
        )
    }

    func testBackgroundJobRoutesReadTheChatsJobsAndStopOneWithAnEmptyBody() async throws {
        let client = makeClient()
        let list = try botFixtureData(at: ["backgroundJobs", "list"])
        let stopped = try botFixtureData(at: ["backgroundJobs", "stop", "response"])
        var step = 0
        AidenRemoteMockURLProtocol.handler = { request in
            step += 1
            if step == 1 {
                XCTAssertEqual(request.httpMethod, "GET")
                XCTAssertEqual(request.url?.path, "/api/aiden/v1/chats/chat_fixture_01/jobs")
                return Self.response(for: request, status: 200, data: list)
            }
            XCTAssertEqual(request.httpMethod, "POST")
            XCTAssertEqual(request.url?.path, "/api/aiden/v1/chats/chat_fixture_01/jobs/job_1a2b3c4d/stop")
            XCTAssertEqual(try Self.jsonBody(request).count, 0)
            return Self.response(for: request, status: 200, data: stopped)
        }

        let read = try await client.backgroundJobs(chatId: "chat_fixture_01")
        XCTAssertEqual(read.jobs.map(\.state), [.running, .running, .failed])
        XCTAssertEqual(read.jobs[0].ports, [5173])
        XCTAssertTrue(read.jobs[1].fromCommand)
        XCTAssertEqual(read.jobs[2].exitCode, 1)
        let after = try await client.stopBackgroundJob(chatId: "chat_fixture_01", jobId: "job_1a2b3c4d")
        let job = try XCTUnwrap(after.jobs.first { $0.id == "job_1a2b3c4d" })
        XCTAssertEqual(job.state, .stopped)
        XCTAssertEqual(job.endReason, "person")
        XCTAssertEqual(step, 2)
        await assertInvalidResponse {
            try await client.stopBackgroundJob(chatId: "chat_fixture_01", jobId: "../server")
        }
    }

    func testBackgroundJobsRefuseWhatAPhoneCannotShow() throws {
        let raw = try XCTUnwrap(
            JSONSerialization.jsonObject(with: botFixtureData(at: ["backgroundJobs", "list"])) as? [String: Any]
        )
        let jobs = try XCTUnwrap(raw["jobs"] as? [[String: Any]])
        func refuses(_ change: (inout [String: Any]) -> Void, _ why: String) {
            var job = jobs[0]
            change(&job)
            let data = try? JSONSerialization.data(withJSONObject: ["jobs": [job]])
            XCTAssertThrowsError(try AidenRemoteJSONDecoder.decode(AidenBackgroundJobs.self, from: data ?? Data()), why)
        }
        refuses({ $0["endedAt"] = "2026-10-29T09:05:00.000Z" }, "a running job has no end time")
        refuses({ $0["ports"] = [70_000] }, "ports are TCP ports")
        refuses({ $0["exitCode"] = 0 }, "a running job has no exit code")
        refuses({ $0["command"] = "npm run dev" }, "no unknown fields")
        refuses({ $0["id"] = "job_1" }, "ids are job ids")
        let twice = try JSONSerialization.data(withJSONObject: ["jobs": [jobs[0], jobs[0]]])
        XCTAssertThrowsError(try AidenRemoteJSONDecoder.decode(AidenBackgroundJobs.self, from: twice))
    }

    /// Revision 64: a missing-folder refusal says why and whether the chat can
    /// continue elsewhere. Older Macs send no details, and a reason this build
    /// doesn't know reads as nil instead of failing the whole error.
    func testMissingFolderRefusalDetailsDecodeAndOnlyAnOfferedRefusalCanContinue() throws {
        func decode(_ data: Data) throws -> (AidenRemoteErrorEnvelope.Body, AidenContinueInNewChatRefusal?) {
            let body = try AidenRemoteJSONDecoder.decode(AidenRemoteErrorEnvelope.self, from: data).error
            return (
                body, AidenContinueInNewChatRefusal(error: AidenRemoteClientError.server(statusCode: 409, body: body))
            )
        }
        let refusedData = try botFixtureData(at: ["continueInNewChat", "refused"])
        let (refused, offer) = try decode(refusedData)
        XCTAssertEqual(refused.code.rawValue, "workspace_unavailable")
        XCTAssertEqual(refused.details?.reason, .folderMissing)
        XCTAssertEqual(refused.details?.canContinueInNewChat, true)
        XCTAssertEqual(offer?.reason, .folderMissing)
        XCTAssertTrue(offer?.message.contains("folder is missing on your computer") == true, "the host's own sentence")

        let (plain, plainOffer) = try decode(botFixtureData(at: ["continueInNewChat", "plainRefusal"]))
        XCTAssertNil(plain.details)
        XCTAssertNil(plainOffer, "an older Mac never offers the action")

        var raw = try XCTUnwrap(JSONSerialization.jsonObject(with: refusedData) as? [String: Any])
        var error = try XCTUnwrap(raw["error"] as? [String: Any])
        error["details"] = ["reason": "drive_unplugged", "canContinueInNewChat": true]
        raw["error"] = error
        let (unknown, unknownOffer) = try decode(JSONSerialization.data(withJSONObject: raw))
        XCTAssertEqual(unknown.details?.canContinueInNewChat, true)
        XCTAssertNil(unknown.details?.reason)
        XCTAssertNotNil(unknownOffer)

        error["details"] = ["reason": "worktree_missing", "canContinueInNewChat": false]
        raw["error"] = error
        let (declined, declinedOffer) = try decode(JSONSerialization.data(withJSONObject: raw))
        XCTAssertEqual(declined.details?.reason, .worktreeMissing)
        XCTAssertNil(declinedOffer, "a chat the Mac cannot continue is not offered")
    }

    /// Revision 64: the capability is an opt-in asked for alone, because older
    /// phones refuse detail keys they don't know.
    func testContinueInNewChatIsAnOptInNegotiatedAlone() async throws {
        let section = try XCTUnwrap(
            JSONSerialization.jsonObject(with: botFixtureData(at: ["continueInNewChat"])) as? [String: Any]
        )
        let capability = try XCTUnwrap(section["capability"] as? String)
        XCTAssertEqual(AidenRemoteCapability(rawValue: capability), .chatContinueInNewChat)
        XCTAssertFalse(AidenRemoteCapability.v1Known.contains(.chatContinueInNewChat))
        XCTAssertTrue(AidenRemoteCapability.phoneNegotiable.contains(.chatContinueInNewChat))
        let askedForAlone = await MainActor.run { AidenRemoteCoordinator.capabilitiesAskedForAlone }
        XCTAssertTrue(askedForAlone.contains([.chatContinueInNewChat]))
        AidenRemoteMockURLProtocol.handler = { request in
            XCTAssertEqual(request.url?.path, "/api/aiden/v1/device/capabilities")
            XCTAssertEqual(try Self.jsonBody(request)["accepts"] as? [String], [capability])
            return Self.response(
                for: request, status: 200,
                json: #"{"capabilities":["chat:read","chat:write","chat:continue-in-new-chat"]}"#)
        }
        let grants = try await makeClient().updateDeviceCapabilities(accepts: [.chatContinueInNewChat])
        XCTAssertTrue(grants.contains(.chatContinueInNewChat))
    }

    /// Revision 70: the Agent Slider is an opt-in asked for alone, because a Mac
    /// saves a sent selection only for a phone that holds it.
    func testAgentSliderIsAnOptInNegotiatedAlone() async throws {
        let section = try XCTUnwrap(
            JSONSerialization.jsonObject(with: botFixtureData(at: ["agentSlider"])) as? [String: Any]
        )
        let capability = try XCTUnwrap(section["capability"] as? String)
        XCTAssertEqual(AidenRemoteCapability(rawValue: capability), .chatAgentSlider)
        XCTAssertFalse(AidenRemoteCapability.v1Known.contains(.chatAgentSlider))
        XCTAssertTrue(AidenRemoteCapability.phoneNegotiable.contains(.chatAgentSlider))
        let askedForAlone = await MainActor.run { AidenRemoteCoordinator.capabilitiesAskedForAlone }
        XCTAssertTrue(askedForAlone.contains([.chatAgentSlider]))
        AidenRemoteMockURLProtocol.handler = { request in
            XCTAssertEqual(request.url?.path, "/api/aiden/v1/device/capabilities")
            XCTAssertEqual(try Self.jsonBody(request)["accepts"] as? [String], [capability])
            return Self.response(
                for: request, status: 200, json: #"{"capabilities":["chat:read","chat:write","chat:agent-slider"]}"#)
        }
        let grants = try await makeClient().updateDeviceCapabilities(accepts: [.chatAgentSlider])
        XCTAssertTrue(grants.contains(.chatAgentSlider))
    }

    // MARK: Revision 71, the phone direction batch

    private func phoneDirectionObject(_ key: String) throws -> [String: Any] {
        try XCTUnwrap(
            JSONSerialization.jsonObject(with: botFixtureData(at: ["phoneDirection", key])) as? [String: Any]
        )
    }

    private func decodeJSON<Value: Decodable>(_ type: Value.Type, _ object: Any) throws -> Value {
        try AidenRemoteJSONDecoder.decode(type, from: JSONSerialization.data(withJSONObject: object))
    }

    /// `bot:last-active` and `bot:memory-text` are opt-ins a Mac before
    /// revision 71 refuses by name, so each is asked for alone.
    func testPhoneDirectionOptInsAreNegotiatedAlone() async throws {
        let names = try XCTUnwrap(
            JSONSerialization.jsonObject(with: botFixtureData(at: ["phoneDirection", "capabilities"])) as? [String]
        )
        XCTAssertEqual(names.map(AidenRemoteCapability.init(rawValue:)), [.botLastActive, .botMemoryText])
        let askedForAlone = await MainActor.run { AidenRemoteCoordinator.capabilitiesAskedForAlone }
        for capability in [AidenRemoteCapability.botLastActive, .botMemoryText] {
            XCTAssertFalse(AidenRemoteCapability.v1Known.contains(capability))
            XCTAssertTrue(AidenRemoteCapability.phoneNegotiable.contains(capability))
            XCTAssertTrue(askedForAlone.contains([capability]), capability.rawValue)
            AidenRemoteMockURLProtocol.handler = { request in
                XCTAssertEqual(request.url?.path, "/api/aiden/v1/device/capabilities")
                XCTAssertEqual(try Self.jsonBody(request)["accepts"] as? [String], [capability.rawValue])
                return Self.response(
                    for: request,
                    status: 200,
                    json: #"{"capabilities":["bot:read","\#(capability.rawValue)"]}"#
                )
            }
            let grants = try await makeClient().updateDeviceCapabilities(accepts: [capability])
            XCTAssertTrue(grants.contains(capability))
        }
    }

    func testServerNamesItsHostAndAnUnreadableHostNeverFailsTheRead() throws {
        let server: AidenServer = try botFixtureValue(at: ["server"])
        XCTAssertEqual(server.host, AidenServerHost(platform: .darwin, kind: .desktop))
        XCTAssertEqual(server.host?.isMac, true)
        XCTAssertEqual(server.host?.isHeadlessServer, false)

        var raw = try XCTUnwrap(JSONSerialization.jsonObject(with: botFixtureData(at: ["server"])) as? [String: Any])
        raw["host"] = ["platform": "linux", "kind": "server"]
        XCTAssertEqual(try decodeJSON(AidenServer.self, raw).host, AidenServerHost(platform: .linux, kind: .server))
        raw["host"] = ["platform": "freebsd", "kind": "server"]
        XCTAssertEqual(try decodeJSON(AidenServer.self, raw).host?.platform, .other)
        raw["host"] = ["platform": "darwin", "kind": "toaster"]
        XCTAssertNil(try decodeJSON(AidenServer.self, raw).host)
        raw["host"] = "darwin"
        XCTAssertNil(try decodeJSON(AidenServer.self, raw).host)
        raw["host"] = nil
        let older = try decodeJSON(AidenServer.self, raw)
        XCTAssertNil(older.host)
        XCTAssertEqual(older.instanceId, server.instanceId)
    }

    func testBotSummaryCarriesRecencyOnlyWhenTheMacSendsIt() throws {
        let raw = try phoneDirectionObject("botSummary")
        let summary = try decodeJSON(AidenBotSummary.self, raw)
        XCTAssertEqual(summary.lastActiveAt, try Self.remoteDate("2026-08-18T18:44:00.000Z"))
        XCTAssertEqual(summary.lastTurnEnd, .failed)

        var stopped = raw
        stopped["lastTurnEnd"] = "stopped"
        XCTAssertEqual(try decodeJSON(AidenBotSummary.self, stopped).lastTurnEnd, .stopped)
        // An ending a later Mac adds reads as no ending, not as a broken list.
        var newer = raw
        newer["lastTurnEnd"] = "timed_out"
        let newerSummary = try decodeJSON(AidenBotSummary.self, newer)
        XCTAssertNil(newerSummary.lastTurnEnd)
        XCTAssertTrue(newerSummary.lastTurnEndedUncleanly, "an unknown ending is still not a clean finish")

        var plain = raw
        plain["lastActiveAt"] = nil
        plain["lastTurnEnd"] = nil
        let older = try decodeJSON(AidenBotSummary.self, plain)
        XCTAssertNil(older.lastActiveAt)
        XCTAssertNil(older.lastTurnEnd)
        XCTAssertFalse(older.lastTurnEndedUncleanly)

        var malformed = raw
        malformed["lastActiveAt"] = "yesterday"
        XCTAssertThrowsError(try decodeJSON(AidenBotSummary.self, malformed))
    }

    func testMemoryUpdateCarriesTheSavedText() throws {
        let entry = try decodeJSON(AidenBotSessionEntry.self, phoneDirectionObject("memoryUpdate"))
        guard case .memoryUpdate(let id, let createdAt, let text) = entry else {
            return XCTFail("Expected a memory update, got \(entry).")
        }
        XCTAssertEqual(id, "entry_20")
        XCTAssertEqual(createdAt?.rawValue, "2026-08-19T15:02:00.000Z")
        XCTAssertEqual(text, "Prefers the weekly digest on Monday mornings.")
        // The text survives the session cache's round trip.
        let cached = try AidenRemoteJSONDecoder.decode(AidenBotSessionEntry.self, from: JSONEncoder().encode(entry))
        XCTAssertEqual(cached, entry)
    }

    func testKeepAwakeReadsAndSetsWithTheSwitchsRevision() async throws {
        let status = try decodeJSON(AidenKeepAwakeStatus.self, phoneDirectionObject("keepAwake"))
        XCTAssertEqual(
            status,
            AidenKeepAwakeStatus(revision: "keep_awake_revision_2", supported: true, enabled: true, active: false))
        let unsupported = try decodeJSON(AidenKeepAwakeStatus.self, phoneDirectionObject("keepAwakeUnsupported"))
        XCTAssertFalse(unsupported.supported)
        XCTAssertFalse(unsupported.enabled)
        XCTAssertNil(unsupported.active)
        var impossible = try phoneDirectionObject("keepAwakeUnsupported")
        impossible["enabled"] = true
        XCTAssertThrowsError(try decodeJSON(AidenKeepAwakeStatus.self, impossible))

        let expectedBody = try phoneDirectionObject("keepAwakeUpdate") as NSDictionary
        let answer = String(
            decoding: try botFixtureData(at: ["phoneDirection", "keepAwakeUnsupported"]), as: UTF8.self)
        AidenRemoteMockURLProtocol.handler = { request in
            XCTAssertEqual(request.url?.path, "/api/aiden/v1/server/keep-awake")
            if request.httpMethod == "GET" {
                XCTAssertNil(request.value(forHTTPHeaderField: "If-Match"))
            } else {
                XCTAssertEqual(request.httpMethod, "PATCH")
                XCTAssertEqual(request.value(forHTTPHeaderField: "If-Match"), "keep_awake_revision_2")
                XCTAssertEqual(try Self.jsonBody(request) as NSDictionary, expectedBody)
            }
            return Self.response(for: request, status: 200, json: answer)
        }
        let client = makeClient()
        let read = try await client.keepAwake()
        XCTAssertFalse(read.supported)
        _ = try await client.updateKeepAwake(revision: status.revision, enabled: false)
        do {
            _ = try await client.updateKeepAwake(revision: "", enabled: true)
            XCTFail("An empty revision must not be sent.")
        } catch {
            guard case .invalidResponse? = error as? AidenRemoteClientError else {
                return XCTFail("Unexpected \(error)")
            }
        }
    }

    func testBotSpendingListsEachBotThatSpentThisPeriod() async throws {
        let raw = try phoneDirectionObject("botSpending")
        let list = try decodeJSON(AidenBotSpendingList.self, raw)
        XCTAssertEqual(list.periodStart, try Self.remoteDate("2026-10-15T00:00:00.000Z"))
        XCTAssertEqual(list.bots.map(\.botId), ["bot_fixture_01", "bot_fixture_02"])
        let capped = try XCTUnwrap(list.row(forBot: "bot_fixture_01"))
        XCTAssertEqual(capped.spentUsd, 20.4, accuracy: 0.0001)
        XCTAssertEqual(try XCTUnwrap(capped.limitUsd), 20, accuracy: 0.0001)
        XCTAssertEqual(capped.periodEnd, try Self.remoteDate("2026-11-15T00:00:00.000Z"))
        XCTAssertNil(try XCTUnwrap(list.row(forBot: "bot_fixture_02")).limitUsd)
        XCTAssertNil(list.row(forBot: "bot_without_spend"))

        let rows = try XCTUnwrap(raw["bots"] as? [[String: Any]])
        func rejects(_ label: String, _ change: (inout [String: Any]) -> Void) {
            var row = rows[0]
            change(&row)
            XCTAssertThrowsError(try decodeJSON(AidenBotSpendingList.self, ["bots": [row]]), label)
        }
        rejects("no spend") { $0["spentUsd"] = 0 }
        rejects("negative spend") { $0["spentUsd"] = -1 }
        rejects("limit left out") { $0["limitUsd"] = nil }
        rejects("period ends first") { $0["periodEnd"] = "2026-10-01T00:00:00.000Z" }
        XCTAssertThrowsError(try decodeJSON(AidenBotSpendingList.self, ["bots": [rows[0], rows[0]]]))
        XCTAssertEqual(try decodeJSON(AidenBotSpendingList.self, ["bots": []]).bots, [])

        let answer = String(decoding: try botFixtureData(at: ["phoneDirection", "botSpending"]), as: UTF8.self)
        AidenRemoteMockURLProtocol.handler = { request in
            XCTAssertEqual(request.url?.absoluteString, "https://aiden.test/api/aiden/v1/spending/bots?period=current")
            XCTAssertEqual(request.httpMethod, "GET")
            return Self.response(for: request, status: 200, json: answer)
        }
        let read = try await makeClient().botSpending()
        XCTAssertEqual(read, list)
    }

    func testWorkspaceArtifactsListPagesAndOpenOneAsADocument() async throws {
        let raw = try phoneDirectionObject("workspaceArtifacts")
        let list = try decodeJSON(AidenWorkspaceArtifactList.self, raw)
        XCTAssertEqual(list.artifacts.map(\.title), ["Release checklist", "Weekly metrics"])
        XCTAssertEqual(list.artifacts.first?.kind, .page)
        XCTAssertEqual(list.artifacts.first?.updatedAt, try Self.remoteDate("2026-08-19T14:00:00.000Z"))
        XCTAssertFalse(list.truncated)

        let pages = try XCTUnwrap(raw["artifacts"] as? [[String: Any]])
        var board = pages[0]
        board["kind"] = "board"
        let newer = try decodeJSON(AidenWorkspaceArtifactList.self, ["artifacts": [board], "truncated": true])
        XCTAssertEqual(newer.artifacts.first?.kind.rawValue, "board")
        XCTAssertTrue(newer.truncated)
        var pathLike = pages[0]
        pathLike["id"] = "../notes"
        XCTAssertThrowsError(try decodeJSON(AidenWorkspaceArtifactList.self, ["artifacts": [pathLike]]))
        var longTitle = pages[0]
        longTitle["title"] = String(repeating: "t", count: 119) + "é"
        XCTAssertEqual(
            try decodeJSON(AidenWorkspaceArtifactList.self, ["artifacts": [longTitle]]).artifacts.first?.title.count,
            120)
        longTitle["title"] = String(repeating: "t", count: 121)
        XCTAssertThrowsError(try decodeJSON(AidenWorkspaceArtifactList.self, ["artifacts": [longTitle]]))
        XCTAssertThrowsError(try decodeJSON(AidenWorkspaceArtifactList.self, ["artifacts": [pages[0], pages[0]]]))

        let answer = String(decoding: try botFixtureData(at: ["phoneDirection", "workspaceArtifacts"]), as: UTF8.self)
        let html = "<!doctype html><title>Release checklist</title>"
        AidenRemoteMockURLProtocol.handler = { request in
            let components = try XCTUnwrap(URLComponents(url: request.url!, resolvingAgainstBaseURL: false))
            if components.path.hasSuffix("/document") {
                XCTAssertEqual(
                    components.path, "/api/aiden/v1/workspaces/workspace-1/artifacts/artifact_fixture_02/document")
                XCTAssertEqual(
                    components.queryItems,
                    [
                        URLQueryItem(name: "scheme", value: "dark"),
                        URLQueryItem(name: "theme", value: "aiden"),
                    ])
                XCTAssertEqual(request.value(forHTTPHeaderField: "Accept"), "text/html")
                return (
                    HTTPURLResponse(
                        url: request.url!, statusCode: 200, httpVersion: nil,
                        headerFields: ["Content-Type": "text/html; charset=utf-8"])!,
                    Data(html.utf8)
                )
            }
            XCTAssertEqual(components.path, "/api/aiden/v1/workspaces/workspace-1/artifacts")
            return Self.response(for: request, status: 200, json: answer)
        }
        let client = makeClient()
        let listed = try await client.workspaceArtifacts(workspaceId: "workspace-1")
        XCTAssertEqual(listed, list)
        let document = try await client.workspaceArtifactDocument(
            workspaceId: "workspace-1",
            artifactId: "artifact_fixture_02",
            scheme: "dark",
            theme: "aiden"
        )
        XCTAssertEqual(document, html)

        // An id or appearance the route can't carry never leaves the phone.
        AidenRemoteMockURLProtocol.handler = { request in
            XCTFail("Unexpected request \(request.url?.absoluteString ?? "")")
            return Self.response(for: request, status: 500, json: "{}")
        }
        for (artifactId, scheme) in [("a/b", "dark"), ("artifact_1", "sepia")] {
            do {
                _ = try await client.workspaceArtifactDocument(
                    workspaceId: "workspace-1", artifactId: artifactId, scheme: scheme, theme: "aiden"
                )
                XCTFail("Expected \(artifactId) in \(scheme) to be refused.")
            } catch {
                guard case .invalidResponse? = error as? AidenRemoteClientError else {
                    return XCTFail("Unexpected \(error)")
                }
            }
        }
    }

    func testUsageReadsTheCalendarMonth() async throws {
        AidenRemoteMockURLProtocol.handler = { request in
            XCTAssertEqual(request.url?.absoluteString, "https://aiden.test/api/aiden/v1/usage?range=month")
            return Self.response(
                for: request, status: 500,
                json:
                    #"{"error":{"code":"internal_error","message":"Stop here.","requestId":"request-1","retryable":false}}"#
            )
        }
        do {
            _ = try await makeClient().usage(range: "month")
            XCTFail("The stub answers 500.")
        } catch let AidenRemoteClientError.server(statusCode, _) {
            XCTAssertEqual(statusCode, 500)
        }
    }

    /// Revision 65: `stream:snapshot-reasons` is negotiated solo so older phones
    /// with closed snapshot decoders keep receiving the legacy 3-key payload.
    func testStreamSnapshotReasonsIsAnOptInNegotiatedAlone() async throws {
        let section = try XCTUnwrap(
            JSONSerialization.jsonObject(with: botFixtureData(at: ["streamRecovery"])) as? [String: Any]
        )
        let capability = try XCTUnwrap(section["capability"] as? String)
        XCTAssertEqual(AidenRemoteCapability(rawValue: capability), .streamSnapshotReasons)
        XCTAssertFalse(AidenRemoteCapability.v1Known.contains(.streamSnapshotReasons))
        XCTAssertTrue(AidenRemoteCapability.phoneNegotiable.contains(.streamSnapshotReasons))
        let askedForAlone = await MainActor.run { AidenRemoteCoordinator.capabilitiesAskedForAlone }
        XCTAssertTrue(askedForAlone.contains([.streamSnapshotReasons]))
        AidenRemoteMockURLProtocol.handler = { request in
            XCTAssertEqual(request.url?.path, "/api/aiden/v1/device/capabilities")
            XCTAssertEqual(try Self.jsonBody(request)["accepts"] as? [String], [capability])
            return Self.response(
                for: request, status: 200,
                json: #"{"capabilities":["server:read","chat:read","stream:snapshot-reasons"]}"#)
        }
        let grants = try await makeClient().updateDeviceCapabilities(accepts: [.streamSnapshotReasons])
        XCTAssertTrue(grants.contains(.streamSnapshotReasons))
    }

    /// Revision 68: `bot:needs-you` is negotiated alone, because a Mac before
    /// revision 68 refuses the name, and only its holders' Bot lists carry `needsYou`.
    func testBotNeedsYouIsAnOptInNegotiatedAlone() async throws {
        XCTAssertEqual(AidenRemoteCapability(rawValue: "bot:needs-you"), .botNeedsYou)
        XCTAssertFalse(AidenRemoteCapability.v1Known.contains(.botNeedsYou))
        XCTAssertTrue(AidenRemoteCapability.phoneNegotiable.contains(.botNeedsYou))
        let askedForAlone = await MainActor.run { AidenRemoteCoordinator.capabilitiesAskedForAlone }
        XCTAssertTrue(askedForAlone.contains([.botNeedsYou]))
        AidenRemoteMockURLProtocol.handler = { request in
            XCTAssertEqual(request.url?.path, "/api/aiden/v1/device/capabilities")
            XCTAssertEqual(try Self.jsonBody(request)["accepts"] as? [String], ["bot:needs-you"])
            return Self.response(
                for: request, status: 200, json: #"{"capabilities":["server:read","bot:read","bot:needs-you"]}"#)
        }
        let grants = try await makeClient().updateDeviceCapabilities(accepts: [.botNeedsYou])
        XCTAssertTrue(grants.contains(.botNeedsYou))
    }

    /// Revision 71: `agents:worktrees` is negotiated alone so delegated agent
    /// rosters include sanitized worktree summaries without breaking older hosts.
    func testAgentsWorktreesIsAnOptInNegotiatedAlone() async throws {
        XCTAssertEqual(AidenRemoteCapability(rawValue: "agents:worktrees"), .agentsWorktrees)
        XCTAssertFalse(AidenRemoteCapability.v1Known.contains(.agentsWorktrees))
        XCTAssertTrue(AidenRemoteCapability.phoneNegotiable.contains(.agentsWorktrees))
        let askedForAlone = await MainActor.run { AidenRemoteCoordinator.capabilitiesAskedForAlone }
        XCTAssertTrue(askedForAlone.contains([.agentsWorktrees]))
        AidenRemoteMockURLProtocol.handler = { request in
            XCTAssertEqual(request.url?.path, "/api/aiden/v1/device/capabilities")
            XCTAssertEqual(try Self.jsonBody(request)["accepts"] as? [String], ["agents:worktrees"])
            return Self.response(
                for: request, status: 200, json: #"{"capabilities":["server:read","agents:read","agents:worktrees"]}"#)
        }
        let grants = try await makeClient().updateDeviceCapabilities(accepts: [.agentsWorktrees])
        XCTAssertTrue(grants.contains(.agentsWorktrees))
    }

    /// Revision 72: `agents:background-v1` is negotiated alone so delegated agent
    /// rosters carry background execution metadata without breaking older hosts.
    func testAgentsBackgroundV1IsAnOptInNegotiatedAlone() async throws {
        XCTAssertEqual(AidenRemoteCapability(rawValue: "agents:background-v1"), .agentsBackgroundV1)
        XCTAssertFalse(AidenRemoteCapability.v1Known.contains(.agentsBackgroundV1))
        XCTAssertTrue(AidenRemoteCapability.phoneNegotiable.contains(.agentsBackgroundV1))
        let askedForAlone = await MainActor.run { AidenRemoteCoordinator.capabilitiesAskedForAlone }
        XCTAssertTrue(askedForAlone.contains([.agentsBackgroundV1]))
        AidenRemoteMockURLProtocol.handler = { request in
            XCTAssertEqual(request.url?.path, "/api/aiden/v1/device/capabilities")
            XCTAssertEqual(try Self.jsonBody(request)["accepts"] as? [String], ["agents:background-v1"])
            return Self.response(
                for: request, status: 200,
                json: #"{"capabilities":["server:read","agents:read","agents:background-v1"]}"#)
        }
        let grants = try await makeClient().updateDeviceCapabilities(accepts: [.agentsBackgroundV1])
        XCTAssertTrue(grants.contains(.agentsBackgroundV1))
    }

    /// Revision 73: `agents:control-v1` is negotiated alone and powers steer, retry,
    /// detach, and confirmed discard-worktree actions addressed by public `agentId`.
    func testAgentsControlV1IsAnOptInNegotiatedAloneAndPostsLiveActions() async throws {
        XCTAssertEqual(AidenRemoteCapability(rawValue: "agents:control-v1"), .agentsControlV1)
        XCTAssertFalse(AidenRemoteCapability.v1Known.contains(.agentsControlV1))
        XCTAssertTrue(AidenRemoteCapability.phoneNegotiable.contains(.agentsControlV1))
        let askedForAlone = await MainActor.run { AidenRemoteCoordinator.capabilitiesAskedForAlone }
        XCTAssertTrue(askedForAlone.contains([.agentsControlV1]))
        AidenRemoteMockURLProtocol.handler = { request in
            XCTAssertEqual(request.url?.path, "/api/aiden/v1/device/capabilities")
            XCTAssertEqual(try Self.jsonBody(request)["accepts"] as? [String], ["agents:control-v1"])
            return Self.response(
                for: request, status: 200, json: #"{"capabilities":["server:read","agents:read","agents:control-v1"]}"#)
        }
        let grants = try await makeClient().updateDeviceCapabilities(accepts: [.agentsControlV1])
        XCTAssertTrue(grants.contains(.agentsControlV1))

        let rosterJson =
            #"{"version":1,"chatId":"chat_fixture_01","turnId":"turn_fixture_01","availability":"ready","epoch":"epoch_fixture_01","revision":5,"updatedAt":"2026-11-30T12:02:10.000Z","agents":[]}"#
        let client = makeClient()
        AidenRemoteMockURLProtocol.handler = { request in
            XCTAssertEqual(request.url?.path, "/api/aiden/v1/chats/chat_fixture_01/agents/agent_fixture_01/steer")
            XCTAssertEqual(try Self.jsonBody(request)["instruction"] as? String, "Focus on tests")
            return Self.response(for: request, status: 200, json: rosterJson)
        }
        let steered = try await client.steerAgent(
            chatId: "chat_fixture_01", agentId: "agent_fixture_01", instruction: "Focus on tests")
        XCTAssertEqual(steered.chatId, "chat_fixture_01")

        AidenRemoteMockURLProtocol.handler = { request in
            XCTAssertEqual(
                request.url?.path, "/api/aiden/v1/chats/chat_fixture_01/agents/agent_fixture_01/discard-worktree")
            XCTAssertEqual(try Self.jsonBody(request)["confirmed"] as? Bool, true)
            return Self.response(for: request, status: 200, json: rosterJson)
        }
        let discarded = try await client.discardAgentWorktree(
            chatId: "chat_fixture_01", agentId: "agent_fixture_01", confirmed: true)
        XCTAssertEqual(discarded.chatId, "chat_fixture_01")

        do {
            _ = try await client.discardAgentWorktree(
                chatId: "chat_fixture_01", agentId: "agent_fixture_01", confirmed: false)
            XCTFail("Expected unconfirmed discard-worktree to fail")
        } catch {}
    }

    /// Revision 74: `agents:questions-v1` is negotiated alone and powers answering
    /// pending `contact_supervisor` questions by opaque public `agentId` and `questionId`.
    func testAgentsQuestionsV1IsAnOptInNegotiatedAloneAndAnswersQuestion() async throws {
        XCTAssertEqual(AidenRemoteCapability(rawValue: "agents:questions-v1"), .agentsQuestionsV1)
        XCTAssertFalse(AidenRemoteCapability.v1Known.contains(.agentsQuestionsV1))
        XCTAssertTrue(AidenRemoteCapability.phoneNegotiable.contains(.agentsQuestionsV1))
        let askedForAlone = await MainActor.run { AidenRemoteCoordinator.capabilitiesAskedForAlone }
        XCTAssertTrue(askedForAlone.contains([.agentsQuestionsV1]))
        AidenRemoteMockURLProtocol.handler = { request in
            XCTAssertEqual(request.url?.path, "/api/aiden/v1/device/capabilities")
            XCTAssertEqual(try Self.jsonBody(request)["accepts"] as? [String], ["agents:questions-v1"])
            return Self.response(
                for: request, status: 200,
                json: #"{"capabilities":["server:read","agents:read","agents:questions-v1"]}"#)
        }
        let grants = try await makeClient().updateDeviceCapabilities(accepts: [.agentsQuestionsV1])
        XCTAssertTrue(grants.contains(.agentsQuestionsV1))

        let rosterJson =
            #"{"version":1,"chatId":"chat_fixture_01","turnId":"turn_fixture_01","availability":"ready","epoch":"epoch_fixture_01","revision":6,"updatedAt":"2026-11-30T12:03:00.000Z","agents":[]}"#
        let client = makeClient()
        AidenRemoteMockURLProtocol.handler = { request in
            XCTAssertEqual(
                request.url?.path,
                "/api/aiden/v1/chats/chat_fixture_01/agents/agent_fixture_01/questions/question_fixture_01/answer")
            XCTAssertEqual(try Self.jsonBody(request)["reply"] as? String, "Use staging.")
            return Self.response(for: request, status: 200, json: rosterJson)
        }
        let answered = try await client.answerAgentQuestion(
            chatId: "chat_fixture_01",
            agentId: "agent_fixture_01",
            questionId: "question_fixture_01",
            reply: "Use staging."
        )
        XCTAssertEqual(answered.chatId, "chat_fixture_01")

        do {
            _ = try await client.answerAgentQuestion(
                chatId: "chat_fixture_01",
                agentId: "agent_fixture_01",
                questionId: "question_fixture_01",
                reply: "   "
            )
            XCTFail("Expected blank reply to fail")
        } catch {}
    }

    /// Revision 75: `agents:acceptance-v1` is negotiated alone and surfaces closed-enum
    /// `acceptanceStatus` plus the `"verifying"` milestone on delegated agents.
    func testAgentsAcceptanceV1IsAnOptInNegotiatedAlone() async throws {
        XCTAssertEqual(AidenRemoteCapability(rawValue: "agents:acceptance-v1"), .agentsAcceptanceV1)
        XCTAssertFalse(AidenRemoteCapability.v1Known.contains(.agentsAcceptanceV1))
        XCTAssertTrue(AidenRemoteCapability.phoneNegotiable.contains(.agentsAcceptanceV1))
        let askedForAlone = await MainActor.run { AidenRemoteCoordinator.capabilitiesAskedForAlone }
        XCTAssertTrue(askedForAlone.contains([.agentsAcceptanceV1]))
        AidenRemoteMockURLProtocol.handler = { request in
            XCTAssertEqual(request.url?.path, "/api/aiden/v1/device/capabilities")
            XCTAssertEqual(try Self.jsonBody(request)["accepts"] as? [String], ["agents:acceptance-v1"])
            return Self.response(
                for: request, status: 200,
                json: #"{"capabilities":["server:read","agents:read","agents:acceptance-v1"]}"#)
        }
        let grants = try await makeClient().updateDeviceCapabilities(accepts: [.agentsAcceptanceV1])
        XCTAssertTrue(grants.contains(.agentsAcceptanceV1))
    }

    /// Revision 76: `agents:custom-v1` is negotiated alone and surfaces sanitized
    /// custom agent slugs (`agentName`) on delegated agents.
    func testAgentsCustomV1IsAnOptInNegotiatedAlone() async throws {
        XCTAssertEqual(AidenRemoteCapability(rawValue: "agents:custom-v1"), .agentsCustomV1)
        XCTAssertFalse(AidenRemoteCapability.v1Known.contains(.agentsCustomV1))
        XCTAssertTrue(AidenRemoteCapability.phoneNegotiable.contains(.agentsCustomV1))
        let askedForAlone = await MainActor.run { AidenRemoteCoordinator.capabilitiesAskedForAlone }
        XCTAssertTrue(askedForAlone.contains([.agentsCustomV1]))
        AidenRemoteMockURLProtocol.handler = { request in
            XCTAssertEqual(request.url?.path, "/api/aiden/v1/device/capabilities")
            XCTAssertEqual(try Self.jsonBody(request)["accepts"] as? [String], ["agents:custom-v1"])
            return Self.response(
                for: request, status: 200, json: #"{"capabilities":["server:read","agents:read","agents:custom-v1"]}"#)
        }
        let grants = try await makeClient().updateDeviceCapabilities(accepts: [.agentsCustomV1])
        XCTAssertTrue(grants.contains(.agentsCustomV1))
    }

    /// Revision 77: `agents:usage-v1` is negotiated alone and surfaces sanitized
    /// modelLabel, effort, and cumulative numeric usage on delegated agents.
    func testAgentsUsageV1IsAnOptInNegotiatedAlone() async throws {
        XCTAssertEqual(AidenRemoteCapability(rawValue: "agents:usage-v1"), .agentsUsageV1)
        XCTAssertFalse(AidenRemoteCapability.v1Known.contains(.agentsUsageV1))
        XCTAssertTrue(AidenRemoteCapability.phoneNegotiable.contains(.agentsUsageV1))
        let askedForAlone = await MainActor.run { AidenRemoteCoordinator.capabilitiesAskedForAlone }
        XCTAssertTrue(askedForAlone.contains([.agentsUsageV1]))
        AidenRemoteMockURLProtocol.handler = { request in
            XCTAssertEqual(request.url?.path, "/api/aiden/v1/device/capabilities")
            XCTAssertEqual(try Self.jsonBody(request)["accepts"] as? [String], ["agents:usage-v1"])
            return Self.response(
                for: request, status: 200, json: #"{"capabilities":["server:read","agents:read","agents:usage-v1"]}"#)
        }
        let grants = try await makeClient().updateDeviceCapabilities(accepts: [.agentsUsageV1])
        XCTAssertTrue(grants.contains(.agentsUsageV1))
    }

    /// Revision 78: `agents:watchdog-v1` is negotiated alone and surfaces closed
    /// `watchdogStatus` on delegated agents without exposing `WATCHDOG.md` text or findings.
    func testAgentsWatchdogV1CapabilityNegotiatesAlone() async throws {
        XCTAssertEqual(AidenRemoteCapability(rawValue: "agents:watchdog-v1"), .agentsWatchdogV1)
        XCTAssertFalse(AidenRemoteCapability.v1Known.contains(.agentsWatchdogV1))
        XCTAssertTrue(AidenRemoteCapability.phoneNegotiable.contains(.agentsWatchdogV1))
        let askedForAlone = await MainActor.run { AidenRemoteCoordinator.capabilitiesAskedForAlone }
        XCTAssertTrue(askedForAlone.contains([.agentsWatchdogV1]))
        AidenRemoteMockURLProtocol.handler = { request in
            XCTAssertEqual(request.url?.path, "/api/aiden/v1/device/capabilities")
            XCTAssertEqual(try Self.jsonBody(request)["accepts"] as? [String], ["agents:watchdog-v1"])
            return Self.response(
                for: request, status: 200, json: #"{"capabilities":["server:read","agents:read","agents:watchdog-v1"]}"#
            )
        }
        let grants = try await makeClient().updateDeviceCapabilities(accepts: [.agentsWatchdogV1])
        XCTAssertTrue(grants.contains(.agentsWatchdogV1))
    }

    /// Revision 79: `agents:workflows-v1` is negotiated alone and surfaces closed
    /// `workflow` metadata & workflow milestones on delegated agents without exposing handoffs or skipReason.
    func testAgentsWorkflowsV1CapabilityNegotiatesAlone() async throws {
        XCTAssertEqual(AidenRemoteCapability(rawValue: "agents:workflows-v1"), .agentsWorkflowsV1)
        XCTAssertFalse(AidenRemoteCapability.v1Known.contains(.agentsWorkflowsV1))
        XCTAssertTrue(AidenRemoteCapability.phoneNegotiable.contains(.agentsWorkflowsV1))
        let askedForAlone = await MainActor.run { AidenRemoteCoordinator.capabilitiesAskedForAlone }
        XCTAssertTrue(askedForAlone.contains([.agentsWorkflowsV1]))
        AidenRemoteMockURLProtocol.handler = { request in
            XCTAssertEqual(request.url?.path, "/api/aiden/v1/device/capabilities")
            XCTAssertEqual(try Self.jsonBody(request)["accepts"] as? [String], ["agents:workflows-v1"])
            return Self.response(
                for: request, status: 200,
                json: #"{"capabilities":["server:read","agents:read","agents:workflows-v1"]}"#)
        }
        let grants = try await makeClient().updateDeviceCapabilities(accepts: [.agentsWorkflowsV1])
        XCTAssertTrue(grants.contains(.agentsWorkflowsV1))
    }

    /// `agents:workflow-resume-v1` is never asked for, alone or in a batch, and a
    /// request naming it is refused before it is sent: the app has no Resume action,
    /// so it never takes the grant that would let it resume a workflow.
    func testAgentsWorkflowResumeV1IsNeverAskedFor() async throws {
        XCTAssertEqual(AidenRemoteCapability(rawValue: "agents:workflow-resume-v1"), .agentsWorkflowResumeV1)
        XCTAssertFalse(AidenRemoteCapability.phoneNegotiable.contains(.agentsWorkflowResumeV1))
        let askedForAlone = await MainActor.run { AidenRemoteCoordinator.capabilitiesAskedForAlone }
        XCTAssertFalse(askedForAlone.contains { $0.contains(.agentsWorkflowResumeV1) })
        AidenRemoteMockURLProtocol.handler = { request in
            XCTFail("A request naming agents:workflow-resume-v1 must not be sent.")
            return Self.response(for: request, status: 500, json: "{}")
        }
        do {
            _ = try await makeClient().updateDeviceCapabilities(accepts: [.agentsWorkflowResumeV1])
            XCTFail("Expected the client to refuse the request.")
        } catch AidenRemoteClientError.invalidResponse {
        }
    }

    /// Revision 64: Continue in a new chat posts only the destination workspace
    /// to the fork route, with the chat's revision and a key, and accepts only a
    /// new chat in that workspace that records this chat as its source.
    func testContinueInNewChatPostsTheWorkspaceToTheForkRouteAndChecksTheNewChat() async throws {
        let encoded =
            try JSONSerialization.jsonObject(
                with: JSONEncoder().encode(
                    AidenRemoteClient.ChatContinueInNewChatRequest(workspaceId: "workspace_fixture_02"))
            ) as? NSDictionary
        let expected =
            try JSONSerialization.jsonObject(with: botFixtureData(at: ["continueInNewChat", "request"]))
            as? NSDictionary
        XCTAssertEqual(encoded, expected)

        let created = try botFixtureData(at: ["continueInNewChat", "response"])
        var raw = try XCTUnwrap(JSONSerialization.jsonObject(with: created) as? [String: Any])
        var chat = try XCTUnwrap(raw["chat"] as? [String: Any])
        chat["workspaceId"] = "workspace_fixture_01"
        raw["chat"] = chat
        let replies: [(Int, Data)] = [(201, created), (201, try JSONSerialization.data(withJSONObject: raw))]
        let key = UUID()
        var requests = 0
        AidenRemoteMockURLProtocol.handler = { request in
            defer { requests += 1 }
            XCTAssertEqual(request.httpMethod, "POST")
            XCTAssertEqual(request.url?.path, "/api/aiden/v1/chats/chat_fixture_missing_folder_01/fork")
            XCTAssertEqual(request.value(forHTTPHeaderField: "If-Match"), "chat_revision_missing_1")
            XCTAssertEqual(request.value(forHTTPHeaderField: "Idempotency-Key"), key.uuidString.lowercased())
            XCTAssertEqual(
                try Self.jsonBody(request) as NSDictionary, ["continueIn": ["workspaceId": "workspace_fixture_02"]])
            let (status, data) = replies[requests]
            return Self.response(for: request, status: status, data: data)
        }
        let client = makeClient()
        func continueChat() async throws -> AidenChatForkResult {
            try await client.continueChatInNewChat(
                chatId: "chat_fixture_missing_folder_01",
                revision: "chat_revision_missing_1",
                workspaceId: "workspace_fixture_02",
                idempotencyKey: key
            )
        }
        let result = try await continueChat()
        XCTAssertEqual(result.chat.id, "chat_fixture_continue_01")
        XCTAssertEqual(result.chat.workspaceId, "workspace_fixture_02")
        XCTAssertEqual(result.chat.title, "Parser cleanup (fork)")
        XCTAssertEqual(result.chat.messages.count, 2)
        XCTAssertEqual(result.chat.forkedFrom?.chatId, "chat_fixture_missing_folder_01")
        XCTAssertNil(result.prefill)
        // A chat in any other workspace is not what the phone asked for.
        await assertInvalidResponse { try await continueChat() }
        XCTAssertEqual(requests, 2)
    }

    /// Revision 53: New worktree posts the first message's text with the chat's
    /// revision and a key, and accepts only the still-empty chat it asked about.
    func testNewWorktreeMovesTheEmptyChatAndRefusesAnythingElse() async throws {
        let client = makeClient()
        let moved = try botFixtureData(at: ["chatNewWorktree", "response"])
        let failed = try botFixtureData(at: ["chatNewWorktree", "failed"])
        var raw = try XCTUnwrap(JSONSerialization.jsonObject(with: moved) as? [String: Any])
        var replies: [(Int, Data)] = [(200, moved), (409, failed)]
        var withMessage = raw
        var chat = try XCTUnwrap(raw["chat"] as? [String: Any])
        // A message the phone reads anywhere else, so only "not empty" is wrong here.
        let fixtureChat = try XCTUnwrap(
            JSONSerialization.jsonObject(with: botFixtureData(at: ["chat"])) as? [String: Any])
        chat["messages"] = try XCTUnwrap(fixtureChat["messages"] as? [[String: Any]]).prefix(1).map { $0 }
        withMessage["chat"] = chat
        replies.append((200, try JSONSerialization.data(withJSONObject: withMessage)))
        raw["path"] = "/Users/sam/.aiden/worktrees/site"
        replies.append((200, try JSONSerialization.data(withJSONObject: raw)))
        let key = UUID()
        var requests = 0
        AidenRemoteMockURLProtocol.handler = { request in
            defer { requests += 1 }
            XCTAssertEqual(request.httpMethod, "POST")
            XCTAssertEqual(request.url?.path, "/api/aiden/v1/chats/chat_fixture_new_worktree/worktree")
            XCTAssertEqual(request.value(forHTTPHeaderField: "If-Match"), "chat_revision_new_worktree_1")
            XCTAssertEqual(request.value(forHTTPHeaderField: "Idempotency-Key"), key.uuidString.lowercased())
            XCTAssertEqual(try Self.jsonBody(request) as NSDictionary, ["text": "Fix the login bug"])
            let (status, data) = replies[requests]
            return Self.response(for: request, status: status, data: data)
        }
        func move() async throws -> AidenChatNewWorktree {
            try await client.moveChatToNewWorktree(
                id: "chat_fixture_new_worktree",
                revision: "chat_revision_new_worktree_1",
                text: "Fix the login bug",
                idempotencyKey: key
            )
        }

        let result = try await move()
        XCTAssertEqual(result.chat.workspaceId, "workspace_fixture_worktree")
        XCTAssertEqual(result.chat.revision, "chat_revision_new_worktree_2")
        XCTAssertEqual(result.branch, "aiden/fix-the-login-bug")
        do {
            _ = try await move()
            XCTFail("A refusal must reach the phone.")
        } catch AidenRemoteClientError.server(let status, let body) {
            XCTAssertEqual(status, 409)
            XCTAssertEqual(body.code.rawValue, "git_capability_denied")
            XCTAssertTrue(
                AidenRemoteClientError.server(statusCode: status, body: body).localizedDescription.contains(
                    "couldn't fetch main"),
                "the Mac's own sentence is what the phone shows"
            )
        }
        await assertInvalidResponse { try await move() }
        await assertInvalidResponse { try await move() }
        XCTAssertEqual(requests, 4)
    }

    func testBotDetailRoutesCarryMutationHeadersAndAcceptOnlyCanonicalStatuses() async throws {
        let client = makeClient()
        let botID = "bot_fixture_01"
        let detail = try botFixtureData(at: ["botDetail"])
        let identity = try botFixtureData(at: ["botIdentity", "response"])
        let avatarDeleted = try botFixtureData(at: ["botCreate", "response"])
        var step = 0
        AidenRemoteMockURLProtocol.handler = { request in
            step += 1
            XCTAssertEqual(request.value(forHTTPHeaderField: "Authorization"), "Bearer device-credential")
            XCTAssertEqual(request.value(forHTTPHeaderField: "Aiden-Protocol-Version"), "1")
            switch step {
            case 1:
                XCTAssertEqual(request.httpMethod, "GET")
                XCTAssertEqual(request.url?.path, "/api/aiden/v1/bots/\(botID)")
                return Self.response(for: request, status: 200, data: detail)
            case 2:
                XCTAssertEqual(request.httpMethod, "PATCH")
                XCTAssertEqual(request.url?.path, "/api/aiden/v1/bots/\(botID)")
                XCTAssertEqual(request.value(forHTTPHeaderField: "If-Match"), "bot_revision_7")
                XCTAssertEqual(try Self.jsonBody(request)["purpose"] as? String, "Updated purpose")
                return Self.response(for: request, status: 200, data: identity)
            case 3:
                // Permanent delete: 204, no body, guarded by If-Match.
                XCTAssertEqual(request.httpMethod, "DELETE")
                XCTAssertEqual(request.url?.path, "/api/aiden/v1/bots/\(botID)")
                XCTAssertEqual(request.value(forHTTPHeaderField: "If-Match"), "bot_revision_8")
                return Self.response(for: request, status: 204, data: Data())
            case 4:
                XCTAssertEqual(request.httpMethod, "DELETE")
                XCTAssertEqual(request.url?.path, "/api/aiden/v1/bots/\(botID)/avatar")
                XCTAssertEqual(request.value(forHTTPHeaderField: "If-Match"), "bot_revision_10")
                return Self.response(for: request, status: 200, data: avatarDeleted)
            case 5:
                return Self.response(for: request, status: 201, data: detail)
            default:
                XCTFail("Unexpected Bot detail request")
                return Self.response(for: request, status: 500, json: "{}")
            }
        }

        let fetched = try await client.bot(id: botID)
        XCTAssertEqual(fetched.id, botID)
        let updated = try await client.updateBotIdentity(
            id: botID,
            revision: "bot_revision_7",
            patch: AidenBotIdentityPatch(purpose: "Updated purpose")
        )
        XCTAssertEqual(updated.id, botID)
        try await client.deleteBot(id: botID, revision: "bot_revision_8")
        let avatarRemoved = try await client.deleteBotAvatar(
            botId: botID,
            revision: "bot_revision_10"
        )
        XCTAssertNil(avatarRemoved.avatar.asset)
        await assertUnexpectedStatus(201) {
            try await client.bot(id: botID)
        }
        XCTAssertEqual(step, 5)
    }

    func testBotDetailRoutesRejectCrossBotResponseIdentity() async throws {
        let client = makeClient()
        let expectedID = "bot_expected_01"
        let responses = [
            try botFixtureData(at: ["botDetail"]),
            try botFixtureData(at: ["botIdentity", "response"]),
            try botFixtureData(at: ["botCreate", "response"]),
        ]
        var step = 0
        AidenRemoteMockURLProtocol.handler = { request in
            defer { step += 1 }
            return Self.response(for: request, status: 200, data: responses[step])
        }

        await assertInvalidResponse { try await client.bot(id: expectedID) }
        await assertInvalidResponse {
            try await client.updateBotIdentity(
                id: expectedID,
                revision: "bot_revision_1",
                patch: AidenBotIdentityPatch(name: "Expected")
            )
        }
        await assertInvalidResponse {
            try await client.deleteBotAvatar(botId: expectedID, revision: "bot_revision_4")
        }
        XCTAssertEqual(step, 3)
    }

    /// Revision 25 durable sessions, routines, presets and connection requests
    /// each send the exact route, precondition and idempotency key the host expects.
    func testDurableBotRoutesUseCanonicalRoutesPreconditionsAndKeys() async throws {
        let client = makeClient()
        let botID = "bot_fixture_01"
        let routineID = "task_fixture_routine_01"
        let createBot: AidenBotCreateRequest = try botFixtureValue(at: ["botCreate", "request"])
        let query: AidenBotConversationQuery = try botFixtureValue(at: ["botConversationQuery"])
        let createChat: AidenBotChatCreateRequest = try botFixtureValue(at: ["botChatCreate", "request"])
        let botAccessUpdate: AidenBotAccessUpdate = try botFixtureValue(at: ["botPolicyUpdate", "request"])
        let routineCreate: AidenBotRoutineCreateRequest = try botFixtureValue(at: ["botRoutineCreate", "request"])
        let routineUpdate: AidenBotRoutineUpdateRequest = try botFixtureValue(at: ["botRoutineUpdate", "request"])
        let connection: AidenBotConnectionRequest = try botFixtureValue(at: ["botConnectionRequest", "request"])
        let presetCreate: AidenBotPresetCreateRequest = try botFixtureValue(at: ["botPresetCreate", "request"])
        let resumeKey = UUID(uuidString: "3C3A5A71-4F21-4E02-A7EA-4AA33EE5EF60")!
        let botCreationKey = UUID(uuidString: "76ED0E79-2DFC-43BE-92D5-98DCC3D83707")!
        let chatCreationKey = UUID(uuidString: "09EB5E53-A869-4363-9DC6-F305E2AE1E8A")!
        let routineKey = UUID(uuidString: "5B9D2A7E-0C1F-4E8B-9D3A-6F2C1B0E7A44")!
        let connectionKey = UUID(uuidString: "0E6F3A2B-8D4C-4B1A-9E7F-2A5C6D8B9E01")!
        let presetKey = UUID(uuidString: "A1B2C3D4-E5F6-4A7B-8C9D-0E1F2A3B4C5D")!
        let responses = [
            try botFixtureData(at: ["botList"]),
            try botFixtureData(at: ["botCreate", "response"]),
            try botFixtureData(at: ["botConversations"]),
            try botFixtureData(at: ["botChatCreate", "response"]),
            try botFixtureData(at: ["botCapabilityCatalog"]),
            try botFixtureData(at: ["botPolicyUpdate", "response"]),
            try botFixtureData(at: ["botSessionResume", "response"]),
            try botFixtureData(at: ["botSessionResume", "response"]),
            try botFixtureData(at: ["botSessionDismiss", "response"]),
            try botFixtureData(at: ["botRoutines"]),
            try botFixtureData(at: ["botRoutineCreate", "response"]),
            try botFixtureData(at: ["botRoutineUpdate", "response"]),
            Data(),
            try botFixtureData(at: ["botConnectionRequest", "response"]),
            try botFixtureData(at: ["botPresets"]),
            try botFixtureData(at: ["botPresetCreate", "response"]),
            Data(),
        ]
        var resumeKeys: [String?] = []
        var mismatchedPage = try XCTUnwrap(
            JSONSerialization.jsonObject(with: responses[2]) as? [String: Any]
        )
        var mismatchedConversations = try XCTUnwrap(
            mismatchedPage["conversations"] as? [[String: Any]]
        )
        mismatchedConversations[0]["botId"] = "bot_other_01"
        mismatchedPage["conversations"] = mismatchedConversations
        let mismatchData = try JSONSerialization.data(withJSONObject: mismatchedPage)

        var step = 0
        AidenRemoteMockURLProtocol.handler = { request in
            step += 1
            XCTAssertEqual(request.value(forHTTPHeaderField: "Authorization"), "Bearer device-credential")
            XCTAssertEqual(request.value(forHTTPHeaderField: "Aiden-Protocol-Version"), "1")
            switch step {
            case 1:
                XCTAssertEqual(request.httpMethod, "GET")
                XCTAssertEqual(request.url?.path, "/api/aiden/v1/bots")
                XCTAssertNil(URLComponents(url: request.url!, resolvingAgainstBaseURL: false)?.query)
            case 2:
                XCTAssertEqual(request.httpMethod, "POST")
                XCTAssertEqual(request.url?.path, "/api/aiden/v1/bots")
                XCTAssertEqual(
                    request.value(forHTTPHeaderField: "Idempotency-Key"), botCreationKey.uuidString.lowercased())
            case 3:
                XCTAssertEqual(request.httpMethod, "GET")
                XCTAssertEqual(request.url?.path, "/api/aiden/v1/bot-conversations")
                XCTAssertEqual(
                    URLComponents(url: request.url!, resolvingAgainstBaseURL: false)?.queryItems,
                    [
                        URLQueryItem(name: "cursor", value: "bot_cursor_fixture_01"),
                        URLQueryItem(name: "query", value: "week"),
                        URLQueryItem(name: "botId", value: botID),
                        URLQueryItem(name: "limit", value: "30"),
                    ]
                )
            case 4:
                XCTAssertEqual(request.httpMethod, "POST")
                XCTAssertEqual(request.url?.path, "/api/aiden/v1/bots/\(botID)/chats")
                XCTAssertEqual(
                    request.value(forHTTPHeaderField: "Idempotency-Key"), chatCreationKey.uuidString.lowercased())
            case 5:
                XCTAssertEqual(request.httpMethod, "GET")
                XCTAssertEqual(request.url?.path, "/api/aiden/v1/bot-capabilities")
            case 6:
                XCTAssertEqual(request.httpMethod, "PATCH")
                XCTAssertEqual(request.url?.path, "/api/aiden/v1/bots/\(botID)/capabilities")
                XCTAssertEqual(request.value(forHTTPHeaderField: "If-Match"), "bot_policy_revision_4")
            case 7, 8:
                // A double Resume sends the same request key both times.
                XCTAssertEqual(request.httpMethod, "POST")
                XCTAssertEqual(request.url?.path, "/api/aiden/v1/bots/\(botID)/resume")
                resumeKeys.append(request.value(forHTTPHeaderField: "Idempotency-Key"))
            case 9:
                XCTAssertEqual(request.httpMethod, "POST")
                XCTAssertEqual(request.url?.path, "/api/aiden/v1/bots/\(botID)/dismiss")
            case 10:
                XCTAssertEqual(request.httpMethod, "GET")
                XCTAssertEqual(request.url?.path, "/api/aiden/v1/bots/\(botID)/routines")
            case 11:
                XCTAssertEqual(request.httpMethod, "POST")
                XCTAssertEqual(request.url?.path, "/api/aiden/v1/bots/\(botID)/routines")
                XCTAssertEqual(request.value(forHTTPHeaderField: "Idempotency-Key"), routineKey.uuidString.lowercased())
            case 12:
                XCTAssertEqual(request.httpMethod, "PATCH")
                XCTAssertEqual(request.url?.path, "/api/aiden/v1/bots/\(botID)/routines/\(routineID)")
                XCTAssertEqual(request.value(forHTTPHeaderField: "If-Match"), "routine_revision_1")
            case 13:
                XCTAssertEqual(request.httpMethod, "DELETE")
                XCTAssertEqual(request.url?.path, "/api/aiden/v1/bots/\(botID)/routines/\(routineID)")
                XCTAssertEqual(request.value(forHTTPHeaderField: "If-Match"), "routine_revision_2")
            case 14:
                XCTAssertEqual(request.httpMethod, "POST")
                XCTAssertEqual(request.url?.path, "/api/aiden/v1/bots/\(botID)/connection-requests")
                XCTAssertEqual(
                    request.value(forHTTPHeaderField: "Idempotency-Key"), connectionKey.uuidString.lowercased())
            case 15:
                XCTAssertEqual(request.httpMethod, "GET")
                XCTAssertEqual(request.url?.path, "/api/aiden/v1/bot-presets")
            case 16:
                XCTAssertEqual(request.httpMethod, "POST")
                XCTAssertEqual(request.url?.path, "/api/aiden/v1/bots/from-preset")
                XCTAssertEqual(request.value(forHTTPHeaderField: "Idempotency-Key"), presetKey.uuidString.lowercased())
            case 17:
                XCTAssertEqual(request.httpMethod, "DELETE")
                XCTAssertEqual(request.url?.path, "/api/aiden/v1/bots/\(botID)")
                XCTAssertEqual(request.value(forHTTPHeaderField: "If-Match"), "bot_revision_8")
            case 18:
                XCTAssertEqual(request.url?.path, "/api/aiden/v1/bot-conversations")
            default:
                XCTFail("Unexpected Bot API request")
            }
            let status: Int
            switch step {
            case 2, 4, 11, 16: status = 201
            case 13, 17: status = 204
            default: status = 200
            }
            if step == 18 {
                // The final conversations read returns another Bot's row: refused.
                return Self.response(for: request, status: 200, data: mismatchData)
            }
            return Self.response(for: request, status: status, data: responses[step - 1])
        }

        let bots = try await client.bots()
        XCTAssertEqual(bots.bots.first?.id, botID)
        let createdBot = try await client.createBot(createBot, idempotencyKey: botCreationKey)
        XCTAssertEqual(createdBot.id, botID)
        let conversations = try await client.botConversations(query: query)
        XCTAssertEqual(conversations.conversations.first?.botId, botID)
        let createdChat = try await client.createBotChat(
            botId: botID,
            request: createChat,
            idempotencyKey: chatCreationKey
        )
        XCTAssertEqual(createdChat.botId, botID)
        let catalog = try await client.botCapabilityCatalog()
        XCTAssertEqual(catalog.revision, "bot_catalog_revision_3")
        let updatedBotAccess = try await client.updateBotAccess(
            botId: botID,
            revision: "bot_policy_revision_4",
            update: botAccessUpdate
        )
        XCTAssertEqual(updatedBotAccess.botId, botID)

        let firstResume = try await client.resumeBotSession(botId: botID, idempotencyKey: resumeKey)
        let secondResume = try await client.resumeBotSession(botId: botID, idempotencyKey: resumeKey)
        XCTAssertEqual(firstResume, secondResume)
        XCTAssertEqual(resumeKeys, [resumeKey.uuidString.lowercased(), resumeKey.uuidString.lowercased()])
        _ = try await client.dismissBotSession(botId: botID, idempotencyKey: UUID())

        let routines = try await client.botRoutines(botId: botID)
        XCTAssertEqual(routines.count, 2)
        _ = try await client.createBotRoutine(botId: botID, request: routineCreate, idempotencyKey: routineKey)
        _ = try await client.updateBotRoutine(
            botId: botID,
            routineId: routineID,
            revision: "routine_revision_1",
            request: routineUpdate
        )
        try await client.deleteBotRoutine(botId: botID, routineId: routineID, revision: "routine_revision_2")

        let receipt = try await client.requestBotConnection(
            botId: botID,
            request: connection,
            idempotencyKey: connectionKey
        )
        XCTAssertEqual(receipt.pluginId, connection.pluginId)

        let presets = try await client.botPresets()
        XCTAssertFalse(presets.isEmpty)
        let preset = try await client.createBotFromPreset(presetCreate, idempotencyKey: presetKey)
        XCTAssertEqual(preset.bot.sessionState, .needsModel)

        try await client.deleteBot(id: botID, revision: "bot_revision_8")
        await assertInvalidResponse { try await client.botConversations(query: query) }
        XCTAssertEqual(step, 18)
    }

    /// A quick-reply answer posts to its own question's route under the request
    /// UUID, and the receipt must name that same wait id.
    func testBotQuestionAnswerPostsToItsWaitIdUnderTheRequestKey() async throws {
        let client = makeClient()
        let botID = "bot_fixture_01"
        let waitID = "5f0c1a2e-7b3d-4e9a-8c61-0d2e3f4a5b6c"
        let key = UUID(uuidString: "6A1B2C3D-4E5F-4A6B-8C7D-9E0F1A2B3C4D")!
        let answer = AidenQuestionRespondRequest(
            cancelled: false,
            answers: [.option(questionIndex: 0, answer: "Blue")]
        )
        var step = 0
        AidenRemoteMockURLProtocol.handler = { request in
            step += 1
            XCTAssertEqual(request.httpMethod, "POST")
            XCTAssertEqual(request.url?.path, "/api/aiden/v1/bots/\(botID)/questions/\(waitID)/answer")
            XCTAssertEqual(request.value(forHTTPHeaderField: "Idempotency-Key"), key.uuidString.lowercased())
            return Self.response(for: request, status: 200, data: Data("{\"waitId\":\"\(waitID)\"}".utf8))
        }
        let receipt = try await client.answerBotQuestion(
            botId: botID,
            waitId: waitID,
            request: answer,
            idempotencyKey: key
        )
        XCTAssertEqual(receipt.waitId, waitID)
        XCTAssertEqual(step, 1)
    }

    /// Contract revision 37: a hand-off answer, open-on-Mac, pause and resume
    /// each use their own route under the request key, with the fixture's
    /// bodies, and a receipt for another wait is refused.
    func testBotAccessAnswerUsesOfferedChoiceRouteAndKey() async throws {
        for (choice, expected) in [(AidenBotAccessChoice.notNow, "not_now"), (.always, "always"), (.once, "once")] {
            let key = UUID()
            let waitID = "55a1d3c5-2b4f-4a6c-8d0e-1f2a3b4c5d6e"
            let response =
                choice == .always
                ? String(decoding: try botFixtureData(at: ["botAccessRequests", "answer", "response"]), as: UTF8.self)
                : #"{"answered":true}"#
            AidenRemoteMockURLProtocol.handler = { request in
                XCTAssertEqual(request.httpMethod, "POST")
                XCTAssertEqual(request.url?.path, "/api/aiden/v1/bots/bot_fixture_01/access-requests/\(waitID)/answer")
                XCTAssertEqual(
                    request.value(forHTTPHeaderField: "Idempotency-Key")?.lowercased(), key.uuidString.lowercased())
                XCTAssertEqual(try Self.jsonBody(request) as NSDictionary, ["choice": expected] as NSDictionary)
                return Self.response(for: request, status: 200, json: response)
            }
            let receipt = try await makeClient().answerBotAccessRequest(
                botId: "bot_fixture_01", waitId: waitID,
                request: AidenBotAccessAnswerRequest(choice: choice), idempotencyKey: key)
            XCTAssertTrue(receipt.answered)
            XCTAssertEqual(receipt.savedForFuture, choice == .always ? true : nil)
        }
    }

    func testBotHandoffAndPauseRoutesUseTheirOwnPathsAndKeys() async throws {
        let client = makeClient()
        let botID = "bot_fixture_01"
        let waitID = "4f9c2d1e-7a3b-4c5d-9e8f-0a1b2c3d4e5f"
        let answerKey = UUID(uuidString: "1A1B2C3D-4E5F-4A6B-8C7D-9E0F1A2B3C4D")!
        let openKey = UUID(uuidString: "2A1B2C3D-4E5F-4A6B-8C7D-9E0F1A2B3C4D")!
        let pauseKey = UUID(uuidString: "3A1B2C3D-4E5F-4A6B-8C7D-9E0F1A2B3C4D")!
        let unpauseKey = UUID(uuidString: "4A1B2C3D-4E5F-4A6B-8C7D-9E0F1A2B3C4D")!
        let answer: AidenBotHandoffAnswerRequest = try botFixtureValue(at: ["botHandoffs", "answer", "request"])
        let responses = [
            try botFixtureData(at: ["botHandoffs", "answer", "response"]),
            try botFixtureData(at: ["botHandoffs", "openOnMac", "response"]),
            try botFixtureData(at: ["botHandoffs", "pause", "response"]),
            try botFixtureData(at: ["botHandoffs", "unpause", "response"]),
            Data(#"{"waitId":"another-wait"}"#.utf8),
        ]
        var requests: [String] = []
        var bodies: [[String: Any]?] = []
        var keys: [String?] = []
        AidenRemoteMockURLProtocol.handler = { request in
            requests.append("\(request.httpMethod ?? "?") \(request.url?.path ?? "")")
            keys.append(request.value(forHTTPHeaderField: "Idempotency-Key"))
            if request.httpBody == nil, request.httpBodyStream == nil {
                bodies.append(nil)
            } else {
                bodies.append(try Self.jsonBody(request))
            }
            return Self.response(for: request, status: 200, data: responses[requests.count - 1])
        }

        let receipt = try await client.answerBotHandoff(
            botId: botID,
            waitId: waitID,
            request: answer,
            idempotencyKey: answerKey
        )
        XCTAssertEqual(receipt.waitId, waitID)
        let opened = try await client.openBotHandoffOnMac(botId: botID, waitId: waitID, idempotencyKey: openKey)
        XCTAssertTrue(opened.opened)
        let paused = try await client.pauseBot(botId: botID, idempotencyKey: pauseKey)
        XCTAssertEqual(paused.state, .paused)
        XCTAssertFalse(paused.interrupted)
        let resumed = try await client.unpauseBot(botId: botID, idempotencyKey: unpauseKey)
        XCTAssertEqual(resumed.state, .idle)
        await assertInvalidResponse {
            try await client.answerBotHandoff(botId: botID, waitId: waitID, request: answer, idempotencyKey: UUID())
        }
        await assertInvalidResponse {
            try await client.answerBotHandoff(
                botId: botID, waitId: "not/a/wait", request: answer, idempotencyKey: UUID())
        }

        XCTAssertEqual(
            requests,
            [
                "POST /api/aiden/v1/bots/\(botID)/handoffs/\(waitID)/answer",
                "POST /api/aiden/v1/bots/\(botID)/handoffs/\(waitID)/open-on-mac",
                "POST /api/aiden/v1/bots/\(botID)/pause",
                "DELETE /api/aiden/v1/bots/\(botID)/pause",
                "POST /api/aiden/v1/bots/\(botID)/handoffs/\(waitID)/answer",
            ], "a malformed wait id never reaches the network")
        XCTAssertEqual(
            Array(keys.prefix(4)), [answerKey, openKey, pauseKey, unpauseKey].map { $0.uuidString.lowercased() })
        XCTAssertEqual(bodies[0]?["outcome"] as? String, "done")
        XCTAssertEqual(bodies[0]?["note"] as? String, "The code was from 9:01.")
        XCTAssertEqual(bodies[1]?.isEmpty, true)
        XCTAssertEqual(bodies[2]?.isEmpty, true)
        XCTAssertNil(bodies[3], "resuming sends no body")
    }

    @MainActor
    func testLostBotChatCreateResponseRetainsTheExactAttemptKey() throws {
        let keychain = AidenRemoteMemoryKeychain()
        let store = AidenInstallationStore(keychain: keychain)
        _ = try store.savePairing(
            makeExchange(
                instanceId: "instance-create",
                deviceId: "device-create",
                credential: "credential-create",
                capabilities: [.serverRead, .botRead, .botWrite]
            ),
            trust: makeSystemTrust(),
            name: "Create Mac"
        )
        let coordinator = AidenRemoteCoordinator(installationStore: store)
        let context = try coordinator.requestContext()
        let request = try AidenBotChatCreateRequest()
        let key = UUID(uuidString: "E677979B-C361-4F0A-8C25-C9C2A628314F")!
        let first = aidenBotConversationCreateAttempt(
            retaining: nil,
            context: context,
            botID: "bot-a",
            request: request,
            makeKey: { key }
        )
        XCTAssertTrue(aidenBotConversationCreateFailureIsAmbiguous(URLError(.networkConnectionLost)))
        let retry = aidenBotConversationCreateAttempt(
            retaining: first,
            context: context,
            botID: "bot-a",
            request: request,
            makeKey: {
                XCTFail("Exact retry must reuse its key")
                return UUID()
            }
        )
        XCTAssertEqual(retry, first)
        XCTAssertNotEqual(
            aidenBotConversationCreateAttempt(
                retaining: first,
                context: context,
                botID: "bot-b",
                request: request
            ).idempotencyKey,
            key
        )
        XCTAssertTrue(aidenBotConversationCreateFailureIsAmbiguous(AidenRemoteClientError.invalidResponse))
        XCTAssertTrue(aidenBotConversationCreateFailureIsAmbiguous(AidenRemoteClientError.unexpectedStatus(409)))
        let conflictBody = try AidenRemoteJSONDecoder.decode(
            AidenRemoteErrorEnvelope.Body.self,
            from: Data(
                #"{"code":"revision_conflict","message":"Changed.","requestId":"req_test_1","retryable":false}"#.utf8)
        )
        XCTAssertFalse(
            aidenBotConversationCreateFailureIsAmbiguous(
                AidenRemoteClientError.server(statusCode: 409, body: conflictBody)))
        let inFlightBody = try AidenRemoteJSONDecoder.decode(
            AidenRemoteErrorEnvelope.Body.self,
            from: Data(
                #"{"code":"idempotency_in_flight","message":"In flight.","requestId":"req_test_2","retryable":true}"#
                    .utf8)
        )
        XCTAssertTrue(
            aidenBotConversationCreateFailureIsAmbiguous(
                AidenRemoteClientError.server(statusCode: 409, body: inFlightBody)))
        let internalErrorBody = try AidenRemoteJSONDecoder.decode(
            AidenRemoteErrorEnvelope.Body.self,
            from: Data(
                #"{"code":"internal_error","message":"This Bot request cannot be safely repeated.","requestId":"req_test_3","retryable":false}"#
                    .utf8)
        )
        XCTAssertTrue(
            aidenBotConversationCreateFailureIsAmbiguous(
                AidenRemoteClientError.server(statusCode: 500, body: internalErrorBody)))
        XCTAssertFalse(
            aidenBotConversationCreateFailureIsAmbiguous(
                AidenRemoteClientError.server(statusCode: 409, body: internalErrorBody)))
    }

    func testBotFileRoutesUseBoundedFilePayloadsAndValidateCanonicalResponses() async throws {
        let client = makeClient()
        let fileID = "file_\(String(repeating: "F", count: 43))"
        let content = String(repeating: "x", count: AidenRemoteProtocol.maxJSONBodyBytes + 16_384)
        let index = Data(
            """
            {"snapshotId":"snapshot_1","entries":[{"id":"\(fileID)","displayPath":"notes.md",
            "name":"notes.md","kind":"file","size":\(content.count),"language":"markdown"}],
            "truncated":false,"maxEntries":4000,"maxDepth":20}
            """.utf8)
        let document = try JSONSerialization.data(withJSONObject: [
            "id": fileID,
            "displayPath": "notes.md",
            "content": content,
            "version": "file_revision_1",
            "truncated": false,
        ])
        let unsafeIndex = Data(
            """
            {"snapshotId":"snapshot_2","entries":[{"id":"\(fileID)","displayPath":"../private.txt",
            "name":"private.txt","kind":"file","size":1}],"truncated":false,"maxEntries":4000,"maxDepth":20}
            """.utf8)
        let wrongDocument = try JSONSerialization.data(withJSONObject: [
            "id": "file_\(String(repeating: "W", count: 43))",
            "displayPath": "notes.md",
            "content": "wrong identity",
            "version": "file_revision_2",
            "truncated": false,
        ])
        var step = 0
        AidenRemoteMockURLProtocol.handler = { request in
            step += 1
            switch step {
            case 1:
                XCTAssertEqual(request.httpMethod, "GET")
                XCTAssertEqual(request.url?.path, "/api/aiden/v1/bot-conversations/chat_bot_01/files")
                return Self.response(for: request, status: 200, data: index)
            case 2:
                XCTAssertEqual(request.httpMethod, "GET")
                XCTAssertEqual(
                    request.url?.path,
                    "/api/aiden/v1/bot-conversations/chat_bot_01/files/\(fileID)"
                )
                return Self.response(for: request, status: 200, data: document)
            case 3:
                XCTAssertEqual(request.httpMethod, "PUT")
                XCTAssertEqual(
                    request.url?.path,
                    "/api/aiden/v1/bot-conversations/chat_bot_01/files/\(fileID)"
                )
                let body = try Self.jsonBody(request)
                XCTAssertEqual(body["content"] as? String, "Saved")
                XCTAssertEqual(body["expectedVersion"] as? String, "file_revision_1")
                return Self.response(for: request, status: 200, data: document)
            case 4:
                return Self.response(for: request, status: 200, data: unsafeIndex)
            case 5:
                return Self.response(for: request, status: 200, data: wrongDocument)
            default:
                XCTFail("Unexpected Bot file request")
                return Self.response(for: request, status: 500, json: "{}")
            }
        }

        let files = try await client.botConversationFiles(chatId: "chat_bot_01")
        XCTAssertEqual(files.entries.first?.id, fileID)
        let loaded = try await client.botConversationFile(chatId: "chat_bot_01", fileId: fileID)
        XCTAssertEqual(
            loaded.content.count,
            content.count,
            "Bot files must use the larger bounded file JSON limit, not the ordinary JSON limit."
        )
        let saved = try await client.writeBotConversationFile(
            chatId: "chat_bot_01",
            fileId: fileID,
            content: "Saved",
            expectedVersion: "file_revision_1"
        )
        XCTAssertEqual(saved.id, fileID)
        await assertInvalidResponse {
            try await client.botConversationFiles(chatId: "chat_bot_01")
        }
        await assertInvalidResponse {
            try await client.botConversationFile(chatId: "chat_bot_01", fileId: fileID)
        }
        XCTAssertEqual(step, 5)
    }

    func testBotAvatarRequiresCompleteSingleFrameDecodableCanonicalPNG() async throws {
        let client = makeClient()
        let revision = "avatar_revision_\(String(repeating: "a", count: 32))"
        let canonicalPNG = Self.pngData(width: 512, height: 512, color: .systemIndigo)
        let wrongSizePNG = Self.pngData(width: 256, height: 256, color: .systemIndigo)
        let animatedPNG = try Self.animatedPNGData()
        var trailingPNG = canonicalPNG
        trailingPNG.append(contentsOf: [0x41, 0x49, 0x44, 0x45, 0x4E])
        var forgedHeader = Data([137, 80, 78, 71, 13, 10, 26, 10, 0, 0, 0, 13, 73, 72, 68, 82])
        forgedHeader.append(contentsOf: [0, 0, 2, 0, 0, 0, 2, 0])
        let invalidPayloads = [wrongSizePNG, forgedHeader, animatedPNG, trailingPNG]
        var step = 0
        AidenRemoteMockURLProtocol.handler = { request in
            step += 1
            XCTAssertEqual(request.httpMethod, "GET")
            XCTAssertEqual(
                request.url?.path,
                "/api/aiden/v1/bots/bot_fixture_01/avatar/\(revision)"
            )
            XCTAssertEqual(request.value(forHTTPHeaderField: "Accept"), "image/png")
            XCTAssertEqual(request.value(forHTTPHeaderField: "Authorization"), "Bearer device-credential")
            if step == 1 {
                return Self.imageResponse(for: request, status: 200, data: canonicalPNG)
            }
            if step == 6 {
                return Self.imageResponse(
                    for: request,
                    status: 200,
                    data: canonicalPNG,
                    headers: ["Cache-Control": "no-store"]
                )
            }
            if step == 7 {
                return Self.imageResponse(for: request, status: 201, data: canonicalPNG)
            }
            return Self.imageResponse(for: request, status: 200, data: invalidPayloads[step - 2])
        }

        let content = try await client.botAvatar(botId: "bot_fixture_01", assetRevision: revision)
        XCTAssertEqual(content.data, canonicalPNG)
        XCTAssertEqual(content.assetRevision, revision)
        for _ in 0..<5 {
            await assertInvalidResponse {
                try await client.botAvatar(botId: "bot_fixture_01", assetRevision: revision)
            }
        }
        await assertUnexpectedStatus(201) {
            try await client.botAvatar(botId: "bot_fixture_01", assetRevision: revision)
        }
        XCTAssertEqual(step, 7)
    }

    /// Revision 45: a shared image is read from its session route, and only a
    /// PNG or JPEG answer with the no-store and nosniff headers is accepted.
    func testBotSessionImageReadsItsRouteAndAcceptsOnlyPNGOrJPEG() async throws {
        let client = makeClient()
        let png = Self.pngData(width: 4, height: 4, color: .systemIndigo)
        let answers: [(contentType: String, headers: [String: String])] = [
            ("image/png", ["Cache-Control": "no-store", "X-Content-Type-Options": "nosniff"]),
            ("image/jpeg", ["Cache-Control": "no-store", "X-Content-Type-Options": "nosniff"]),
            ("text/html", ["Cache-Control": "no-store", "X-Content-Type-Options": "nosniff"]),
            ("image/png", ["Cache-Control": "no-store"]),
            ("image/png", ["X-Content-Type-Options": "nosniff"]),
        ]
        var step = 0
        AidenRemoteMockURLProtocol.handler = { request in
            step += 1
            XCTAssertEqual(request.httpMethod, "GET")
            XCTAssertEqual(
                request.url?.path, "/api/aiden/v1/bots/bot_fixture_01/session/images/entry_fixture_shared_image_01")
            XCTAssertEqual(request.value(forHTTPHeaderField: "Authorization"), "Bearer device-credential")
            let answer = answers[step - 1]
            var headers = answer.headers
            headers["Content-Type"] = answer.contentType
            headers["Content-Length"] = String(png.count)
            let response = HTTPURLResponse(url: request.url!, statusCode: 200, httpVersion: nil, headerFields: headers)!
            return (response, png)
        }
        for _ in 0..<2 {
            let data = try await client.botSessionImage(
                botId: "bot_fixture_01", entryId: "entry_fixture_shared_image_01")
            XCTAssertEqual(data, png)
        }
        for _ in 0..<3 {
            await assertInvalidResponse {
                try await client.botSessionImage(botId: "bot_fixture_01", entryId: "entry_fixture_shared_image_01")
            }
        }
        await assertInvalidResponse {
            try await client.botSessionImage(botId: "bot_fixture_01", entryId: "../avatar")
        }
        XCTAssertEqual(step, 5, "an unsafe entry id never leaves the phone")
    }

    /// Revision 46: a browser recording is read from its chat route, and only
    /// an MP4 or WebM answer with the no-store and nosniff headers is accepted.
    func testBrowserRecordingReadsItsChatRouteAndAcceptsOnlyMP4OrWebM() async throws {
        let client = makeClient()
        let recordingID = "recording-0f1e2d3c-4b5a-4678-9abc-def012345678"
        let video = Data([0, 0, 0, 24, 0x66, 0x74, 0x79, 0x70, 0x69, 0x73, 0x6F, 0x6D])
        let safe = ["Cache-Control": "no-store", "X-Content-Type-Options": "nosniff"]
        let answers: [(status: Int, contentType: String, headers: [String: String], body: Data)] = [
            (200, "video/mp4", safe, video),
            (200, "video/webm", safe, video),
            (200, "video/quicktime", safe, video),
            (200, "text/html", safe, video),
            (200, "video/mp4", ["Cache-Control": "no-store"], video),
            (200, "video/mp4", ["X-Content-Type-Options": "nosniff"], video),
            (200, "video/mp4", safe, Data()),
            (404, "text/plain", safe, Data()),
        ]
        var step = 0
        AidenRemoteMockURLProtocol.handler = { request in
            step += 1
            XCTAssertEqual(request.httpMethod, "GET")
            XCTAssertEqual(request.url?.path, "/api/aiden/v1/chats/chat_fixture_01/recordings/\(recordingID)")
            XCTAssertNil(request.url?.query)
            XCTAssertEqual(request.value(forHTTPHeaderField: "Authorization"), "Bearer device-credential")
            let answer = answers[step - 1]
            var headers = answer.headers
            headers["Content-Type"] = answer.contentType
            headers["Content-Length"] = String(answer.body.count)
            let response = HTTPURLResponse(
                url: request.url!, statusCode: answer.status, httpVersion: nil, headerFields: headers)!
            return (response, answer.body)
        }
        let mp4 = try await client.browserRecording(chatId: "chat_fixture_01", recordingId: recordingID)
        XCTAssertEqual(mp4, AidenBrowserRecordingContent(data: video, mimeType: .mp4))
        let webm = try await client.browserRecording(chatId: "chat_fixture_01", recordingId: recordingID)
        XCTAssertEqual(webm.mimeType, .webm)
        for _ in 0..<5 {
            await assertInvalidResponse {
                try await client.browserRecording(chatId: "chat_fixture_01", recordingId: recordingID)
            }
        }
        await assertUnexpectedStatus(404) {
            try await client.browserRecording(chatId: "chat_fixture_01", recordingId: recordingID)
        }
        // Ids the recorder never names never leave the phone.
        for unsafe in ["../avatar", "recording-0F1E2D3C-4B5A-4678-9ABC-DEF012345678", "attachment_fixture_01"] {
            await assertInvalidResponse {
                try await client.browserRecording(chatId: "chat_fixture_01", recordingId: unsafe)
            }
        }
        XCTAssertEqual(step, 8)
    }

    func testBrowserRecordingsAreAnnouncedOnlyWithTheirFeatureToken() throws {
        func server(features: [String]?) throws -> AidenServer {
            var object: [String: Any] = [
                "protocolVersion": 1,
                "instanceId": "instance-1",
                "name": "Mac",
                "appVersion": "1.0",
                "capabilities": ["server:read", "chat:read"],
                "connectionMode": "lan",
                "serverTime": "2026-10-27T12:00:00Z",
            ]
            if let features { object["features"] = features }
            return try AidenRemoteJSONDecoder.decode(
                AidenServer.self, from: JSONSerialization.data(withJSONObject: object))
        }
        XCTAssertTrue(
            try server(features: ["chat-visuals-v1", "chat-browser-recordings-v1"]).supportsChatBrowserRecordings)
        XCTAssertFalse(
            try server(features: ["chat-visuals-v1", "chat-visual-viewer-v1"]).supportsChatBrowserRecordings)
        XCTAssertFalse(try server(features: nil).supportsChatBrowserRecordings)
    }

    func testBotAvatarUploadCarriesRevisionIdempotencyAndCanonicalStatus() async throws {
        let client = makeClient()
        let uploadData = Self.pngData(width: 32, height: 32, color: .systemTeal)
        let upload = try AidenBotAvatarUpload(
            mimeType: .png,
            data: uploadData.base64EncodedString()
        )
        let responseData = try botFixtureData(at: ["botAvatarUpload", "response"])
        let idempotencyKey = UUID(uuidString: "0595896D-875D-4561-8BDA-9A19B1D81FE2")!
        var step = 0
        AidenRemoteMockURLProtocol.handler = { request in
            step += 1
            XCTAssertEqual(request.httpMethod, "PUT")
            XCTAssertEqual(request.url?.path, "/api/aiden/v1/bots/bot_fixture_01/avatar")
            XCTAssertEqual(request.value(forHTTPHeaderField: "If-Match"), "bot_revision_10")
            XCTAssertEqual(
                request.value(forHTTPHeaderField: "Idempotency-Key"),
                idempotencyKey.uuidString.lowercased()
            )
            let body = try Self.jsonBody(request)
            XCTAssertEqual(body["mimeType"] as? String, "image/png")
            XCTAssertEqual(body["data"] as? String, uploadData.base64EncodedString())
            return Self.response(
                for: request,
                status: step == 1 ? 200 : 201,
                data: responseData
            )
        }

        let asset = try await client.putBotAvatar(
            botId: "bot_fixture_01",
            revision: "bot_revision_10",
            upload: upload,
            idempotencyKey: idempotencyKey
        )
        XCTAssertEqual(asset.width, 512)
        XCTAssertEqual(asset.height, 512)
        await assertUnexpectedStatus(201) {
            try await client.putBotAvatar(
                botId: "bot_fixture_01",
                revision: "bot_revision_10",
                upload: upload,
                idempotencyKey: idempotencyKey
            )
        }
        XCTAssertEqual(step, 2)
    }

    @MainActor
    func testBotChatFilesFollowBotAccessAndRevokeWithinExactGrant() async throws {
        let cacheRoot = FileManager.default.temporaryDirectory
            .appending(path: "aiden-bot-chat-tools-cache-\(UUID().uuidString)", directoryHint: .isDirectory)
        defer { try? FileManager.default.removeItem(at: cacheRoot) }
        let botCache = AidenBotCache(root: cacheRoot)
        let keychain = AidenRemoteMemoryKeychain()
        let store = AidenInstallationStore(keychain: keychain)
        let exchange = makeExchange(
            instanceId: "instance-bot-tools",
            deviceId: "device-bot-tools",
            credential: String(repeating: "T", count: 43),
            capabilities: [.serverRead, .workspaceRead, .botRead, .botWrite]
        )
        _ = try store.savePairing(exchange, trust: makeSystemTrust(), name: "Bot Mac")
        let session = makeSession()
        let botID = "bot_fixture_01"
        let chatID = "chat_bot_fixture_01"
        let fileID = "file_\(String(repeating: "F", count: 43))"
        let botDetail = try botFixtureData(at: ["botDetail"])
        let catalog = try botFixtureData(at: ["botCapabilityCatalog"])
        let index = Data(
            """
            {"snapshotId":"files_snapshot_1","entries":[{"id":"\(fileID)","displayPath":"notes.md",
            "name":"notes.md","kind":"file","size":12,"language":"markdown"}],
            "truncated":false,"maxEntries":4000,"maxDepth":20}
            """.utf8)
        var document = Data(
            """
            {"id":"\(fileID)","displayPath":"notes.md","content":"first","version":"file_revision_1","truncated":false}
            """.utf8)
        var currentBotDetail = botDetail
        var failBotLoad = false
        var revokeCredential = false
        var chatAccessReads = 0
        var writeCount = 0
        var conflictOnWrite = false

        func mutatedBotDetail(_ change: (inout [String: Any]) -> Void) throws -> Data {
            var object = try XCTUnwrap(JSONSerialization.jsonObject(with: botDetail) as? [String: Any])
            change(&object)
            return try JSONSerialization.data(withJSONObject: object)
        }

        AidenRemoteMockURLProtocol.handler = { request in
            let path = request.url?.path ?? ""
            switch (request.httpMethod, path) {
            case ("GET", "/api/aiden/v1/server"):
                return Self.response(
                    for: request, status: 200,
                    json: """
                        {"protocolVersion":1,"instanceId":"instance-bot-tools","name":"Bot Mac",
                        "appVersion":"1.0.0","capabilities":["server:read","workspace:read","bot:read","bot:write"],
                        "serverCapabilities":["server:read","workspace:read","bot:read","bot:write"],
                        "connectionMode":"lan","serverTime":"2026-08-23T12:00:00.000Z"}
                        """)
            case ("GET", "/api/aiden/v1/workspaces"):
                return Self.response(for: request, status: 200, json: "{\"workspaces\":[]}")
            case ("GET", "/api/aiden/v1/bots/\(botID)"):
                if failBotLoad { throw URLError(.cannotConnectToHost) }
                if revokeCredential {
                    return Self.response(
                        for: request,
                        status: 403,
                        json: """
                            {"error":{"code":"credential_revoked","message":"Pair again.",
                            "requestId":"request-bot-tools-revoked","retryable":false}}
                            """
                    )
                }
                return Self.response(for: request, status: 200, data: currentBotDetail)
            case ("GET", "/api/aiden/v1/chats/\(chatID)/capabilities"):
                chatAccessReads += 1
                return Self.response(for: request, status: 404, json: "{}")
            case ("GET", "/api/aiden/v1/bot-capabilities"):
                return Self.response(for: request, status: 200, data: catalog)
            case ("GET", "/api/aiden/v1/bot-conversations/\(chatID)/files"):
                return Self.response(for: request, status: 200, data: index)
            case ("GET", "/api/aiden/v1/bot-conversations/\(chatID)/files/\(fileID)"):
                return Self.response(for: request, status: 200, data: document)
            case ("PUT", "/api/aiden/v1/bot-conversations/\(chatID)/files/\(fileID)"):
                if conflictOnWrite {
                    return Self.response(
                        for: request, status: 409,
                        json: """
                            {"error":{"code":"revision_conflict","message":"The file changed.",
                            "requestId":"request-bot-tools-conflict","retryable":false}}
                            """)
                }
                writeCount += 1
                let body = try Self.jsonBody(request)
                XCTAssertEqual(body["expectedVersion"] as? String, "file_revision_1")
                document = try JSONSerialization.data(withJSONObject: [
                    "id": fileID,
                    "displayPath": "notes.md",
                    "content": body["content"] as? String ?? "",
                    "version": "file_revision_2",
                    "truncated": false,
                ])
                return Self.response(for: request, status: 200, data: document)
            default:
                XCTFail("Unexpected Bot tools request: \(request.httpMethod ?? "nil") \(path)")
                return Self.response(for: request, status: 500, json: "{}")
            }
        }

        let coordinator = AidenRemoteCoordinator(
            installationStore: store,
            clientFactory: { installation, credential in
                AidenRemoteClient(endpoint: installation.endpoint, credential: credential, session: session)
            }
        )
        await coordinator.start()
        XCTAssertEqual(coordinator.connectionState, .connected)

        let tools = AidenBotChatToolsModel(chatID: chatID, botID: botID, machine: "instance-bot-tools", cache: botCache)
        await tools.load(coordinator: coordinator)
        XCTAssertTrue(tools.hasFiles)
        let cachedAfterRefresh = await botCache.load(
            instanceId: "instance-bot-tools",
            deviceId: "device-bot-tools"
        )
        XCTAssertEqual(
            cachedAfterRefresh?.details.first?.visionModelSelection,
            tools.bot?.visionModelSelection)
        XCTAssertEqual(cachedAfterRefresh?.catalog(forBotID: botID), tools.catalog)

        let grant = try XCTUnwrap(tools.fileGrant(coordinator: coordinator, hostAllowsMutations: true))
        XCTAssertEqual(grant.chatID, chatID)
        XCTAssertEqual(grant.botID, botID)
        XCTAssertEqual(grant.botPolicyRevision, "bot_policy_revision_4")
        XCTAssertEqual(grant.catalogRevision, "bot_catalog_revision_3")
        XCTAssertTrue(grant.allowsWrites)

        let files = AidenBotConversationFilesModel(grant: grant)
        await files.load(coordinator: coordinator)
        let entry = try XCTUnwrap(files.index?.entries.first)
        let openedFile = await files.open(entry, coordinator: coordinator)
        XCTAssertTrue(openedFile)
        files.draft = "second"
        let savedFile = await files.save(coordinator: coordinator)
        XCTAssertTrue(savedFile)
        XCTAssertEqual(writeCount, 1)
        XCTAssertEqual(chatAccessReads, 0, "Bot chats no longer read per-chat access.")
        XCTAssertFalse(files.offersReload)

        // The file changed on the machine since it was opened: the editor offers Reload.
        conflictOnWrite = true
        files.draft = "third"
        let savedOverConflict = await files.save(coordinator: coordinator)
        XCTAssertFalse(savedOverConflict)
        XCTAssertTrue(files.offersReload, "A revision conflict offers Reload")
        await files.reloadDocument(coordinator: coordinator)
        XCTAssertFalse(files.offersReload, "Reloading clears the conflict")
        XCTAssertEqual(files.draft, "second")
        conflictOnWrite = false

        // A Bot access change on the Mac invalidates the grant before any write.
        currentBotDetail = try mutatedBotDetail { object in
            var access = object["access"] as? [String: Any] ?? [:]
            access["revision"] = "bot_policy_revision_5"
            object["access"] = access
        }
        let openedWithStaleGrant = await files.open(entry, coordinator: coordinator)
        XCTAssertFalse(openedWithStaleGrant)
        files.draft = "must not write"
        let savedWithStaleGrant = await files.save(coordinator: coordinator)
        XCTAssertFalse(savedWithStaleGrant)
        XCTAssertEqual(writeCount, 1, "A stale access grant must fail before any file write.")

        currentBotDetail = botDetail
        let readOnlyGrant = AidenBotConversationFileGrant(
            context: grant.context,
            chatID: grant.chatID,
            botID: grant.botID,
            botPolicyRevision: grant.botPolicyRevision,
            catalogRevision: grant.catalogRevision,
            allowsWrites: false
        )
        let readOnlyFiles = AidenBotConversationFilesModel(grant: readOnlyGrant)
        let readOnlySaved = await readOnlyFiles.save(coordinator: coordinator)
        XCTAssertFalse(readOnlySaved)
        XCTAssertEqual(writeCount, 1)

        failBotLoad = true
        let refreshedAfterOrdinaryFailure = await tools.refresh(coordinator: coordinator)
        XCTAssertFalse(refreshedAfterOrdinaryFailure)
        XCTAssertNil(
            tools.fileGrant(coordinator: coordinator, hostAllowsMutations: true),
            "A failed authoritative refresh must not keep granting Files.")
        XCTAssertNotNil(tools.bot, "A failed refresh should retain device-scoped cached Bot state.")
        XCTAssertNotNil(store.activeInstallation)
        failBotLoad = false
        revokeCredential = true
        let refreshedAfterRevocation = await tools.refresh(coordinator: coordinator)
        XCTAssertFalse(refreshedAfterRevocation)
        XCTAssertNil(tools.bot)
        XCTAssertNil(store.activeInstallation, "Credential revocation must use the coordinator purge bridge.")
    }

    @MainActor
    func testBotDeleteSendsTheBotRevisionAndOnlyWhenTheHostAdvertisesIt() async throws {
        let keychain = AidenRemoteMemoryKeychain()
        let store = AidenInstallationStore(keychain: keychain)
        let exchange = makeExchange(
            instanceId: "instance-bot-delete",
            deviceId: "device-bot-delete",
            credential: String(repeating: "D", count: 43),
            capabilities: [.serverRead, .workspaceRead, .botRead, .botWrite]
        )
        _ = try store.savePairing(exchange, trust: makeSystemTrust(), name: "Bot Mac")
        let session = makeSession()
        let botID = "bot_fixture_01"
        var features = "[]"
        var deletes: [String?] = []

        AidenRemoteMockURLProtocol.handler = { request in
            let path = request.url?.path ?? ""
            switch (request.httpMethod, path) {
            case ("GET", "/api/aiden/v1/server"):
                return Self.response(
                    for: request, status: 200,
                    json: """
                        {"protocolVersion":1,"instanceId":"instance-bot-delete","name":"Bot Mac",
                        "appVersion":"1.0.0","capabilities":["server:read","workspace:read","bot:read","bot:write"],
                        "serverCapabilities":["server:read","workspace:read","bot:read","bot:write"],
                        "features":\(features),
                        "connectionMode":"lan","serverTime":"2026-08-23T12:00:00.000Z"}
                        """)
            case ("GET", "/api/aiden/v1/workspaces"):
                return Self.response(for: request, status: 200, json: "{\"workspaces\":[]}")
            case ("DELETE", "/api/aiden/v1/bots/\(botID)"):
                deletes.append(request.value(forHTTPHeaderField: "If-Match"))
                return Self.response(for: request, status: 204, data: Data())
            default:
                XCTFail("Unexpected Bot delete request: \(request.httpMethod ?? "nil") \(path)")
                return Self.response(for: request, status: 500, json: "{}")
            }
        }

        let coordinator = AidenRemoteCoordinator(
            installationStore: store,
            clientFactory: { installation, credential in
                AidenRemoteClient(endpoint: installation.endpoint, credential: credential, session: session)
            }
        )
        await coordinator.start()
        XCTAssertEqual(coordinator.connectionState, .connected)
        XCTAssertFalse(
            AidenBotDeletion.isAvailable(coordinator: coordinator, machine: nil),
            "A host that does not advertise delete must not offer Delete.")

        features = "[\"bot-delete-v1\"]"
        await coordinator.start()
        XCTAssertTrue(AidenBotDeletion.isAvailable(coordinator: coordinator, machine: nil))

        try await AidenBotDeletion.delete(
            botID: botID, revision: "bot_revision_8", coordinator: coordinator, machine: nil)
        XCTAssertEqual(deletes, ["bot_revision_8"])
    }

    @MainActor
    func testDeletingABotAlreadyDeletedElsewhereSucceedsWithoutADeleteRequest() async throws {
        let keychain = AidenRemoteMemoryKeychain()
        let store = AidenInstallationStore(keychain: keychain)
        let exchange = makeExchange(
            instanceId: "instance-bot-gone",
            deviceId: "device-bot-gone",
            credential: String(repeating: "G", count: 43),
            capabilities: [.serverRead, .workspaceRead, .botRead, .botWrite]
        )
        _ = try store.savePairing(exchange, trust: makeSystemTrust(), name: "Bot Mac")
        let session = makeSession()
        let botID = "bot_fixture_gone"
        var deletes = 0
        var detailStatus = 404

        AidenRemoteMockURLProtocol.handler = { request in
            let path = request.url?.path ?? ""
            switch (request.httpMethod, path) {
            case ("GET", "/api/aiden/v1/server"):
                return Self.response(
                    for: request, status: 200,
                    json: """
                        {"protocolVersion":1,"instanceId":"instance-bot-gone","name":"Bot Mac",
                        "appVersion":"1.0.0","capabilities":["server:read","workspace:read","bot:read","bot:write"],
                        "serverCapabilities":["server:read","workspace:read","bot:read","bot:write"],
                        "features":["bot-delete-v1"],
                        "connectionMode":"lan","serverTime":"2026-08-23T12:00:00.000Z"}
                        """)
            case ("GET", "/api/aiden/v1/workspaces"):
                return Self.response(for: request, status: 200, json: "{\"workspaces\":[]}")
            case ("GET", "/api/aiden/v1/bots/\(botID)"):
                return Self.response(
                    for: request,
                    status: detailStatus,
                    json: #"{"error":{"code":"not_found","message":"Gone","requestId":"request-1","retryable":false}}"#
                )
            case ("DELETE", "/api/aiden/v1/bots/\(botID)"):
                deletes += 1
                return Self.response(for: request, status: 204, data: Data())
            default:
                XCTFail("Unexpected request: \(request.httpMethod ?? "nil") \(path)")
                return Self.response(for: request, status: 500, json: "{}")
            }
        }

        let coordinator = AidenRemoteCoordinator(
            installationStore: store,
            clientFactory: { installation, credential in
                AidenRemoteClient(endpoint: installation.endpoint, credential: credential, session: session)
            }
        )
        await coordinator.start()
        try await AidenBotDeletion.deleteListed(botID: botID, coordinator: coordinator, machine: nil)
        XCTAssertEqual(deletes, 0, "A Bot the Mac no longer has needs no delete request.")

        // Any other failure still reports that the Bot wasn't deleted.
        detailStatus = 500
        do {
            try await AidenBotDeletion.deleteListed(botID: botID, coordinator: coordinator, machine: nil)
            XCTFail("A server failure must not count as deleted.")
        } catch {
            XCTAssertFalse(AidenBotDeletion.isAlreadyGone(error))
        }
        XCTAssertEqual(deletes, 0)
    }

    func testUsageReadsPrivacySafeMacAggregate() async throws {
        let client = makeClient()
        AidenRemoteMockURLProtocol.handler = { request in
            XCTAssertEqual(request.url?.absoluteString, "https://aiden.test/api/aiden/v1/usage?range=30d")
            XCTAssertEqual(request.value(forHTTPHeaderField: "Authorization"), "Bearer device-credential")
            return Self.response(
                for: request,
                status: 200,
                json: """
                    {
                      "range":"30d","startDate":"2026-07-21","endDate":"2026-08-19",
                      "totals":{
                        "requests":12,"completedRequests":11,"failedRequests":1,"cancelledRequests":0,
                        "reportedTokenRequests":10,"unmeteredRequests":2,"localRequests":3,
                        "costedRequests":8,"unpricedHostedRequests":1,"hostedCostUsd":1.25,
                        "activeDays":4,"currentStreak":2,"longestStreak":3,
                        "tokens":{"input":100,"output":50,"cacheRead":10,"cacheWrite":2,"cacheWrite1h":1,"reasoning":8,"total":170}
                      },
                      "days":[{
                        "date":"2026-08-19","requests":4,"reportedTokenRequests":3,"unmeteredRequests":1,
                        "tokens":{"input":40,"output":20,"cacheRead":4,"cacheWrite":1,"cacheWrite1h":0,"reasoning":3,"total":67},
                        "hostedCostUsd":0.45
                      }],
                      "models":[{
                        "providerId":"openai","providerLabel":"OpenAI","modelId":"gpt-5.6",
                        "modelLabel":"GPT-5.6","local":false,"requests":8,"reportedTokenRequests":7,
                        "unmeteredRequests":1,
                        "tokens":{"input":80,"output":40,"cacheRead":8,"cacheWrite":2,"cacheWrite1h":1,"reasoning":6,"total":136},
                        "hostedCostUsd":1.05
                      }]
                    }
                    """
            )
        }

        let usage = try await client.usage()
        XCTAssertEqual(usage.range, "30d")
        XCTAssertEqual(usage.totals.requests, 12)
        XCTAssertEqual(usage.totals.tokens.total, 170)
        XCTAssertEqual(usage.totals.hostedCostUsd, 1.25)
        XCTAssertEqual(usage.days.first?.date, "2026-08-19")
        XCTAssertEqual(usage.days.first?.tokens.total, 67)
        XCTAssertEqual(usage.models.first?.modelLabel, "GPT-5.6")
        XCTAssertEqual(usage.models.first?.requests, 8)

        let heatmap = AidenUsagePresentation.heatmapDays(for: usage)
        XCTAssertEqual(heatmap.count, 30)
        XCTAssertEqual(heatmap.first?.date, "2026-07-21")
        XCTAssertEqual(heatmap.first?.tokens, 0)
        XCTAssertEqual(heatmap.last?.date, "2026-08-19")
        XCTAssertEqual(heatmap.last?.tokens, 67)
        XCTAssertEqual(AidenUsagePresentation.ratio(3, of: 12), 0.25)
        XCTAssertEqual(AidenUsagePresentation.ratio(1, of: 0), 0)
        XCTAssertEqual(
            AidenUsagePresentation.tokenCount(
                1_234_567_890_123,
                locale: Locale(identifier: "en_US")
            ),
            "1,234,567,890,123"
        )
        XCTAssertEqual(
            AidenUsagePresentation.tokenCount(
                Int.max,
                locale: Locale(identifier: "en_US")
            ),
            "9,223,372,036,854,775,807"
        )
    }

    func testSpeechSetupAndTranscriptionUseCanonicalBoundedRoutes() async throws {
        let client = makeClient()
        let statusJSON = """
            {
              "engine":{"ready":true,"error":null},
              "selectedModelId":"parakeet-v3",
              "models":[{
                "id":"parakeet-v3","name":"Parakeet","description":"Local speech",
                "sizeLabel":"620 MB","quant":"int8","languagesLabel":"25 languages",
                "accuracy":0.8,"speed":0.85,"recommended":true,"installed":true
              }],
              "input":{"encoding":"pcm_s16le","sampleRate":16000,"channels":1,"maximumSeconds":60,"partialResults":false}
            }
            """
        AidenRemoteMockURLProtocol.handler = { request in
            XCTAssertEqual(request.value(forHTTPHeaderField: "Authorization"), "Bearer device-credential")
            switch (request.httpMethod, request.url?.path) {
            case ("GET", "/api/aiden/v1/speech"):
                return Self.response(for: request, status: 200, json: statusJSON)
            case ("POST", "/api/aiden/v1/speech/models/parakeet-v3/download"):
                return Self.response(for: request, status: 202, json: statusJSON)
            case ("POST", "/api/aiden/v1/speech/transcriptions"):
                XCTAssertNil(request.value(forHTTPHeaderField: "Content-Encoding"))
                let body = try XCTUnwrap(
                    JSONSerialization.jsonObject(with: Self.bodyData(request)) as? [String: Any]
                )
                XCTAssertEqual(body["encoding"] as? String, "pcm_s16le")
                XCTAssertEqual(body["sampleRate"] as? Int, 16_000)
                XCTAssertEqual(body["channels"] as? Int, 1)
                XCTAssertEqual(body["modelId"] as? String, "parakeet-v3")
                XCTAssertEqual(body["pcmBase64"] as? String, "AAA=")
                return Self.response(
                    for: request,
                    status: 200,
                    json: #"{"text":"Hello from the Mac","modelId":"parakeet-v3"}"#
                )
            default:
                XCTFail("Unexpected speech request \(request.httpMethod ?? "") \(request.url?.path ?? "")")
                return Self.response(
                    for: request, status: 404, json: #"{"error":{"code":"not_found","message":"Unexpected route."}}"#)
            }
        }

        let status = try await client.speechStatus()
        XCTAssertTrue(status.engine.ready)
        XCTAssertFalse(status.input.partialResults)
        let downloadStatus = try await client.downloadSpeechModel("parakeet-v3")
        XCTAssertEqual(downloadStatus.selectedModelId, "parakeet-v3")
        let transcript = try await client.transcribeSpeech(pcm16: Data([0, 0]), modelId: "parakeet-v3")
        XCTAssertEqual(transcript.text, "Hello from the Mac")
    }

    func testSpeechTranscriptionGzipsOnlyAfterServerAdvertisesSupport() async throws {
        let client = makeClient()
        let pcm = Data(repeating: 0, count: 32_000)
        AidenRemoteMockURLProtocol.handler = { request in
            switch (request.httpMethod, request.url?.path) {
            case ("GET", "/api/aiden/v1/server"):
                return Self.response(
                    for: request, status: 200,
                    json:
                        #"{"protocolVersion":1,"instanceId":"instance-1","name":"Home","appVersion":"1","capabilities":["server:read","chat:write"],"serverCapabilities":["server:read","chat:write"],"connectionMode":"lan","serverTime":"2026-10-18T00:00:00Z","features":["speech-request-gzip-v1"]}"#
                )
            case ("POST", "/api/aiden/v1/speech/transcriptions"):
                XCTAssertEqual(request.value(forHTTPHeaderField: "Content-Encoding"), "gzip")
                XCTAssertEqual(request.value(forHTTPHeaderField: "Content-Type"), "application/json")
                let encoded = try Self.bodyData(request)
                XCTAssertEqual(Array(encoded.prefix(2)), [0x1f, 0x8b])
                let body = try XCTUnwrap(JSONSerialization.jsonObject(with: Self.gunzip(encoded)) as? [String: Any])
                XCTAssertEqual(body["pcmBase64"] as? String, pcm.base64EncodedString())
                XCTAssertEqual(body["encoding"] as? String, "pcm_s16le")
                XCTAssertEqual(body["modelId"] as? String, "parakeet-v3")
                XCTAssertLessThan(encoded.count, pcm.base64EncodedString().utf8.count)
                return Self.response(for: request, status: 200, json: #"{"text":"Hello","modelId":"parakeet-v3"}"#)
            default:
                XCTFail("Unexpected speech request")
                return Self.response(for: request, status: 404, json: #"{}"#)
            }
        }
        _ = try await client.server()
        let result = try await client.transcribeSpeech(pcm16: pcm, modelId: "parakeet-v3")
        XCTAssertEqual(result.text, "Hello")
    }

    func testSpeechStatusDecodesSixModelsWithAdditiveFieldsAndVerifyPhase() async throws {
        let client = makeClient()
        let statusJSON = """
            {
              "engine":{"ready":true,"error":null},
              "selectedModelId":"parakeet-v3",
              "models":[
              {"id":"parakeet-v3","name":"Parakeet TDT 0.6B v3","description":"Fast and accurate across 25 European languages.","sizeLabel":"487 MB","quant":"int8","languagesLabel":"25 languages","accuracy":0.88,"speed":0.79,"recommended":true,"installed":true,"languages":["bg","hr","cs"],"capabilities":{"autoDetect":true,"languageHint":false,"translateToEnglish":false,"maxWindowSeconds":null},"license":{"name":"CC-BY-4.0 (NVIDIA)","url":"https://creativecommons.org/licenses/by/4.0/"}},
              {"id":"parakeet-v2","name":"Parakeet TDT 0.6B v2","description":"English only, and the most accurate model for English.","sizeLabel":"482 MB","quant":"int8","languagesLabel":"English","accuracy":0.89,"speed":0.85,"recommended":false,"installed":false,"languages":["en"],"capabilities":{"autoDetect":false,"languageHint":false,"translateToEnglish":false,"maxWindowSeconds":null},"license":{"name":"CC-BY-4.0 (NVIDIA)","url":"https://creativecommons.org/licenses/by/4.0/"}},
              {"id":"canary-180m-flash","name":"Canary 180M Flash","description":"Small and very fast. English, German, Spanish and French, with translation to English.","sizeLabel":"154 MB","quant":"int8","languagesLabel":"English, German, Spanish, French","accuracy":0.88,"speed":0.98,"recommended":false,"installed":false,"languages":["en","de","es","fr"],"capabilities":{"autoDetect":false,"languageHint":true,"translateToEnglish":true,"maxWindowSeconds":null},"license":{"name":"CC-BY-4.0 (NVIDIA)","url":"https://creativecommons.org/licenses/by/4.0/"}},
              {"id":"whisper-turbo","name":"Whisper Large v3 Turbo","description":"Broadest language coverage. Slower than the others.","sizeLabel":"564 MB","quant":"int8","languagesLabel":"99 languages","accuracy":0.88,"speed":0.35,"recommended":false,"installed":false,"languages":["en","zh","de"],"capabilities":{"autoDetect":true,"languageHint":true,"translateToEnglish":false,"maxWindowSeconds":30},"license":{"name":"MIT (OpenAI Whisper)","url":"https://github.com/openai/whisper/blob/main/LICENSE"},"download":{"id":"whisper-turbo","percentage":90,"phase":"verify","status":"downloading"}},
              {"id":"sense-voice","name":"SenseVoice Small","description":"Fast Chinese, Cantonese, English, Japanese and Korean.","sizeLabel":"163 MB","quant":"int8","languagesLabel":"Chinese, Cantonese, English, Japanese, Korean","accuracy":0.81,"speed":0.98,"recommended":false,"installed":false,"languages":["zh","yue","en","ja","ko"],"capabilities":{"autoDetect":true,"languageHint":true,"translateToEnglish":false,"maxWindowSeconds":30},"license":{"name":"FunASR Model License 1.1","url":"https://github.com/modelscope/FunASR/blob/main/MODEL_LICENSE","attribution":"SenseVoice Small, Alibaba FunAudioLLM"}},
              {"id":"moonshine-base-en","name":"Moonshine Base","description":"Tiny English model for computers with little free memory.","sizeLabel":"111 MB","quant":"int8","languagesLabel":"English","accuracy":0.8,"speed":0.99,"recommended":false,"installed":false,"languages":["en"],"capabilities":{"autoDetect":false,"languageHint":false,"translateToEnglish":false,"maxWindowSeconds":30},"license":{"name":"MIT (Moonshine English models)","url":"https://github.com/moonshine-ai/moonshine/blob/main/LICENSE"}}
            ],
              "input":{"encoding":"pcm_s16le","sampleRate":16000,"channels":1,"maximumSeconds":60,"partialResults":false}
            }
            """
        AidenRemoteMockURLProtocol.handler = { request in
            Self.response(for: request, status: 200, json: statusJSON)
        }

        let status = try await client.speechStatus()
        XCTAssertEqual(status.models.count, 6)
        XCTAssertEqual(status.models.map(\.sizeLabel).first, "487 MB")
        let whisper = try XCTUnwrap(status.models.first { $0.id == "whisper-turbo" })
        XCTAssertEqual(whisper.download?.phase, "verify")
        XCTAssertEqual(whisper.download?.percentage, 90)
        XCTAssertNil(status.models[0].download)
    }

    func testWorkspaceCreateUpdateAndDeleteCarryMutationPreconditions() async throws {
        let client = makeClient()
        var step = 0
        AidenRemoteMockURLProtocol.handler = { request in
            step += 1
            switch step {
            case 1:
                XCTAssertEqual(request.httpMethod, "POST")
                XCTAssertNotNil(request.value(forHTTPHeaderField: "Idempotency-Key"))
                let object = try Self.jsonBody(request)
                XCTAssertEqual(object["mode"] as? String, "folderless")
                XCTAssertEqual(object["name"] as? String, "New Workspace")
                return Self.workspaceResponse(for: request, status: 201, revision: "rev-1")
            case 2:
                XCTAssertEqual(request.httpMethod, "PATCH")
                XCTAssertEqual(request.value(forHTTPHeaderField: "If-Match"), "rev-1")
                let object = try Self.jsonBody(request)
                XCTAssertEqual(object["permission"] as? String, "full")
                XCTAssertEqual(object["confirmedForeground"] as? Bool, true)
                return Self.workspaceResponse(for: request, status: 200, revision: "rev-2")
            case 3:
                XCTAssertEqual(request.httpMethod, "DELETE")
                XCTAssertEqual(request.value(forHTTPHeaderField: "If-Match"), "rev-2")
                return (
                    HTTPURLResponse(url: request.url!, statusCode: 204, httpVersion: nil, headerFields: nil)!, Data()
                )
            default:
                XCTFail("Unexpected request")
                return Self.response(for: request, status: 500, json: "{}")
            }
        }

        let created = try await client.createWorkspace(.folderless(name: "New Workspace"))
        let updated = try await client.updateWorkspace(
            id: created.id,
            revision: created.revision,
            patch: AidenWorkspacePatch(permission: .full)
        )
        try await client.removeWorkspace(id: updated.id, revision: updated.revision)
        XCTAssertEqual(step, 3)
    }

    func testApprovedFolderBrowserUsesOpaqueLocationsAndSelection() async throws {
        let client = makeClient()
        var step = 0
        let location = "loc_\(String(repeating: "L", count: 43))"
        AidenRemoteMockURLProtocol.handler = { request in
            step += 1
            switch step {
            case 1:
                XCTAssertEqual(request.url?.path, "/api/aiden/v1/workspace-browser/children")
                let components = try XCTUnwrap(URLComponents(url: request.url!, resolvingAgainstBaseURL: false))
                XCTAssertEqual(components.queryItems, [URLQueryItem(name: "location", value: location)])
                return Self.response(
                    for: request,
                    status: 200,
                    json: """
                        {"rootId":"root-1","label":"Projects","breadcrumbs":[],
                        "entries":[{"id":"entry-1","name":"aiden-agent","location":"\(location)"}]}
                        """
                )
            case 2:
                XCTAssertEqual(request.url?.path, "/api/aiden/v1/workspace-browser/selections")
                XCTAssertEqual(try Self.jsonBody(request)["location"] as? String, location)
                return Self.response(
                    for: request,
                    status: 201,
                    json: """
                        {"selection":"sel_\(String(repeating: "S", count: 43))",
                        "displayName":"aiden-agent","expiresAt":"2026-08-19T07:05:00.000Z"}
                        """
                )
            default:
                XCTFail("Unexpected request")
                return Self.response(for: request, status: 500, json: "{}")
            }
        }

        let page = try await client.browserChildren(location: location)
        XCTAssertEqual(page.entries.first?.name, "aiden-agent")
        let selection = try await client.createWorkspaceSelection(location: location)
        XCTAssertTrue(selection.selection.hasPrefix("sel_"))
    }

    func testCredentialRevocationIsTypedAndNeverEchoesCredential() async throws {
        let client = makeClient()
        AidenRemoteMockURLProtocol.handler = { request in
            Self.response(
                for: request,
                status: 401,
                json: """
                    {"error":{"code":"credential_revoked","message":"Pair this device again.",
                    "requestId":"request-1","retryable":false}}
                    """
            )
        }

        do {
            _ = try await client.workspaces()
            XCTFail("Expected credential revocation")
        } catch let error as AidenRemoteClientError {
            XCTAssertTrue(error.isCredentialRevoked)
            XCTAssertFalse(error.localizedDescription.contains("device-credential"))
        }
    }

    func testChatDetailRejectsMismatchedResponseIdentity() async throws {
        let client = makeClient()
        AidenRemoteMockURLProtocol.handler = { request in
            XCTAssertEqual(request.httpMethod, "GET")
            XCTAssertEqual(request.url?.path, "/api/aiden/v1/chats/chat-requested")
            return Self.chatResponse(
                for: request,
                status: 200,
                revision: "revision-1",
                id: "chat-returned"
            )
        }

        do {
            _ = try await client.chat(id: "chat-requested")
            XCTFail("A chat response for another identity must be rejected.")
        } catch let error as AidenRemoteClientError {
            guard case .invalidResponse = error else {
                return XCTFail("Expected invalidResponse, got \(error).")
            }
        }
    }

    func testAChatStartedUnderChatsAsksTheMacForAFolderOfItsOwn() async throws {
        let client = makeClient()
        AidenRemoteMockURLProtocol.handler = { request in
            XCTAssertEqual(request.httpMethod, "POST")
            XCTAssertEqual(request.url?.path, "/api/aiden/v1/chats")
            XCTAssertEqual(try Self.jsonBody(request)["workspaceId"] as? String, "default")
            XCTAssertEqual(try Self.jsonBody(request)["noWorkspace"] as? Bool, true)
            return Self.chatResponse(for: request, status: 201, revision: "revision-1")
        }
        _ = try await client.createChat(workspaceId: "default", noWorkspace: true)
    }

    func testChatCRUDModelsTurnCancelAndApprovalUseCanonicalRoutes() async throws {
        let client = makeClient()
        var step = 0
        AidenRemoteMockURLProtocol.handler = { request in
            step += 1
            switch step {
            case 1:
                XCTAssertEqual(request.httpMethod, "GET")
                XCTAssertEqual(request.url?.path, "/api/aiden/v1/chats")
                XCTAssertEqual(
                    URLComponents(url: request.url!, resolvingAgainstBaseURL: false)?.queryItems,
                    [URLQueryItem(name: "workspaceId", value: "workspace-1")])
                return Self.response(for: request, status: 200, json: "{\"chats\":[]}")
            case 2:
                XCTAssertEqual(request.httpMethod, "POST")
                XCTAssertNotNil(request.value(forHTTPHeaderField: "Idempotency-Key"))
                XCTAssertEqual(try Self.jsonBody(request)["workspaceId"] as? String, "workspace-1")
                // An ordinary create never asks the Mac for a No workspace folder (revision 51).
                XCTAssertNil(try Self.jsonBody(request)["noWorkspace"])
                return Self.chatResponse(for: request, status: 201, revision: "revision-1")
            case 3:
                XCTAssertEqual(request.httpMethod, "PATCH")
                XCTAssertEqual(request.value(forHTTPHeaderField: "If-Match"), "revision-1")
                XCTAssertEqual(try Self.jsonBody(request)["title"] as? String, "Renamed")
                return Self.chatResponse(for: request, status: 200, revision: "revision-2", title: "Renamed")
            case 4:
                XCTAssertEqual(request.url?.path, "/api/aiden/v1/models")
                return Self.response(
                    for: request,
                    status: 200,
                    json: """
                        {"providers":[{"id":"openai","label":"OpenAI","models":[
                        {"id":"gpt-5.6","label":"GPT-5.6","thinkingLevels":["high","max"],
                        "defaultThinkingLevel":"max","thinkingCanDisable":false}]}],
                        "defaults":{"providerId":"openai","modelId":"gpt-5.6"}}
                        """
                )
            case 5:
                XCTAssertEqual(request.url?.path, "/api/aiden/v1/chats/chat-1/turns")
                XCTAssertNotNil(request.value(forHTTPHeaderField: "Idempotency-Key"))
                let body = try Self.jsonBody(request)
                XCTAssertEqual(body["text"] as? String, "Work on this")
                XCTAssertEqual(body["thinkingLevel"] as? String, "max")
                return Self.response(
                    for: request,
                    status: 202,
                    json: """
                        {"turnId":"turn-1","streamId":"stream-1","status":"accepted",
                        "message":{"id":"message-1","role":"user","text":"Work on this",
                        "createdAt":"2026-08-19T07:00:00.000Z"}}
                        """
                )
            case 6:
                XCTAssertEqual(request.url?.path, "/api/aiden/v1/streams/stream-1")
                return Self.response(
                    for: request,
                    status: 200,
                    json: """
                        {"streamId":"stream-1","chatId":"chat-1","turnId":"turn-1",
                        "state":"waiting_for_approval","lastSequence":3,
                        "updatedAt":"2026-08-19T07:00:01.000Z"}
                        """
                )
            case 7:
                XCTAssertEqual(request.url?.path, "/api/aiden/v1/streams/stream-1/approval")
                return Self.response(
                    for: request,
                    status: 200,
                    json: """
                        {"approval":{
                        "approvalId":"approval-1","streamId":"stream-1","chatId":"chat-1",
                        "summary":"Allow this command?","toolCallId":"tool-1","toolName":"run_command",
                        "expiresAt":"2026-08-19T07:05:01.000Z","canAllow":true}}
                        """
                )
            case 8:
                XCTAssertEqual(request.url?.path, "/api/aiden/v1/streams/stream-1/cancel")
                XCTAssertNotNil(request.value(forHTTPHeaderField: "Idempotency-Key"))
                return Self.streamStatusResponse(for: request, state: "cancelled")
            case 9:
                XCTAssertEqual(request.url?.path, "/api/aiden/v1/approvals/approval-1/respond")
                XCTAssertEqual(try Self.jsonBody(request)["decision"] as? String, "allow")
                return Self.response(
                    for: request,
                    status: 200,
                    json:
                        "{\"approvalId\":\"approval-1\",\"decision\":\"allow\",\"resolvedAt\":\"2026-08-19T07:00:00.000Z\"}"
                )
            case 10:
                XCTAssertEqual(request.httpMethod, "DELETE")
                XCTAssertEqual(request.value(forHTTPHeaderField: "If-Match"), "revision-2")
                return (
                    HTTPURLResponse(url: request.url!, statusCode: 204, httpVersion: nil, headerFields: nil)!, Data()
                )
            default:
                XCTFail("Unexpected chat request")
                return Self.response(for: request, status: 500, json: "{}")
            }
        }

        let initialChats = try await client.chats(workspaceId: "workspace-1")
        XCTAssertEqual(initialChats, [])
        let created = try await client.createChat(workspaceId: "workspace-1")
        let updated = try await client.updateChat(id: created.id, revision: created.revision, title: "Renamed")
        let catalog = try await client.modelCatalog()
        XCTAssertEqual(catalog.providers.first?.models.first?.thinkingLevels, ["high", "max"])
        XCTAssertEqual(catalog.providers.first?.models.first?.effectiveThinkingLevel, "max")
        XCTAssertEqual(catalog.providers.first?.models.first?.thinkingCanDisable, false)
        let turn = try await client.startTurn(
            chatId: updated.id,
            request: .init(text: "Work on this", providerId: "openai", modelId: "gpt-5.6", thinkingLevel: "max")
        )
        let runningStatus = try await client.streamStatus(id: turn.streamId)
        let pendingApproval = try await client.streamApproval(id: turn.streamId)
        let cancelledStatus = try await client.cancelStream(id: turn.streamId)
        let approval = try await client.respondToApproval(id: "approval-1", decision: .allow)
        XCTAssertEqual(runningStatus.state, .waitingForApproval)
        XCTAssertEqual(pendingApproval.approval?.approvalId, "approval-1")
        XCTAssertEqual(pendingApproval.approval?.toolName, "run_command")
        XCTAssertEqual(pendingApproval.approval?.canAllow, true)
        XCTAssertEqual(cancelledStatus.state, .cancelled)
        XCTAssertEqual(approval.decision, .allow)
        try await client.removeChat(id: updated.id, revision: updated.revision)
        XCTAssertEqual(step, 10)
    }

    func testApprovalScopeIsSentOnlyForBroaderAllowsAndEchoedBack() async throws {
        let client = makeClient()
        var bodies: [[String: Any]] = []
        AidenRemoteMockURLProtocol.handler = { request in
            let body = (try? Self.jsonBody(request)) ?? [:]
            bodies.append(body)
            let decision = body["decision"] as? String ?? "allow"
            let scope = (body["scope"] as? String).map { ",\"scope\":\"\($0)\"" } ?? ""
            return Self.response(
                for: request,
                status: 200,
                json:
                    "{\"approvalId\":\"approval-1\",\"decision\":\"\(decision)\"\(scope),\"resolvedAt\":\"2026-08-19T07:00:00.000Z\"}"
            )
        }

        let remembered = try await client.respondToApproval(id: "approval-1", decision: .allow, scope: .always)
        let once = try await client.respondToApproval(id: "approval-1", decision: .allow, scope: .once)
        let denied = try await client.respondToApproval(id: "approval-1", decision: .deny, scope: .chat)

        XCTAssertEqual(bodies.count, 3)
        XCTAssertEqual(bodies[0]["scope"] as? String, "always")
        XCTAssertEqual(remembered.scope, .always)
        // A one-time allow and any deny keep the pre-revision-17 wire shape.
        XCTAssertEqual(Set(bodies[1].keys), ["decision"])
        XCTAssertNil(once.scope)
        XCTAssertEqual(Set(bodies[2].keys), ["decision"])
        XCTAssertEqual(denied.decision, .deny)
    }

    func testAttachmentUploadTurnProjectionAndRemovalUseBoundedCanonicalRoutes() async throws {
        let client = makeClient()
        let attachmentID = "att_\(String(repeating: "A", count: 43))"
        var step = 0
        AidenRemoteMockURLProtocol.handler = { request in
            step += 1
            switch step {
            case 1:
                XCTAssertEqual(request.httpMethod, "POST")
                XCTAssertEqual(request.url?.path, "/api/aiden/v1/chats/chat-1/attachments")
                let body = try Self.jsonBody(request)
                XCTAssertEqual(body["name"] as? String, "notes.md")
                XCTAssertEqual(body["mimeType"] as? String, "text/markdown")
                XCTAssertEqual(body["kind"] as? String, "text")
                XCTAssertEqual(body["text"] as? String, "# Notes")
                XCTAssertNil(body["path"])
                return Self.response(
                    for: request,
                    status: 201,
                    json: """
                        {"id":"\(attachmentID)","name":"notes.md","mimeType":"text/markdown",
                        "kind":"text","size":7,"expiresAt":"2026-08-19T07:10:00.000Z"}
                        """
                )
            case 2:
                XCTAssertEqual(request.url?.path, "/api/aiden/v1/chats/chat-1/turns")
                let body = try Self.jsonBody(request)
                XCTAssertEqual(body["text"] as? String, "")
                XCTAssertEqual(body["attachmentIds"] as? [String], [attachmentID])
                return Self.response(
                    for: request,
                    status: 202,
                    json: """
                        {"turnId":"turn-1","streamId":"stream-1","status":"accepted",
                        "message":{"id":"message-1","role":"user","text":"",
                        "attachments":[{"id":"\(attachmentID)","name":"notes.md",
                        "mimeType":"text/markdown","kind":"text","size":7}],
                        "createdAt":"2026-08-19T07:00:00.000Z"}}
                        """
                )
            case 3:
                XCTAssertEqual(request.httpMethod, "DELETE")
                XCTAssertEqual(request.url?.path, "/api/aiden/v1/chats/chat-1/attachments/\(attachmentID)")
                return (
                    HTTPURLResponse(url: request.url!, statusCode: 204, httpVersion: nil, headerFields: nil)!, Data()
                )
            default:
                XCTFail("Unexpected attachment request")
                return Self.response(for: request, status: 500, json: "{}")
            }
        }

        let reference = try await client.uploadAttachment(
            chatId: "chat-1",
            upload: .text(name: "notes.md", mimeType: "text/markdown", text: "# Notes")
        )
        let turn = try await client.startTurn(
            chatId: "chat-1",
            request: .init(text: "", attachmentIds: [reference.id])
        )
        XCTAssertEqual(turn.message.attachments?.first?.id, attachmentID)
        XCTAssertEqual(turn.message.attachments?.first?.size, 7)
        try await client.removeAttachment(chatId: "chat-1", attachmentId: attachmentID)
        XCTAssertEqual(step, 3)
    }

    /// Contract revision 50: with `attachments:raw` a PNG or JPEG goes to the
    /// chat and Bot upload routes as its own bytes, its name percent-encoded;
    /// text, and every upload without the grant, keep the JSON envelope.
    func testRawPictureUploadsSendTheBytesAndOtherUploadsKeepJSON() async throws {
        let client = makeClient()
        let attachmentID = "att_\(String(repeating: "R", count: 43))"
        let imageData = UIGraphicsImageRenderer(size: CGSize(width: 8, height: 8)).pngData { context in
            UIColor.systemTeal.setFill()
            context.fill(CGRect(x: 0, y: 0, width: 8, height: 8))
        }
        var seen: [(path: String?, contentType: String?, name: String?, body: Data)] = []
        AidenRemoteMockURLProtocol.handler = { request in
            XCTAssertEqual(request.httpMethod, "POST")
            seen.append(
                (
                    request.url?.path,
                    request.value(forHTTPHeaderField: "Content-Type"),
                    request.value(forHTTPHeaderField: "Aiden-Attachment-Name"),
                    try Self.bodyData(request)
                ))
            return Self.response(
                for: request,
                status: 201,
                json: """
                    {"id":"\(attachmentID)","name":"Café photo.png","mimeType":"image/png",
                    "kind":"image","size":\(imageData.count),"expiresAt":"2026-11-02T07:10:00.000Z"}
                    """
            )
        }
        let picture = AidenAttachmentUpload.image(name: "Café photo.png", mimeType: "image/png", data: imageData)

        let chatReference = try await client.uploadAttachment(
            chatId: "chat-1", upload: picture, rawImages: true, progress: nil)
        _ = try await client.uploadBotAttachment(botId: "bot-1", upload: picture, rawImages: true, progress: nil)
        _ = try await client.uploadAttachment(chatId: "chat-1", upload: picture, rawImages: false, progress: nil)
        _ = try await client.uploadAttachment(
            chatId: "chat-1",
            upload: .text(name: "notes.md", mimeType: "text/markdown", text: "# Notes"),
            rawImages: true,
            progress: nil
        )

        XCTAssertEqual(chatReference.id, attachmentID)
        XCTAssertEqual(
            seen.map(\.path),
            [
                "/api/aiden/v1/chats/chat-1/attachments",
                "/api/aiden/v1/bots/bot-1/attachments",
                "/api/aiden/v1/chats/chat-1/attachments",
                "/api/aiden/v1/chats/chat-1/attachments",
            ])
        for raw in seen.prefix(2) {
            XCTAssertEqual(raw.contentType, "image/png")
            XCTAssertEqual(raw.name, "Caf%C3%A9%20photo.png")
            XCTAssertEqual(raw.name?.removingPercentEncoding, "Café photo.png")
            XCTAssertEqual(raw.body, imageData)
        }
        XCTAssertEqual(seen[2].contentType, "application/json")
        XCTAssertNil(seen[2].name)
        let envelope = try XCTUnwrap(JSONSerialization.jsonObject(with: seen[2].body) as? [String: Any])
        XCTAssertEqual(envelope["data"] as? String, imageData.base64EncodedString())
        XCTAssertEqual(envelope["kind"] as? String, "image")
        XCTAssertEqual(seen[3].contentType, "application/json")
        XCTAssertNil(seen[3].name)
    }

    /// A picture the raw route would refuse (a GIF, or over 8 MiB) keeps the
    /// JSON envelope, so the Mac answers it as it always has.
    func testRawPictureUploadLeavesOutWhatTheRouteRefuses() {
        let png = Data([0x89, 0x50, 0x4e, 0x47])
        XCTAssertNotNil(AidenRawAttachmentUpload(.image(name: "a.png", mimeType: "image/png", data: png)))
        XCTAssertNotNil(AidenRawAttachmentUpload(.image(name: "a.jpg", mimeType: "image/jpeg", data: png)))
        XCTAssertNil(AidenRawAttachmentUpload(.image(name: "a.gif", mimeType: "image/gif", data: png)))
        XCTAssertNil(AidenRawAttachmentUpload(.image(name: "a.png", mimeType: "image/png", data: Data())))
        XCTAssertNil(
            AidenRawAttachmentUpload(
                .image(
                    name: "big.png",
                    mimeType: "image/png",
                    data: Data(count: AidenRawAttachmentUpload.maxBytes + 1)
                )))
        XCTAssertNil(AidenRawAttachmentUpload(.text(name: "a.txt", mimeType: "text/plain", text: "a")))
        XCTAssertNil(
            AidenRawAttachmentUpload(
                .image(
                    name: String(repeating: "é", count: 400),
                    mimeType: "image/png",
                    data: png
                )), "a name longer than 2,048 encoded characters")
    }

    /// The shared revision 50 fixture: the iPhone spells a name exactly as the
    /// Mac and Android do, and sends the fixture's bytes as they are.
    func testRawPictureUploadMatchesTheSharedFixture() throws {
        let request = try XCTUnwrap(
            JSONSerialization.jsonObject(with: botFixtureData(at: ["rawUploads", "request"])) as? [String: Any]
        )
        let name = try XCTUnwrap(request["name"] as? String)
        let contentType = try XCTUnwrap(request["contentType"] as? String)
        let body = try XCTUnwrap(Data(base64Encoded: try XCTUnwrap(request["bodyBase64"] as? String)))
        let raw = try XCTUnwrap(AidenRawAttachmentUpload(.image(name: name, mimeType: contentType, data: body)))
        XCTAssertEqual(raw.encodedName, request["encodedName"] as? String)
        XCTAssertEqual(raw.mimeType, contentType)
        XCTAssertEqual(raw.data.count, request["contentLength"] as? Int)
        XCTAssertEqual(AidenRawAttachmentUpload.nameHeader, request["nameHeader"] as? String)
        // Only RFC 3986 unreserved characters stay as they are, as on the Mac.
        let quoted = try XCTUnwrap(
            AidenRawAttachmentUpload(.image(name: "it's (1)*!.png", mimeType: "image/png", data: body)))
        XCTAssertEqual(quoted.encodedName, "it%27s%20%281%29%2A%21.png")
    }

    /// The upload delegate reports the share of the body sent, and nothing
    /// while the size is unknown.
    func testUploadProgressDelegateReportsTheShareOfTheBodySent() {
        final class Heard: @unchecked Sendable {
            let lock = NSLock()
            var values: [Double] = []
        }
        let heard = Heard()
        let delegate = AidenUploadProgressDelegate { fraction in
            heard.lock.lock()
            heard.values.append(fraction)
            heard.lock.unlock()
        }
        let session = URLSession(configuration: .ephemeral)
        defer { session.invalidateAndCancel() }
        let task = session.dataTask(with: URL(string: "https://aiden.test/")!)
        delegate.urlSession(session, task: task, didSendBodyData: 64, totalBytesSent: 64, totalBytesExpectedToSend: 256)
        delegate.urlSession(
            session, task: task, didSendBodyData: 192, totalBytesSent: 256, totalBytesExpectedToSend: 256)
        delegate.urlSession(
            session, task: task, didSendBodyData: 10, totalBytesSent: 10,
            totalBytesExpectedToSend: NSURLSessionTransferSizeUnknown)
        XCTAssertEqual(heard.values, [0.25, 1])
    }

    /// The bar covers the whole batch and moves only forward, a whole percent at a time.
    func testUploadProgressCoversTheBatch() throws {
        let start = AidenUploadProgress(index: 1, count: 4, fraction: 0)
        XCTAssertEqual(start.percent, 25)
        XCTAssertEqual(start.title, "Sending 2 of 4")
        XCTAssertNil(start.advanced(to: 0.02), "half a percent of the batch does not redraw")
        let half = try XCTUnwrap(start.advanced(to: 0.5))
        XCTAssertEqual(half.percent, 37)
        XCTAssertNil(half.advanced(to: 0.4), "a late report never moves the bar back")
        XCTAssertEqual(try XCTUnwrap(half.advanced(to: 1)).percent, 50)
        XCTAssertEqual(AidenUploadProgress(index: 0, count: 1, fraction: 0).title, "Sending")
        XCTAssertEqual(AidenUploadProgress(index: 0, count: 1, fraction: 3).overall, 1)
    }

    func testAttachmentContentUsesAuthenticatedBoundedRawImageRoute() async throws {
        let client = makeClient()
        let attachmentID = "att_\(String(repeating: "I", count: 43))"
        let imageData = UIGraphicsImageRenderer(size: CGSize(width: 8, height: 8)).pngData { context in
            UIColor.systemPurple.setFill()
            context.fill(CGRect(x: 0, y: 0, width: 8, height: 8))
        }
        AidenRemoteMockURLProtocol.handler = { request in
            XCTAssertEqual(request.httpMethod, "GET")
            XCTAssertEqual(
                request.url?.path,
                "/api/aiden/v1/chats/chat-1/attachments/\(attachmentID)/content"
            )
            XCTAssertEqual(request.value(forHTTPHeaderField: "Authorization"), "Bearer device-credential")
            XCTAssertEqual(request.value(forHTTPHeaderField: "Accept"), "image/jpeg, image/png")
            return (
                HTTPURLResponse(
                    url: request.url!,
                    statusCode: 200,
                    httpVersion: nil,
                    headerFields: ["Content-Type": "image/png", "Content-Length": "\(imageData.count)"]
                )!,
                imageData
            )
        }

        let content = try await client.attachmentContent(chatId: "chat-1", attachmentId: attachmentID)
        XCTAssertEqual(content.mimeType, "image/png")
        XCTAssertEqual(content.data, imageData)
    }

    func testAttachmentContentRejectsNonImageResponses() async {
        let client = makeClient()
        AidenRemoteMockURLProtocol.handler = { request in
            Self.response(for: request, status: 200, json: "{}")
        }

        do {
            _ = try await client.attachmentContent(chatId: "chat-1", attachmentId: "attachment-1")
            XCTFail("Expected a non-image content type to fail closed.")
        } catch {
            XCTAssertTrue(error is AidenRemoteClientError)
        }
    }

    func testVisualDocumentRequestsThePhonesAppearanceAndReturnsTheHTML() async throws {
        let client = makeClient()
        let html = "<!doctype html><meta charset=\"utf-8\"><title>Revenue</title><p>Q3 € 1.2M</p>"
        AidenRemoteMockURLProtocol.handler = { request in
            XCTAssertEqual(request.httpMethod, "GET")
            XCTAssertEqual(request.url?.path, "/api/aiden/v1/chats/chat-1/visuals/visual_chart:01/document")
            let query = URLComponents(url: request.url!, resolvingAgainstBaseURL: false)?.queryItems
            XCTAssertEqual(
                query,
                [
                    URLQueryItem(name: "scheme", value: "dark"),
                    URLQueryItem(name: "theme", value: "dusk"),
                ])
            XCTAssertEqual(request.value(forHTTPHeaderField: "Authorization"), "Bearer device-credential")
            XCTAssertEqual(request.value(forHTTPHeaderField: "Aiden-Protocol-Version"), "1")
            XCTAssertEqual(request.value(forHTTPHeaderField: "Accept"), "text/html")
            XCTAssertNil(request.httpBody)
            return (
                HTTPURLResponse(
                    url: request.url!,
                    statusCode: 200,
                    httpVersion: nil,
                    headerFields: [
                        "Content-Type": "text/html; charset=utf-8",
                        "Cache-Control": "no-store",
                        "ETag": "\"visual-etag\"",
                    ]
                )!,
                Data(html.utf8)
            )
        }

        let document = try await client.visualDocument(
            chatId: "chat-1",
            visualId: "visual_chart:01",
            scheme: "dark",
            theme: "dusk"
        )
        XCTAssertEqual(document, html)
    }

    func testVisualDocumentMapsErrorsAndRejectsWhatIsNotADocument() async throws {
        let client = makeClient()
        AidenRemoteMockURLProtocol.handler = { request in
            Self.response(
                for: request,
                status: 404,
                json:
                    #"{"error":{"code":"not_found","message":"Visual not found.","requestId":"request-1","retryable":false}}"#
            )
        }
        do {
            _ = try await client.visualDocument(chatId: "chat-1", visualId: "visual-1", scheme: "light", theme: "aiden")
            XCTFail("A missing visual must fail.")
        } catch let AidenRemoteClientError.server(statusCode, body) {
            XCTAssertEqual(statusCode, 404)
            XCTAssertEqual(body.code.rawValue, "not_found")
        }

        // A 200 that is not HTML, or not UTF-8, is a contract violation.
        let wrongBodies: [(String, Data)] = [
            ("application/json", Data("{}".utf8)),
            ("text/html; charset=utf-8", Data([0xff, 0xfe, 0xfd])),
            ("text/html; charset=utf-8", Data()),
        ]
        for (contentType, body) in wrongBodies {
            AidenRemoteMockURLProtocol.handler = { request in
                (
                    HTTPURLResponse(
                        url: request.url!, statusCode: 200, httpVersion: nil,
                        headerFields: ["Content-Type": contentType])!,
                    body
                )
            }
            do {
                _ = try await client.visualDocument(
                    chatId: "chat-1", visualId: "visual-1", scheme: "light", theme: "aiden")
                XCTFail("Expected \(contentType) with \(body.count) bytes to fail closed.")
            } catch {
                XCTAssertTrue(error is AidenRemoteClientError, "\(error)")
            }
        }

        // A document over 12 MiB is refused before it is read.
        AidenRemoteMockURLProtocol.handler = { request in
            (
                HTTPURLResponse(
                    url: request.url!,
                    statusCode: 200,
                    httpVersion: nil,
                    headerFields: [
                        "Content-Type": "text/html; charset=utf-8",
                        "Content-Length": "\(AidenRemoteProtocol.maxVisualDocumentBytes + 1)",
                    ]
                )!,
                Data("<p>".utf8)
            )
        }
        do {
            _ = try await client.visualDocument(chatId: "chat-1", visualId: "visual-1", scheme: "light", theme: "aiden")
            XCTFail("An oversized document must be refused.")
        } catch {
            XCTAssertEqual(error as? AidenRemoteContractError, .payloadTooLarge)
        }
    }

    func testVisualDocumentRefusesUnsafeInputsWithoutCallingTheMac() async {
        let client = makeClient()
        AidenRemoteMockURLProtocol.handler = { request in
            XCTFail("No request may leave for \(request.url?.absoluteString ?? "")")
            return Self.response(for: request, status: 500, json: "{}")
        }
        let unsafe: [(chatId: String, visualId: String, scheme: String, theme: String)] = [
            ("chat-1", "../attachments", "light", "aiden"),
            ("chat-1", "visual 1", "light", "aiden"),
            ("chat-1", String(repeating: "v", count: 257), "light", "aiden"),
            ("chat/1", "visual-1", "light", "aiden"),
            ("", "visual-1", "light", "aiden"),
            ("chat-1", "visual-1", "sepia", "aiden"),
            ("chat-1", "visual-1", "Dark", "aiden"),
            ("chat-1", "visual-1", "light", "Dusk"),
            ("chat-1", "visual-1", "light", "1dusk"),
            ("chat-1", "visual-1", "light", ""),
            ("chat-1", "visual-1", "light", String(repeating: "a", count: 33)),
            ("chat-1", "visual-1", "light", "dusk&scheme=dark"),
        ]
        for input in unsafe {
            do {
                _ = try await client.visualDocument(
                    chatId: input.chatId,
                    visualId: input.visualId,
                    scheme: input.scheme,
                    theme: input.theme
                )
                XCTFail("Expected \(input) to be refused.")
            } catch {
                XCTAssertTrue(error is AidenRemoteClientError, "\(error)")
            }
        }
    }

    func testForeignRunControlUsesRunScopedRoutesBodiesAndIdempotencyKeys() async throws {
        let client = makeClient()
        var requests: [(method: String?, path: String?, key: String?, body: [String: Any])] = []
        AidenRemoteMockURLProtocol.handler = { request in
            let body = (try? Self.jsonBody(request)) ?? [:]
            requests.append(
                (request.httpMethod, request.url?.path, request.value(forHTTPHeaderField: "Idempotency-Key"), body))
            switch request.url?.path {
            case "/api/aiden/v1/runs/run-1/cancel":
                return Self.response(
                    for: request, status: 202,
                    json: #"{"runId":"run-1","chatId":"chat-1","state":"running","cancelRequested":true}"#)
            case "/api/aiden/v1/runs/run-1/approvals/approval-1/respond":
                let decision = body["decision"] as? String ?? "deny"
                let scope = (body["scope"] as? String).map { ",\"scope\":\"\($0)\"" } ?? ""
                return Self.response(
                    for: request, status: 200,
                    json:
                        "{\"runId\":\"run-1\",\"approvalId\":\"approval-1\",\"decision\":\"\(decision)\"\(scope),\"resolvedAt\":\"2026-10-05T10:00:00.000Z\"}"
                )
            case "/api/aiden/v1/runs/run-1/questions/prompt-1/respond":
                return Self.response(
                    for: request, status: 200,
                    json:
                        #"{"runId":"run-1","promptId":"prompt-1","outcome":"answered","resolvedAt":"2026-10-05T10:00:00.000Z"}"#
                )
            default:
                return Self.response(
                    for: request, status: 409,
                    json:
                        #"{"error":{"code":"approval_resolved","message":"Another controller already resolved this approval.","requestId":"r1","retryable":false,"details":{"decision":"allow","resolvedAt":"2026-10-05T10:00:00.000Z"}}}"#
                )
            }
        }

        let cancelKey = UUID()
        let cancelled = try await client.cancelRun(id: "run-1", idempotencyKey: cancelKey)
        XCTAssertTrue(cancelled.cancelRequested)
        let allowed = try await client.respondToRunApproval(
            runId: "run-1", approvalId: "approval-1", decision: .allow, scope: .chat)
        XCTAssertEqual(allowed.scope, .chat)
        let denied = try await client.respondToRunApproval(
            runId: "run-1", approvalId: "approval-1", decision: .deny, scope: .always)
        XCTAssertEqual(denied.decision, .deny)
        let answered = try await client.respondToRunQuestion(
            runId: "run-1", promptId: "prompt-1",
            request: AidenQuestionRespondRequest(cancelled: true, answers: []),
            idempotencyKey: UUID()
        )
        XCTAssertEqual(answered.outcome, "answered")

        XCTAssertEqual(requests.map(\.method), ["POST", "POST", "POST", "POST"])
        XCTAssertEqual(requests[0].key, cancelKey.uuidString.lowercased())
        XCTAssertTrue(requests[0].body.isEmpty)
        XCTAssertTrue(
            requests.allSatisfy { $0.key.map { UUID(uuidString: $0) != nil && $0 == $0.lowercased() } ?? false })
        XCTAssertEqual(requests[1].body["scope"] as? String, "chat")
        // A deny never carries a remembered scope.
        XCTAssertEqual(Set(requests[2].body.keys), ["decision"])

        do {
            _ = try await client.respondToRunApproval(runId: "run-1", approvalId: "approval-2", decision: .allow)
            XCTFail("A loser must surface the first-responder conflict.")
        } catch {
            let loser = try XCTUnwrap(AidenForeignRunResolution.loser(from: error))
            XCTAssertEqual(loser.notice, "Answered on your computer: allowed")
        }
    }

    func testBothRunFeedsRequestCheckpointWithoutChangingTheirCursorOrIdentity() async throws {
        let fixtureURL = try XCTUnwrap(Bundle(for: Self.self).url(forResource: "contract", withExtension: "json"))
        let root = try XCTUnwrap(JSONSerialization.jsonObject(with: Data(contentsOf: fixtureURL)) as? [String: Any])
        let wire = try JSONSerialization.data(withJSONObject: XCTUnwrap(root["runCheckpoint"]))
        for knownRun in [false, true] {
            AidenRemoteMockURLProtocol.handler = { request in
                XCTAssertEqual(request.value(forHTTPHeaderField: "Aiden-Run-Checkpoint"), "1")
                XCTAssertEqual(
                    request.url?.path,
                    knownRun ? "/api/aiden/v1/runs/run-1/events" : "/api/aiden/v1/chats/chat-1/runs/current/events")
                XCTAssertEqual(request.value(forHTTPHeaderField: "Last-Event-ID"), knownRun ? "89" : nil)
                let response = HTTPURLResponse(
                    url: try XCTUnwrap(request.url), statusCode: 200, httpVersion: nil,
                    headerFields: ["Content-Type": "text/event-stream"])!
                return (response, Data("id: 90\nevent: snapshot\ndata: ".utf8) + wire + Data("\n\n".utf8))
            }
            let client = makeClient()
            let stream =
                knownRun ? client.runEvents(runId: "run-1", after: 89) : client.currentRunEvents(chatId: "chat-1")
            var events: [AidenRemoteRunEvent] = []
            for try await event in stream { events.append(event) }
            XCTAssertEqual(events.map(\.runId), ["run-1"])
            guard case .snapshot(let snapshot) = events.first?.kind else {
                return XCTFail("Expected the bounded checkpoint")
            }
            XCTAssertEqual(snapshot.replyText, "Checked the build.")
        }
    }

    func testCurrentRunStreamAttachesToOneExternallyStartedRun() async throws {
        let client = makeClient()
        func frame(_ run: String, _ sequence: Int, _ type: String, _ payload: String) -> String {
            "id: \(sequence)\nevent: \(type)\ndata: {\"protocolVersion\":1,\"streamId\":\"\(run)\",\"sequence\":\(sequence),\"timestamp\":\"2026-10-05T10:00:0\(sequence)Z\",\"type\":\"\(type)\",\"terminal\":false,\"payload\":\(payload)}\n\n"
        }
        let started = frame("run-mac", 1, "run.started", #"{"runId":"run-mac","chatId":"chat-1","origin":"scheduler"}"#)
        let text = frame("run-mac", 2, "text_delta", #"{"text":"From the Mac"}"#)
        var serveForeignFrame = false
        AidenRemoteMockURLProtocol.handler = { request in
            XCTAssertEqual(request.httpMethod, "GET")
            XCTAssertEqual(request.url?.path, "/api/aiden/v1/chats/chat-1/runs/current/events")
            let tail = serveForeignFrame ? frame("run-other", 3, "text_delta", #"{"text":"x"}"#) : ""
            let response = HTTPURLResponse(
                url: try XCTUnwrap(request.url), statusCode: 200,
                httpVersion: nil, headerFields: ["Content-Type": "text/event-stream"]
            )!
            return (response, Data((started + text + tail).utf8))
        }

        var events: [AidenRemoteRunEvent] = []
        for try await event in client.currentRunEvents(chatId: "chat-1") { events.append(event) }
        XCTAssertEqual(events.map(\.runId), ["run-mac", "run-mac"])
        XCTAssertEqual(events.first?.kind, .started(chatId: "chat-1", origin: "scheduler"))

        // A frame naming another run cannot slip into the attached run's feed.
        serveForeignFrame = true
        var received = 0
        do {
            for try await _ in client.currentRunEvents(chatId: "chat-1") { received += 1 }
            XCTFail("A second run identity must end the stream.")
        } catch {
            guard case .invalidResponse? = error as? AidenRemoteClientError else {
                return XCTFail("Expected invalidResponse, got \(error)")
            }
        }
        XCTAssertEqual(received, 2)
    }

    func testStreamEOFDiscardsUnterminatedFramesAndReplaysFromLastCompleteEvent() async throws {
        let client = makeClient()
        let first =
            #"{"protocolVersion":1,"streamId":"stream-1","sequence":1,"timestamp":"2026-09-19T12:00:00Z","type":"text_delta","terminal":false,"payload":{"text":"Hello"}}"#
        let second =
            #"{"protocolVersion":1,"streamId":"stream-1","sequence":2,"timestamp":"2026-09-19T12:00:01Z","type":"text_delta","terminal":false,"payload":{"text":" world"}}"#
        let terminal =
            #"{"protocolVersion":1,"streamId":"stream-1","sequence":2,"timestamp":"2026-09-19T12:00:01Z","type":"done","terminal":true,"payload":{"messageId":"message-1"}}"#

        XCTAssertTrue(try AidenRemoteJSONDecoder.decodeSSEEvent(from: Data(terminal.utf8)).terminal)

        // Include complete JSON without a frame terminator, partial JSON, a
        // header-only tail, and a UTF-8 scalar interrupted at the byte boundary.
        for newline in ["\n", "\r\n"] {
            let complete = "id: 1\(newline)data: \(first)\(newline)\(newline)"
            let tails = [
                Data("id: 2\(newline)data: \(second)".utf8),
                Data("id: 2\(newline)data: \(second)\(newline)".utf8),
                Data("id: 2\(newline)data: \(terminal)\(newline)".utf8),
                Data("id: 2\(newline)data: {\"protocolVersion\":1".utf8),
                Data("id: 2\(newline)".utf8),
                Data("id: 2\(newline)data: ".utf8) + Data([0xF0, 0x9F]),
            ]
            for tail in tails {
                AidenRemoteMockURLProtocol.handler = { request in
                    XCTAssertEqual(request.httpMethod, "GET")
                    XCTAssertEqual(request.url?.path, "/api/aiden/v1/streams/stream-1/events")
                    let after = request.value(forHTTPHeaderField: "Last-Event-ID")
                    let body: Data
                    if after == "1" {
                        let query = URLComponents(url: try XCTUnwrap(request.url), resolvingAgainstBaseURL: false)?
                            .queryItems
                        XCTAssertEqual(query, [URLQueryItem(name: "after", value: "1")])
                        body = Data("id: 2\(newline)data: \(second)\(newline)\(newline)".utf8)
                    } else {
                        XCTAssertNil(after)
                        body = Data(complete.utf8) + tail
                    }
                    let response = HTTPURLResponse(
                        url: try XCTUnwrap(request.url), statusCode: 200,
                        httpVersion: nil, headerFields: ["Content-Type": "text/event-stream"]
                    )!
                    return (response, body)
                }

                var events: [AidenRemoteStreamEvent] = []
                for try await event in client.streamEvents(id: "stream-1", after: 0) {
                    events.append(event)
                }
                XCTAssertEqual(events.map(\.sequence), [1], "EOF must not acknowledge an incomplete frame.")
                XCTAssertEqual(events.map { $0.payload?.text }, ["Hello"])
                XCTAssertFalse(events.contains { $0.terminal })

                let cursor = try XCTUnwrap(events.last?.sequence)
                for try await event in client.streamEvents(id: "stream-1", after: cursor) {
                    events.append(event)
                }
                XCTAssertEqual(events.map(\.sequence), [1, 2])
                XCTAssertEqual(events.compactMap { $0.payload?.text }.joined(), "Hello world")
            }
        }
    }

    func testStreamCompleteTerminalFrameStillDispatchesAtEOF() async throws {
        let client = makeClient()
        let terminal =
            #"{"protocolVersion":1,"streamId":"stream-1","sequence":1,"timestamp":"2026-09-19T12:00:01Z","type":"done","terminal":true,"payload":{"messageId":"message-1"}}"#
        for newline in ["\n", "\r\n"] {
            AidenRemoteMockURLProtocol.handler = { request in
                let response = HTTPURLResponse(
                    url: try XCTUnwrap(request.url), statusCode: 200,
                    httpVersion: nil, headerFields: ["Content-Type": "text/event-stream"]
                )!
                return (response, Data("id: 1\(newline)data: \(terminal)\(newline)\(newline)".utf8))
            }
            var events: [AidenRemoteStreamEvent] = []
            for try await event in client.streamEvents(id: "stream-1", after: 0) {
                events.append(event)
            }
            XCTAssertEqual(events.map(\.sequence), [1])
            XCTAssertEqual(events.first?.type, .done)
            XCTAssertEqual(events.first?.terminal, true)
            XCTAssertEqual(events.first?.payload?.messageId, "message-1")
        }
    }

    func testProgressClientUsesNegotiatedRoutesAndChatScopedDirectSnapshotEvents() async throws {
        let client = makeClient()
        let taskData = try botFixtureData(at: ["taskProgress"])
        let rosterData = try botFixtureData(at: ["agentRoster"])
        let progressEvents = try XCTUnwrap(
            JSONSerialization.jsonObject(
                with: botFixtureData(at: ["chatProgressEvents"])
            ) as? [[String: Any]]
        )
        let firstEventData = try JSONSerialization.data(withJSONObject: try XCTUnwrap(progressEvents.first))
        let firstEventJSON = String(decoding: firstEventData, as: UTF8.self)
        var requests: [String] = []

        AidenRemoteMockURLProtocol.handler = { request in
            let path = request.url?.path ?? ""
            requests.append("\(request.httpMethod ?? "?") \(path)")
            switch (request.httpMethod, path) {
            case ("POST", "/api/aiden/v1/device/capabilities"):
                let body = try Self.jsonBody(request)
                XCTAssertEqual(Set(try XCTUnwrap(body["accepts"] as? [String])), Set(["tasks:read", "agents:read"]))
                return Self.response(
                    for: request,
                    status: 200,
                    json: "{\"capabilities\":[\"server:read\",\"tasks:read\",\"agents:read\"]}"
                )
            case ("GET", "/api/aiden/v1/chats/chat_fixture_01/tasks"):
                XCTAssertNil(URLComponents(url: try XCTUnwrap(request.url), resolvingAgainstBaseURL: false)?.query)
                return Self.response(for: request, status: 200, data: taskData)
            case ("GET", "/api/aiden/v1/chats/chat_fixture_01/agents"):
                let query =
                    URLComponents(url: try XCTUnwrap(request.url), resolvingAgainstBaseURL: false)?.queryItems ?? []
                XCTAssertEqual(query, [URLQueryItem(name: "turnId", value: "turn_fixture_01")])
                return Self.response(for: request, status: 200, data: rosterData)
            case ("GET", "/api/aiden/v1/chats/chat_fixture_01/progress/events"):
                XCTAssertNil(URLComponents(url: try XCTUnwrap(request.url), resolvingAgainstBaseURL: false)?.query)
                XCTAssertNil(request.value(forHTTPHeaderField: "Last-Event-ID"))
                let response = HTTPURLResponse(
                    url: try XCTUnwrap(request.url),
                    statusCode: 200,
                    httpVersion: nil,
                    headerFields: ["Content-Type": "text/event-stream"]
                )!
                return (response, Data("id: 1\nevent: task_update\ndata: \(firstEventJSON)\n\n".utf8))
            default:
                XCTFail("Unexpected progress request: \(request.httpMethod ?? "nil") \(path)")
                return Self.response(for: request, status: 500, json: "{}")
            }
        }

        let capabilities = try await client.updateDeviceCapabilities(
            accepts: [.tasksRead, .agentsRead]
        )
        XCTAssertEqual(capabilities, [.serverRead, .tasksRead, .agentsRead])
        let taskProgress = try await client.taskProgress(chatId: "chat_fixture_01")
        XCTAssertEqual(taskProgress.tasks.count, 3)
        let roster = try await client.agentRoster(
            chatId: "chat_fixture_01",
            turnId: "turn_fixture_01"
        )
        XCTAssertEqual(roster.turnId, "turn_fixture_01")

        var events: [AidenRemoteStreamEvent] = []
        for try await event in client.progressEvents(chatId: "chat_fixture_01", after: 0) {
            events.append(event)
        }
        XCTAssertEqual(events.count, 1)
        XCTAssertEqual(events.first?.streamId, "chat_fixture_01")
        XCTAssertEqual(events.first?.type, .taskUpdate)
        XCTAssertEqual(events.first?.taskProgress?.chatId, "chat_fixture_01")
        XCTAssertNil(events.first?.agentRoster)
        XCTAssertEqual(
            requests,
            [
                "POST /api/aiden/v1/device/capabilities",
                "GET /api/aiden/v1/chats/chat_fixture_01/tasks",
                "GET /api/aiden/v1/chats/chat_fixture_01/agents",
                "GET /api/aiden/v1/chats/chat_fixture_01/progress/events",
            ]
        )
    }

    func testAgentInterruptPostsToTheAgentRouteAndReturnsTheStoppedRoster() async throws {
        let client = makeClient()
        let responseData = try botFixtureData(at: ["agentInterrupt", "response"])
        var requests: [String] = []

        AidenRemoteMockURLProtocol.handler = { request in
            let path = request.url?.path ?? ""
            requests.append("\(request.httpMethod ?? "?") \(path)")
            XCTAssertNil(URLComponents(url: try XCTUnwrap(request.url), resolvingAgainstBaseURL: false)?.query)
            XCTAssertNil(request.value(forHTTPHeaderField: "Idempotency-Key"))
            return Self.response(for: request, status: 200, data: responseData)
        }

        let roster = try await client.interruptAgent(
            chatId: "chat_fixture_01",
            agentId: "agent_fixture_01"
        )
        XCTAssertEqual(roster.agents.first { $0.agentId == "agent_fixture_01" }?.state, .stopped)
        XCTAssertEqual(
            requests,
            ["POST /api/aiden/v1/chats/chat_fixture_01/agents/agent_fixture_01/interrupt"]
        )

        await assertInvalidResponse {
            try await client.interruptAgent(chatId: "chat_fixture_01", agentId: "agent/../escape")
        }
        await assertInvalidResponse {
            try await client.interruptAgent(chatId: "chat_other", agentId: "agent_fixture_01")
        }
        XCTAssertEqual(requests.count, 2, "Only the mismatched-chat call reaches the network")
    }

    func testChatControlsUseScopedPathsAndVerifyReceiptIdentity() async throws {
        let client = makeClient()
        let snapshot = try botFixtureData(at: ["appControls", "snapshot"])
        let receipt = try botFixtureData(at: ["appControls", "receipt"])
        var requests: [String] = []
        AidenRemoteMockURLProtocol.handler = { request in
            requests.append("\(request.httpMethod ?? "?") \(request.url?.path ?? "")")
            if request.httpMethod == "POST" {
                let body = try Self.jsonBody(request)
                XCTAssertEqual(body["control"] as? String, "memory.enabled")
                XCTAssertEqual(body["value"] as? Bool, false)
                XCTAssertEqual(body["operationId"] as? String, "operation_fixture_01")
            }
            return Self.response(for: request, status: 200, data: request.httpMethod == "POST" ? receipt : snapshot)
        }
        let loaded = try await client.appControls(chatId: "chat_fixture_01", panelId: "panel_fixture_01")
        XCTAssertEqual(loaded.rows.count, 1)
        let operation = AidenAppControlOperation(
            control: "memory.enabled", value: .boolean(false), expectedRevision: "revision_fixture_01",
            operationId: "operation_fixture_01")
        let value = try await client.applyAppControl(
            chatId: "chat_fixture_01", panelId: "panel_fixture_01", operation: operation)
        XCTAssertEqual(value.status, "applied")
        XCTAssertEqual(
            requests,
            [
                "GET /api/aiden/v1/chats/chat_fixture_01/controls/panel_fixture_01",
                "POST /api/aiden/v1/chats/chat_fixture_01/controls/panel_fixture_01",
            ])
    }

    func testSkillCatalogEndpointAndProgressVocabularyNegotiation() async throws {
        let client = makeClient()
        let skillsData = try botFixtureData(at: ["chatSkills"])
        var requests: [String] = []

        AidenRemoteMockURLProtocol.handler = { request in
            let path = request.url?.path ?? ""
            requests.append("\(request.httpMethod ?? "?") \(path)")
            switch (request.httpMethod, path) {
            case ("POST", "/api/aiden/v1/device/capabilities"):
                let body = try Self.jsonBody(request)
                XCTAssertEqual(
                    Set(try XCTUnwrap(body["accepts"] as? [String])),
                    Set(["tasks:read", "agents:read", "questions:respond", "skills:invoke"])
                )
                return Self.response(
                    for: request,
                    status: 200,
                    json:
                        "{\"capabilities\":[\"server:read\",\"tasks:read\",\"agents:read\",\"questions:respond\",\"skills:invoke\"]}"
                )
            case ("GET", "/api/aiden/v1/chats/chat_fixture_01/skills"):
                XCTAssertNil(URLComponents(url: try XCTUnwrap(request.url), resolvingAgainstBaseURL: false)?.query)
                return Self.response(for: request, status: 200, data: skillsData)
            default:
                XCTFail("Unexpected skills request: \(request.httpMethod ?? "nil") \(path)")
                return Self.response(for: request, status: 500, json: "{}")
            }
        }

        // Regression: the upgrade must accept the whole additive vocabulary;
        // an earlier allowlist rejected questions:respond client-side and the
        // swallowed failure left prompts permanently unnegotiated.
        let capabilities = try await client.updateDeviceCapabilities(
            accepts: [.tasksRead, .agentsRead, .questionsRespond, .skillsInvoke]
        )
        XCTAssertEqual(
            capabilities,
            [.serverRead, .tasksRead, .agentsRead, .questionsRespond, .skillsInvoke]
        )

        let catalog = try await client.chatSkills(chatId: "chat_fixture_01")
        XCTAssertEqual(catalog.skills.count, 3)
        XCTAssertEqual(catalog.skills.first?.name, "review-code")
        XCTAssertEqual(catalog.skills.first?.available, true)
        XCTAssertEqual(catalog.skills[1].available, false)
        XCTAssertEqual(catalog.skills.last?.name, "triage")
        XCTAssertEqual(catalog.skills.last?.description, "")
        XCTAssertEqual(catalog.skills.last?.available, true)
        XCTAssertEqual(
            requests,
            [
                "POST /api/aiden/v1/device/capabilities",
                "GET /api/aiden/v1/chats/chat_fixture_01/skills",
            ]
        )
    }

    func testSkillCatalogDecodingRejectsUnsafeEntries() throws {
        let oversized = String(repeating: "x", count: 65)
        let malformed: [String] = [
            // Missing description.
            #"{"skills":[{"invocationId":"sk1_\#(String(repeating: "a", count: 43))","name":"a","source":"workspace","available":true}]}"#,
            // Unavailable entries must carry a reason.
            #"{"skills":[{"invocationId":"sk1_\#(String(repeating: "a", count: 43))","name":"a","description":"d","source":"workspace","available":false}]}"#,
            // Duplicate leases are ambiguous.
            #"{"skills":[{"invocationId":"sk1_\#(String(repeating: "a", count: 43))","name":"a","description":"d","source":"workspace","available":true},{"invocationId":"sk1_\#(String(repeating: "a", count: 43))","name":"b","description":"d","source":"global","available":true}]}"#,
            // Registry internals are never part of the wire projection.
            #"{"skills":[{"invocationId":"sk1_\#(String(repeating: "a", count: 43))","name":"a","description":"d","source":"workspace","available":true,"skillPath":"/Users/x/.aiden/skills/a"}]}"#,
            // Oversized lease.
            #"{"skills":[{"invocationId":"\#(oversized)","name":"a","description":"d","source":"workspace","available":true}]}"#,
        ]
        for json in malformed {
            XCTAssertThrowsError(
                try AidenRemoteJSONDecoder.decode(
                    AidenRemoteSkillCatalog.self,
                    from: Data(json.utf8)
                ),
                json
            )
        }
    }

    func testTranscriptAndProgressStreamsRejectCrossChannelEventTypes() async throws {
        let client = makeClient()
        let progressEvents = try XCTUnwrap(
            JSONSerialization.jsonObject(
                with: botFixtureData(at: ["chatProgressEvents"])
            ) as? [[String: Any]]
        )
        let taskEventData = try JSONSerialization.data(
            withJSONObject: try XCTUnwrap(progressEvents.first)
        )
        let taskJSON = String(
            decoding: taskEventData,
            as: UTF8.self
        )
        let heartbeatJSON =
            #"{"protocolVersion":1,"streamId":"chat_fixture_01","sequence":1,"timestamp":"2026-09-14T12:00:00Z","type":"heartbeat","terminal":false,"payload":{}}"#

        AidenRemoteMockURLProtocol.handler = { request in
            let path = request.url?.path ?? ""
            let body: String
            switch path {
            case "/api/aiden/v1/streams/stream_fixture_01/events":
                body = "id: 1\nevent: task_update\ndata: \(taskJSON)\n\n"
            case "/api/aiden/v1/chats/chat_fixture_01/progress/events":
                body = "id: 1\nevent: heartbeat\ndata: \(heartbeatJSON)\n\n"
            default:
                XCTFail("Unexpected stream path: \(path)")
                return Self.response(for: request, status: 404, json: "{}")
            }
            let response = HTTPURLResponse(
                url: try XCTUnwrap(request.url),
                statusCode: 200,
                httpVersion: nil,
                headerFields: ["Content-Type": "text/event-stream"]
            )!
            return (response, Data(body.utf8))
        }

        await assertInvalidResponse {
            var events: [AidenRemoteStreamEvent] = []
            for try await event in client.streamEvents(id: "stream_fixture_01", after: 0) {
                events.append(event)
            }
            return events
        }
        await assertInvalidResponse {
            var events: [AidenRemoteStreamEvent] = []
            for try await event in client.progressEvents(chatId: "chat_fixture_01", after: 0) {
                events.append(event)
            }
            return events
        }
    }

    func testProgressEventsRejectPayloadsBoundToAnotherChat() async throws {
        let client = makeClient()
        // The event's stream identity is the chat ID; a payload carrying a
        // different chatId must fail closed even though the channel matches.
        let mismatchedJSON =
            #"{"protocolVersion":1,"streamId":"chat_fixture_01","sequence":1,"timestamp":"2026-09-14T12:00:00Z","type":"task_update","terminal":false,"payload":{"version":1,"chatId":"chat_other","availability":"ready","epoch":"epoch_fixture_01","revision":1,"updatedAt":"2026-09-14T12:00:00Z","tasks":[]}}"#
        let mismatchedRosterJSON =
            #"{"protocolVersion":1,"streamId":"chat_fixture_01","sequence":1,"timestamp":"2026-09-14T12:00:00Z","type":"agents_update","terminal":false,"payload":{"version":1,"chatId":"chat_other","availability":"ready","epoch":"epoch_fixture_01","revision":1,"updatedAt":"2026-09-14T12:00:00Z","agents":[]}}"#

        for (sseType, eventJSON) in [("task_update", mismatchedJSON), ("agents_update", mismatchedRosterJSON)] {
            AidenRemoteMockURLProtocol.handler = { request in
                let response = HTTPURLResponse(
                    url: try XCTUnwrap(request.url),
                    statusCode: 200,
                    httpVersion: nil,
                    headerFields: ["Content-Type": "text/event-stream"]
                )!
                return (response, Data("id: 1\nevent: \(sseType)\ndata: \(eventJSON)\n\n".utf8))
            }
            do {
                var events: [AidenRemoteStreamEvent] = []
                for try await event in client.progressEvents(chatId: "chat_fixture_01", after: 0) {
                    events.append(event)
                }
                XCTFail("Expected invalidStreamIdentity for \(sseType).")
            } catch {
                XCTAssertEqual(error as? AidenRemoteContractError, .invalidStreamIdentity)
            }
        }
    }

    func testProgressNegotiationRejectsEmptyAndInvalidRequests() async throws {
        let client = makeClient()
        await assertInvalidResponse {
            try await client.updateDeviceCapabilities(accepts: [])
        }
        await assertInvalidResponse {
            try await client.agentRoster(chatId: "chat_fixture_01", turnId: "not a valid turn id")
        }
    }

    func testPhysicalDevicePairingAndWorkspaceCRUDWhenConfigured() async throws {
        let environment = ProcessInfo.processInfo.environment
        guard let payloadValue = environment["AIDEN_PHASE6_PAIRING_PAYLOAD"] else {
            throw XCTSkip("Set the Phase 6 pairing payload in the physical-device xctestrun file.")
        }
        let payload = try AidenRemoteJSONDecoder.decodePairingPayload(
            from: Data(payloadValue.utf8)
        ).validated()
        let exchange = try await AidenRemoteClient.pair(
            payload: payload,
            deviceName: "Physical iPhone 13 Pro",
            deviceType: .iphone,
            clientVersion: "1.0"
        )
        let installation = AidenInstallation(
            exchange: exchange,
            pairingTrust: payload.trust,
            name: "Physical Aiden Agent"
        )
        let client = try AidenRemoteClient(
            installation: installation,
            credential: exchange.credential
        )

        let server = try await client.server()
        XCTAssertEqual(server.instanceId, exchange.instanceId)
        let expectedConnectionMode =
            environment["AIDEN_PHASE6_EXPECTED_CONNECTION_MODE"]
            .flatMap(AidenConnectionMode.init(rawValue:)) ?? .lan
        XCTAssertEqual(server.connectionMode, expectedConnectionMode)
        let initialWorkspaces = try await client.workspaces()
        XCTAssertEqual(initialWorkspaces, [])

        let folderless = try await client.createWorkspace(.folderless(name: "Phone Context"))
        XCTAssertFalse(folderless.hasFolder)
        XCTAssertEqual(folderless.permission, .ask)
        let updated = try await client.updateWorkspace(
            id: folderless.id,
            revision: folderless.revision,
            patch: AidenWorkspacePatch(name: "Renamed Context", permission: .full)
        )
        XCTAssertEqual(updated.name, "Renamed Context")
        XCTAssertEqual(updated.permission, .full)
        try await client.removeWorkspace(id: updated.id, revision: updated.revision)

        let scratch = try await client.createWorkspace(.scratch)
        XCTAssertTrue(scratch.hasFolder)
        try await client.removeWorkspace(id: scratch.id, revision: scratch.revision)

        let roots = try await client.browserRoots()
        let root = try XCTUnwrap(roots.first)
        let page = try await client.browserChildren(location: root.location)
        let approvedFolder = try XCTUnwrap(page.entries.first)
        XCTAssertEqual(approvedFolder.name, "aiden-agent")
        let selection = try await client.createWorkspaceSelection(location: approvedFolder.location)
        let selected = try await client.createWorkspace(
            .selectedFolder(selection: selection.selection, name: "Selected Project")
        )
        XCTAssertTrue(selected.hasFolder)
        XCTAssertEqual(selected.name, "Selected Project")
        do {
            _ = try await client.createWorkspace(
                .selectedFolder(selection: selection.selection, name: "Replay")
            )
            XCTFail("A selected-folder nonce must be single use.")
        } catch let error as AidenRemoteClientError {
            guard case .server(let statusCode, let body) = error else {
                return XCTFail("Expected a typed server error for selection replay.")
            }
            XCTAssertEqual(statusCode, 409)
            XCTAssertEqual(body.code.rawValue, "handle_invalid")
        }
        try await client.removeWorkspace(id: selected.id, revision: selected.revision)
        let finalWorkspaces = try await client.workspaces()
        XCTAssertEqual(finalWorkspaces, [])
    }

    func testPhysicalDeviceChatStreamingWhenConfigured() async throws {
        let environment = ProcessInfo.processInfo.environment
        guard let payloadValue = environment["AIDEN_PHASE7_PAIRING_PAYLOAD"] else {
            throw XCTSkip("Set the Phase 7 pairing payload in the physical-device xctestrun file.")
        }
        let payload = try AidenRemoteJSONDecoder.decodePairingPayload(from: Data(payloadValue.utf8)).validated()
        let exchange = try await AidenRemoteClient.pair(
            payload: payload,
            deviceName: "Physical iPhone 13 Pro",
            deviceType: .iphone,
            clientVersion: "1.0"
        )
        let client = try AidenRemoteClient(
            installation: AidenInstallation(
                exchange: exchange,
                pairingTrust: payload.trust,
                name: "Physical Aiden Agent"
            ),
            credential: exchange.credential
        )

        print("AIDEN_PHASE7_PHYSICAL checkpoint=workspace")
        let workspace = try await client.createWorkspace(.folderless(name: "Phase 7 Chat"))
        let created = try await client.createChat(workspaceId: workspace.id)
        let renamed = try await client.updateChat(
            id: created.id,
            revision: created.revision,
            title: "Physical Stream Proof"
        )
        print("AIDEN_PHASE7_PHYSICAL checkpoint=models")
        let catalog = try await client.modelCatalog()
        XCTAssertEqual(catalog.defaults["modelId"], "gpt-5.6")

        print("AIDEN_PHASE7_PHYSICAL checkpoint=attachment-upload")
        let attachment = try await client.uploadAttachment(
            chatId: renamed.id,
            upload: .text(
                name: "physical-proof.md",
                mimeType: "text/markdown",
                text: "# Physical attachment"
            )
        )
        XCTAssertTrue(attachment.isValid())
        let discardedAttachment = try await client.uploadAttachment(
            chatId: renamed.id,
            upload: .text(name: "discard.txt", mimeType: "text/plain", text: "discard")
        )
        try await client.removeAttachment(chatId: renamed.id, attachmentId: discardedAttachment.id)

        let turn = try await client.startTurn(
            chatId: renamed.id,
            request: .init(
                text: "Prove reconnect and approval",
                providerId: "openai",
                modelId: "gpt-5.6",
                thinkingLevel: "max",
                attachmentIds: [attachment.id]
            )
        )
        XCTAssertEqual(turn.message.attachments?.first?.id, attachment.id)
        XCTAssertEqual(turn.message.attachments?.first?.name, "physical-proof.md")
        XCTAssertEqual(turn.message.attachments?.first?.mimeType, "text/markdown")
        do {
            _ = try await client.startTurn(
                chatId: renamed.id,
                request: .init(text: "Replay consumed attachment", attachmentIds: [attachment.id])
            )
            XCTFail("An attachment reference must be single use.")
        } catch let error as AidenRemoteClientError {
            guard case .server(let statusCode, let body) = error else {
                return XCTFail("Expected a typed server error for attachment replay.")
            }
            XCTAssertEqual(statusCode, 409)
            XCTAssertEqual(body.code.rawValue, "handle_invalid")
        }
        print("AIDEN_PHASE7_PHYSICAL checkpoint=first-stream")
        var firstConnection: [AidenRemoteStreamEvent] = []
        for try await event in client.streamEvents(id: turn.streamId, after: 0) {
            firstConnection.append(event)
        }
        XCTAssertEqual(firstConnection.map(\.sequence), [1, 2])
        XCTAssertEqual(firstConnection.last?.payload?.text, "Hello ")

        print("AIDEN_PHASE7_PHYSICAL checkpoint=replay-stream")
        var replayConnection: [AidenRemoteStreamEvent] = []
        for try await event in client.streamEvents(id: turn.streamId, after: 2) {
            replayConnection.append(event)
        }
        XCTAssertEqual(replayConnection.map(\.sequence), [3, 4, 5, 6, 7])
        let approval = try XCTUnwrap(replayConnection.last?.payload?.approvalId)
        let waitingStatus = try await client.streamStatus(id: turn.streamId)
        XCTAssertEqual(waitingStatus.state, .waitingForApproval)
        _ = try await client.respondToApproval(id: approval, decision: .allow)
        do {
            _ = try await client.respondToApproval(id: approval, decision: .allow)
            XCTFail("A resolved approval must reject duplicate decisions.")
        } catch let error as AidenRemoteClientError {
            guard case .server(let statusCode, let body) = error else {
                return XCTFail("Expected a typed server error for duplicate approval.")
            }
            XCTAssertEqual(statusCode, 409)
            XCTAssertEqual(body.code.rawValue, "approval_expired")
        }

        print("AIDEN_PHASE7_PHYSICAL checkpoint=terminal-stream")
        var terminalConnection: [AidenRemoteStreamEvent] = []
        for try await event in client.streamEvents(id: turn.streamId, after: 7) {
            terminalConnection.append(event)
        }
        XCTAssertEqual(terminalConnection.map(\.sequence), [8, 9, 10])
        XCTAssertEqual(terminalConnection.last?.type, .done)
        let authoritative = try await client.chat(id: renamed.id)
        XCTAssertEqual(authoritative.messages.last?.role, .assistant)
        XCTAssertEqual(authoritative.messages.last?.text, "Hello from Aiden.")
        let authoritativeUserMessage = try XCTUnwrap(
            authoritative.messages.first(where: { $0.role == .user })
        )
        XCTAssertEqual(authoritativeUserMessage.attachments?.first?.id, attachment.id)
        XCTAssertEqual(authoritativeUserMessage.attachments?.first?.kind, .text)

        print("AIDEN_PHASE7_PHYSICAL checkpoint=cancel")
        let cancelledTurn = try await client.startTurn(
            chatId: authoritative.id,
            request: .init(text: "Please cancel this turn")
        )
        let cancelled = try await client.cancelStream(id: cancelledTurn.streamId)
        XCTAssertEqual(cancelled.state, .cancelled)
        var cancellationEvents: [AidenRemoteStreamEvent] = []
        for try await event in client.streamEvents(id: cancelledTurn.streamId, after: 0) {
            cancellationEvents.append(event)
        }
        XCTAssertEqual(cancellationEvents.last?.type, .cancelled)

        let finalChat = try await client.chat(id: authoritative.id)
        try await client.removeChat(id: finalChat.id, revision: finalChat.revision)
        try await client.removeWorkspace(id: workspace.id, revision: workspace.revision)
        let finalChats = try await client.chats(workspaceId: workspace.id)
        XCTAssertEqual(finalChats, [])
    }

    func testPhysicalDeviceServerRestartWhenConfigured() async throws {
        let environment = ProcessInfo.processInfo.environment
        guard let payloadValue = environment["AIDEN_PHASE12_RESTART_PAIRING_PAYLOAD"],
            let repairPayloadValue = environment["AIDEN_PHASE12_REPAIR_PAIRING_PAYLOAD"]
        else {
            throw XCTSkip("Set both Phase 12 pairing payloads in the physical-device xctestrun file.")
        }
        let payload = try AidenRemoteJSONDecoder.decodePairingPayload(
            from: Data(payloadValue.utf8)
        ).validated()
        let repairPayload = try AidenRemoteJSONDecoder.decodePairingPayload(
            from: Data(repairPayloadValue.utf8)
        ).validated()
        XCTAssertEqual(repairPayload.bootstrap.instanceId, payload.bootstrap.instanceId)
        XCTAssertEqual(repairPayload.bootstrap.endpoint, payload.bootstrap.endpoint)
        XCTAssertEqual(repairPayload.bootstrap.serverSpkiSha256, payload.bootstrap.serverSpkiSha256)
        XCTAssertEqual(repairPayload.trust, payload.trust)
        XCTAssertNotEqual(repairPayload.bootstrap.secret, payload.bootstrap.secret)
        let exchange = try await AidenRemoteClient.pair(
            payload: payload,
            deviceName: "Physical iPhone 13 Pro Restart Proof",
            deviceType: .iphone,
            clientVersion: "1.0"
        )
        let installation = AidenInstallation(
            exchange: exchange,
            pairingTrust: payload.trust,
            name: "Physical Aiden Agent Restart Proof"
        )
        let client = try AidenRemoteClient(installation: installation, credential: exchange.credential)

        let beforeRestart = try await client.server()
        XCTAssertEqual(beforeRestart.instanceId, "phase7-physical-device-spike")
        print("AIDEN_PHASE12_PHYSICAL checkpoint=restart-ready")
        try await Task.sleep(for: .seconds(10))

        var lastError: Error?
        for _ in 0..<20 {
            do {
                let reconnectedClient = try AidenRemoteClient(
                    installation: installation,
                    credential: exchange.credential,
                    waitsForConnectivity: false,
                    requestTimeout: 2
                )
                let afterRestart = try await reconnectedClient.server()
                XCTAssertEqual(afterRestart.instanceId, beforeRestart.instanceId)
                lastError = nil
                print("AIDEN_PHASE12_PHYSICAL checkpoint=reconnected")
                break
            } catch {
                lastError = error
                try await Task.sleep(for: .milliseconds(500))
            }
        }
        if lastError != nil {
            throw try XCTUnwrap(lastError)
        }

        print("AIDEN_PHASE12_PHYSICAL checkpoint=revocation-ready")
        try await Task.sleep(for: .seconds(30))
        do {
            let revokedClient = try AidenRemoteClient(
                installation: installation,
                credential: exchange.credential,
                waitsForConnectivity: false,
                requestTimeout: 2
            )
            _ = try await revokedClient.server()
            XCTFail("The revoked credential must stop authenticating immediately.")
        } catch let error as AidenRemoteClientError {
            guard case .server(let statusCode, let body) = error else {
                return XCTFail("Expected a typed server error after credential revocation.")
            }
            XCTAssertEqual(statusCode, 403)
            XCTAssertEqual(body.code.rawValue, "credential_revoked")
            print("AIDEN_PHASE12_PHYSICAL checkpoint=revoked")
        }

        print("AIDEN_PHASE12_PHYSICAL checkpoint=repair-ready")
        try await Task.sleep(for: .seconds(30))
        let repairExchange = try await AidenRemoteClient.pair(
            payload: repairPayload,
            deviceName: "Physical iPhone 13 Pro Re-pair Proof",
            deviceType: .iphone,
            clientVersion: "1.0"
        )
        XCTAssertEqual(repairExchange.instanceId, exchange.instanceId)
        XCTAssertNotEqual(repairExchange.deviceId, exchange.deviceId)
        XCTAssertNotEqual(repairExchange.credential, exchange.credential)
        let repairedInstallation = AidenInstallation(
            exchange: repairExchange,
            pairingTrust: repairPayload.trust,
            name: "Physical Aiden Agent Re-pair Proof"
        )
        let repairedClient = try AidenRemoteClient(
            installation: repairedInstallation,
            credential: repairExchange.credential,
            waitsForConnectivity: false,
            requestTimeout: 2
        )
        let repairedServer = try await repairedClient.server()
        XCTAssertEqual(repairedServer.instanceId, beforeRestart.instanceId)
        do {
            _ = try await AidenRemoteClient.pair(
                payload: repairPayload,
                deviceName: "Physical iPhone 13 Pro Re-pair Replay",
                deviceType: .iphone,
                clientVersion: "1.0"
            )
            XCTFail("The repair pairing secret must be one-use.")
        } catch let error as AidenRemoteClientError {
            guard case .server(let statusCode, let body) = error else {
                return XCTFail("Expected a typed server error after repair pairing replay.")
            }
            XCTAssertEqual(statusCode, 401)
            XCTAssertEqual(body.code.rawValue, "pairing_closed")
        }
        print("AIDEN_PHASE12_PHYSICAL checkpoint=repaired")

        print("AIDEN_PHASE12_PHYSICAL checkpoint=repair-restart-ready")
        try await Task.sleep(for: .seconds(30))
        let repairedAfterRestart = try AidenRemoteClient(
            installation: repairedInstallation,
            credential: repairExchange.credential,
            waitsForConnectivity: false,
            requestTimeout: 2
        )
        let serverAfterRepairRestart = try await repairedAfterRestart.server()
        XCTAssertEqual(serverAfterRepairRestart.instanceId, beforeRestart.instanceId)
        do {
            let oldAfterRepair = try AidenRemoteClient(
                installation: installation,
                credential: exchange.credential,
                waitsForConnectivity: false,
                requestTimeout: 2
            )
            _ = try await oldAfterRepair.server()
            XCTFail("The replaced credential must remain invalid after re-pair and restart.")
        } catch let error as AidenRemoteClientError {
            guard case .server(let statusCode, let body) = error else {
                return XCTFail("Expected a typed server error for the replaced credential.")
            }
            XCTAssertEqual(statusCode, 403)
            XCTAssertEqual(body.code.rawValue, "credential_revoked")
        }
        print("AIDEN_PHASE12_PHYSICAL checkpoint=repair-restarted")
    }

    @MainActor
    func testActiveClientIsReusedWithoutKeychainReadsUntilTheActiveInstallationChanges() throws {
        let keychain = AidenRemoteMemoryKeychain()
        let store = AidenInstallationStore(keychain: keychain)
        let first = makeExchange(
            instanceId: "instance-first",
            deviceId: "device-first",
            credential: String(repeating: "F", count: 43)
        )
        let second = makeExchange(
            instanceId: "instance-second",
            deviceId: "device-second",
            credential: String(repeating: "S", count: 43)
        )
        _ = try store.savePairing(first, trust: makeSystemTrust(), name: "First Mac")
        _ = try store.savePairing(second, trust: makeSystemTrust(), name: "Second Mac")
        try store.setActive(second.instanceId)
        let session = makeSession()
        var builtCredentials: [String] = []
        let coordinator = AidenRemoteCoordinator(
            installationStore: store,
            clientFactory: { installation, credential in
                builtCredentials.append(credential)
                return AidenRemoteClient(endpoint: installation.endpoint, credential: credential, session: session)
            }
        )

        let loadsBefore = keychain.scopedLoadCount
        let client = try coordinator.remoteClient()
        for _ in 0..<10 {
            XCTAssertTrue(try coordinator.remoteClient() === client)
        }
        XCTAssertEqual(keychain.scopedLoadCount - loadsBefore, 1, "Cache hits must not read the Keychain.")
        XCTAssertEqual(builtCredentials, [second.credential])

        try store.setActive(first.instanceId)
        let switched = try coordinator.remoteClient()
        XCTAssertFalse(switched === client)
        XCTAssertTrue(try coordinator.remoteClient() === switched)
        XCTAssertEqual(builtCredentials, [second.credential, first.credential])
        XCTAssertEqual(keychain.scopedLoadCount - loadsBefore, 2)
    }

    func testSessionPoliciesBoundInteractiveCallsAndKeepStreamsAliveOnHeartbeats() {
        let serverHeartbeatInterval: TimeInterval = 15
        let interactive = AidenRemoteClient.SessionPolicy.interactive.configuration(waitsForConnectivity: true)
        let stream = AidenRemoteClient.SessionPolicy.stream.configuration(waitsForConnectivity: true)

        // A request issued while offline must fail within minutes, not wait
        // out an hour-long stream budget.
        XCTAssertLessThanOrEqual(interactive.timeoutIntervalForResource, 5 * 60)
        XCTAssertGreaterThanOrEqual(interactive.timeoutIntervalForResource, interactive.timeoutIntervalForRequest)
        // A healthy stream survives long turns, and a silent one is declared
        // dead only after missing at least two heartbeats.
        XCTAssertGreaterThanOrEqual(stream.timeoutIntervalForResource, 30 * 60)
        XCTAssertGreaterThanOrEqual(stream.timeoutIntervalForRequest, 2 * serverHeartbeatInterval)
        XCTAssertLessThan(stream.timeoutIntervalForRequest, 3 * serverHeartbeatInterval)
        for configuration in [interactive, stream] {
            XCTAssertEqual(configuration.httpCookieAcceptPolicy, .never)
            XCTAssertFalse(configuration.httpShouldSetCookies)
        }
        // Physical-device runs may lengthen the idle timeout; the resource
        // budget never drops below it.
        let slow = AidenRemoteClient.SessionPolicy.interactive.configuration(
            waitsForConnectivity: false,
            requestTimeout: 600
        )
        XCTAssertGreaterThanOrEqual(slow.timeoutIntervalForResource, 600)
    }

    @MainActor
    func testRePairingAtomicallyReplacesInstallationScopedCredential() throws {
        let keychain = AidenRemoteMemoryKeychain()
        let store = AidenInstallationStore(keychain: keychain)
        let initial = makeExchange(
            instanceId: "instance-repair",
            deviceId: "device-before",
            credential: String(repeating: "A", count: 43)
        )
        let repaired = makeExchange(
            instanceId: "instance-repair",
            deviceId: "device-after",
            credential: String(repeating: "B", count: 43)
        )
        let createdAt = Date(timeIntervalSince1970: 1_787_100_000)
        let first = try store.savePairing(initial, trust: makeSystemTrust(), name: "Aiden Mac", now: createdAt)
        let second = try store.savePairing(
            repaired,
            trust: makeSystemTrust(),
            name: "Aiden Mac",
            now: createdAt.addingTimeInterval(60)
        )

        XCTAssertEqual(store.installations.count, 1)
        XCTAssertEqual(store.activeInstallationId, "instance-repair")
        XCTAssertEqual(second.createdAt, first.createdAt)
        XCTAssertEqual(second.deviceId, "device-after")
        XCTAssertEqual(try store.credential(for: second), repaired.credential)
        XCTAssertEqual(
            keychain.scoped[KeychainStore.scopedKey(.remoteCredential, scope: second.credentialScope)],
            repaired.credential
        )
        XCTAssertFalse(keychain.scoped.values.contains(initial.credential))
    }

    @MainActor
    func testRePairingSnapshotFailureKeepsPreviousVersionedCredentialCoherentAfterRestart() throws {
        let keychain = AidenRemoteMemoryKeychain()
        let store = AidenInstallationStore(keychain: keychain)
        let initial = makeExchange(
            instanceId: "instance-atomic",
            deviceId: "device-before",
            credential: String(repeating: "A", count: 43)
        )
        let repaired = makeExchange(
            instanceId: "instance-atomic",
            deviceId: "device-after",
            credential: String(repeating: "B", count: 43)
        )
        let previous = try store.savePairing(initial, trust: makeSystemTrust(), name: "Aiden Mac")
        keychain.failingSaveKeys.insert(.remoteInstallations)
        keychain.failingScopedDeleteScopes.insert("instance-atomic:device-after")

        XCTAssertThrowsError(
            try store.savePairing(repaired, trust: makeSystemTrust(), name: "Aiden Mac")
        )
        keychain.failingSaveKeys.remove(.remoteInstallations)
        let restarted = AidenInstallationStore(keychain: keychain)
        let active = try XCTUnwrap(restarted.activeInstallation)
        XCTAssertEqual(active.deviceId, previous.deviceId)
        XCTAssertEqual(active.credentialScope, previous.credentialScope)
        XCTAssertEqual(try restarted.credential(for: active), initial.credential)
        XCTAssertNotEqual(try restarted.credential(for: active), repaired.credential)
    }

    @MainActor
    func testSameInstallationDeviceReplacementInvalidatesRetainedRequestContext() throws {
        let keychain = AidenRemoteMemoryKeychain()
        let store = AidenInstallationStore(keychain: keychain)
        let initial = makeExchange(
            instanceId: "instance-repair-context",
            deviceId: "device-before",
            credential: String(repeating: "A", count: 43)
        )
        let repaired = makeExchange(
            instanceId: "instance-repair-context",
            deviceId: "device-after",
            credential: String(repeating: "B", count: 43)
        )
        _ = try store.savePairing(initial, trust: makeSystemTrust(), name: "Aiden Mac")
        let coordinator = AidenRemoteCoordinator(installationStore: store)
        let admittedContext = try coordinator.requestContext()

        _ = try store.savePairing(repaired, trust: makeSystemTrust(), name: "Aiden Mac")

        XCTAssertFalse(coordinator.isRetained(admittedContext))
        XCTAssertFalse(coordinator.isCurrent(admittedContext))
        XCTAssertThrowsError(try coordinator.remoteClient(for: admittedContext)) { error in
            guard case AidenRemoteClientError.installationChanged = error else {
                return XCTFail("Expected the replaced device context to fail closed.")
            }
        }
    }

    @MainActor
    func testCoordinatorReusesOneRemoteClientWithinAnActivation() throws {
        let keychain = AidenRemoteMemoryKeychain()
        let store = AidenInstallationStore(keychain: keychain)
        _ = try store.savePairing(
            makeExchange(
                instanceId: "instance-client-cache",
                deviceId: "device-client-cache",
                credential: String(repeating: "C", count: 43)
            ),
            trust: makeSystemTrust(),
            name: "Cached Mac"
        )
        let session = makeSession()
        var factoryCalls = 0
        let coordinator = AidenRemoteCoordinator(
            installationStore: store,
            clientFactory: { installation, credential in
                factoryCalls += 1
                return AidenRemoteClient(
                    endpoint: installation.endpoint,
                    credential: credential,
                    session: session
                )
            }
        )

        let context = try coordinator.requestContext()
        let first = try coordinator.remoteClient(for: context)
        let second = try coordinator.remoteClient(for: context)

        XCTAssertTrue(first === second)
        XCTAssertEqual(factoryCalls, 1)
    }

    @MainActor
    func testUnavailableComputerCanSwitchToAnotherPairingWithoutRetryingIt() async throws {
        let store = AidenInstallationStore(keychain: AidenRemoteMemoryKeychain())
        _ = try store.savePairing(
            makeExchange(instanceId: "unavailable", deviceId: "old-device", credential: "old-credential"),
            trust: makeSystemTrust(), name: "Unavailable Mac"
        )
        _ = try store.savePairing(
            makeExchange(instanceId: "available", deviceId: "new-device", credential: "new-credential"),
            trust: makeSystemTrust(), name: "Available Mac"
        )
        try store.setActive("unavailable")
        var unavailableAttempts = 0
        let session = makeSession()
        AidenRemoteMockURLProtocol.handler = { request in
            XCTAssertEqual(request.value(forHTTPHeaderField: "Authorization"), "Bearer new-credential")
            if request.url?.path == "/api/aiden/v1/server" {
                return Self.response(
                    for: request, status: 200,
                    json: """
                        {"protocolVersion":1,"instanceId":"available","name":"Available Mac",
                        "appVersion":"1.0.0","capabilities":["server:read","workspace:read"],
                        "connectionMode":"lan","serverTime":"2026-08-19T07:00:00.000Z"}
                        """)
            }
            return Self.response(for: request, status: 200, json: "{\"workspaces\":[]}")
        }
        let coordinator = AidenRemoteCoordinator(
            installationStore: store,
            clientFactory: { installation, credential in
                if installation.id == "unavailable" {
                    unavailableAttempts += 1
                    throw URLError(.cannotConnectToHost)
                }
                return AidenRemoteClient(endpoint: installation.endpoint, credential: credential, session: session)
            })
        await coordinator.connectActiveInstallation()
        guard case .offline = coordinator.connectionState else { return XCTFail("Expected offline recovery") }
        XCTAssertEqual(coordinator.connectionIssue?.title, "Computer unavailable")

        let outcome = await coordinator.switchInstallationOutcome(to: "available")

        guard case .success = outcome else { return XCTFail("Switch should connect to the available computer") }
        XCTAssertEqual(coordinator.defaultInstanceId, "available")
        XCTAssertEqual(coordinator.connectionState, .connected)
        XCTAssertNil(coordinator.connectionIssue)
        XCTAssertEqual(unavailableAttempts, 1, "Switching must not first retry the unavailable computer")
        XCTAssertEqual(store.installations.count, 2, "Recovery must preserve both pairings")
    }

    @MainActor
    func testAComputerThatForgotThisDeviceAsksToPairAgainAndKeepsThePairing() async throws {
        for (status, body, pairAgain) in [
            (
                401,
                #"{"error":{"code":"authentication_required","message":"Pair this device.","requestId":"r","retryable":false}}"#,
                true
            ),
            (401, "not json", false),
        ] {
            let store = AidenInstallationStore(keychain: AidenRemoteMemoryKeychain())
            _ = try store.savePairing(
                makeExchange(instanceId: "forgot", deviceId: "device", credential: "credential"),
                trust: makeSystemTrust(), name: "Studio Mac"
            )
            let session = makeSession()
            AidenRemoteMockURLProtocol.handler = { request in Self.response(for: request, status: status, json: body) }
            let coordinator = AidenRemoteCoordinator(
                installationStore: store,
                clientFactory: { installation, credential in
                    AidenRemoteClient(endpoint: installation.endpoint, credential: credential, session: session)
                })

            await coordinator.connectActiveInstallation()

            let issue = try XCTUnwrap(coordinator.connectionIssue, body)
            XCTAssertEqual(issue.pairAgain, pairAgain, body)
            XCTAssertEqual(issue.canRetry, !pairAgain, "retrying a forgotten device can never succeed: \(body)")
            XCTAssertEqual(issue.title, pairAgain ? "Pairing required" : "Computer unavailable", body)
            XCTAssertEqual(
                store.installations.map(\.id), ["forgot"], "only a revoked credential forgets the pairing: \(body)")
        }
    }

    @MainActor
    func testInstallationStoreKeepsCredentialsScopedAndSwitchesWithoutLeakage() throws {
        let keychain = AidenRemoteMemoryKeychain()
        let store = AidenInstallationStore(keychain: keychain)
        let now = Date(timeIntervalSince1970: 1_787_100_000)
        let first = makeExchange(
            instanceId: "instance-1", deviceId: "device-1", credential: String(repeating: "A", count: 43))
        let second = makeExchange(
            instanceId: "instance-2", deviceId: "device-2", credential: String(repeating: "B", count: 43))

        let firstInstallation = try store.savePairing(first, trust: makeSystemTrust(), name: "Home Mac", now: now)
        let secondInstallation = try store.savePairing(second, trust: makeSystemTrust(), name: "Studio Mac", now: now)
        XCTAssertEqual(store.activeInstallationId, "instance-2")
        XCTAssertEqual(try store.credential(for: firstInstallation), first.credential)
        XCTAssertEqual(try store.credential(for: secondInstallation), second.credential)

        try store.setActive("instance-1")
        XCTAssertEqual(store.activeInstallationId, "instance-1")
        XCTAssertEqual(try store.credential(for: store.activeInstallation!), first.credential)

        try store.remove("instance-1")
        XCTAssertNil(
            keychain.scoped[KeychainStore.scopedKey(.remoteCredential, scope: firstInstallation.credentialScope)])
        XCTAssertEqual(
            keychain.scoped[KeychainStore.scopedKey(.remoteCredential, scope: secondInstallation.credentialScope)],
            second.credential
        )
    }

    @MainActor
    func testRepeatedLANAndTailscaleMacSwitchingKeepsEndpointAndCredentialIdentityScoped() throws {
        let keychain = AidenRemoteMemoryKeychain()
        let store = AidenInstallationStore(keychain: keychain)
        let lan = makeExchange(
            instanceId: "instance-lan",
            deviceId: "device-lan",
            credential: String(repeating: "L", count: 43),
            endpoint: URL(string: "https://home.local:49220/api/aiden/v1")!
        )
        let tailscale = makeExchange(
            instanceId: "instance-tailscale",
            deviceId: "device-tailscale",
            credential: String(repeating: "T", count: 43),
            endpoint: URL(string: "https://studio.tailnet.ts.net/api/aiden/v1")!
        )
        _ = try store.savePairing(lan, trust: makeSystemTrust(), name: "Mac")
        let tailscaleInstallation = try store.savePairing(tailscale, trust: makeSystemTrust(), name: "Mac")

        for installationID in ["instance-lan", "instance-tailscale", "instance-lan", "instance-tailscale"] {
            try store.setActive(installationID)
            let active = try XCTUnwrap(store.activeInstallation)
            XCTAssertEqual(active.id, installationID)
            if installationID == "instance-lan" {
                XCTAssertEqual(active.endpoint, lan.endpoint)
                XCTAssertEqual(try store.credential(for: active), lan.credential)
                XCTAssertEqual(AidenInstallationPresentation.endpointType(active.endpoint), "Local Network")
            } else {
                XCTAssertEqual(active.endpoint, tailscale.endpoint)
                XCTAssertEqual(try store.credential(for: active), tailscale.credential)
                XCTAssertEqual(AidenInstallationPresentation.endpointType(active.endpoint), "Tailscale")
            }
        }

        try store.remove("instance-tailscale")
        let remaining = try XCTUnwrap(store.activeInstallation)
        XCTAssertEqual(remaining.id, "instance-lan")
        XCTAssertEqual(remaining.endpoint, lan.endpoint)
        XCTAssertEqual(try store.credential(for: remaining), lan.credential)
        XCTAssertNil(
            keychain.scoped[
                KeychainStore.scopedKey(.remoteCredential, scope: tailscaleInstallation.credentialScope)
            ])
    }

    @MainActor
    func testSameNamedInstallationsRemainDistinctAndServerRenamePreservesIdentity() throws {
        let keychain = AidenRemoteMemoryKeychain()
        let store = AidenInstallationStore(keychain: keychain)
        let first = makeExchange(
            instanceId: "instance-a",
            deviceId: "device-a",
            credential: String(repeating: "A", count: 43)
        )
        let second = makeExchange(
            instanceId: "instance-b",
            deviceId: "device-b",
            credential: String(repeating: "B", count: 43)
        )
        let firstInstallation = try store.savePairing(first, trust: makeSystemTrust(), name: "Studio Mac")
        let secondInstallation = try store.savePairing(second, trust: makeSystemTrust(), name: "Studio Mac")

        XCTAssertNil(firstInstallation.lastConnectedAt, "Credential exchange is not an authenticated server read.")
        XCTAssertNil(secondInstallation.lastConnectedAt, "Credential exchange is not an authenticated server read.")
        XCTAssertEqual(store.installations.map(\.id), ["instance-a", "instance-b"])
        XCTAssertEqual(Set(store.installations.map(\.name)), ["Studio Mac"])
        XCTAssertEqual(try store.credential(for: firstInstallation), first.credential)
        XCTAssertEqual(try store.credential(for: secondInstallation), second.credential)

        try store.updateServer(
            AidenServer(
                protocolVersion: 1,
                instanceId: "instance-a",
                name: "Home Mac",
                appVersion: "1.0",
                capabilities: [.serverRead],
                connectionMode: .lan,
                minimumClientVersion: nil,
                serverTime: Date()
            ))
        XCTAssertEqual(store.installations.first(where: { $0.id == "instance-a" })?.name, "Home Mac")
        XCTAssertNotNil(store.installations.first(where: { $0.id == "instance-a" })?.lastConnectedAt)
        XCTAssertEqual(try store.credential(for: firstInstallation), first.credential)
        XCTAssertEqual(try store.credential(for: secondInstallation), second.credential)
    }

    @MainActor
    func testInstallationPersistsExplicitDeviceGrantsAndServerSupportSeparately() throws {
        let keychain = AidenRemoteMemoryKeychain()
        let store = AidenInstallationStore(keychain: keychain)
        let exchange = makeExchange(
            instanceId: "instance-bot",
            deviceId: "device-bot",
            credential: String(repeating: "B", count: 43),
            capabilities: [.serverRead, .botRead, .botWrite]
        )
        let paired = try store.savePairing(
            exchange,
            trust: makeSystemTrust(),
            name: "Bot Mac"
        )

        XCTAssertEqual(paired.deviceCapabilities, [.serverRead, .botRead, .botWrite])
        XCTAssertNil(paired.serverCapabilities)
        XCTAssertFalse(paired.isBotsEligible)

        try store.updateServer(
            AidenServer(
                protocolVersion: 1,
                instanceId: "instance-bot",
                name: "Bot Mac",
                appVersion: "1.0",
                capabilities: [.serverRead, .botRead, .botWrite],
                serverCapabilities: [.serverRead, .workspaceRead, .botRead, .botWrite],
                connectionMode: .lan,
                minimumClientVersion: nil,
                serverTime: Date()
            ))

        let refreshed = try XCTUnwrap(store.activeInstallation)
        XCTAssertEqual(refreshed.deviceCapabilities, [.serverRead, .botRead, .botWrite])
        XCTAssertEqual(
            refreshed.serverCapabilities,
            [.serverRead, .workspaceRead, .botRead, .botWrite]
        )
        XCTAssertTrue(refreshed.isBotsEligible)
        XCTAssertTrue(refreshed.canWriteBots)

        let restored = try XCTUnwrap(AidenInstallationStore(keychain: keychain).activeInstallation)
        XCTAssertEqual(restored.deviceCapabilities, refreshed.deviceCapabilities)
        XCTAssertEqual(restored.serverCapabilities, refreshed.serverCapabilities)
        XCTAssertTrue(restored.isBotsEligible)
    }

    @MainActor
    func testInstallationKeepsTheLastServerFeaturesForGatesWhileConnecting() throws {
        let keychain = AidenRemoteMemoryKeychain()
        let store = AidenInstallationStore(keychain: keychain)
        let exchange = makeExchange(
            instanceId: "instance-features",
            deviceId: "device-features",
            credential: String(repeating: "F", count: 43),
            capabilities: [.serverRead, .botRead]
        )
        let paired = try store.savePairing(exchange, trust: makeSystemTrust(), name: "Feature Mac")
        XCTAssertEqual(paired.serverFeatures, [], "A pairing that never heard /server has no features to go on.")

        let coordinator = AidenRemoteCoordinator(installationStore: store)
        XCTAssertNil(coordinator.server)
        XCTAssertNil(coordinator.knownServerFeatures)
        XCTAssertFalse(AidenBotHostFeature.isAdvertised(AidenBotHostFeature.durableSession, coordinator: coordinator))

        try store.updateServer(
            AidenServer(
                protocolVersion: 1,
                instanceId: "instance-features",
                name: "Feature Mac",
                appVersion: "1.0",
                capabilities: [.serverRead, .botRead],
                serverCapabilities: [.serverRead, .workspaceRead, .botRead],
                connectionMode: .lan,
                minimumClientVersion: nil,
                serverTime: Date(),
                features: [AidenBotHostFeature.durableSession, "chat-summaries-v1"]
            ))
        XCTAssertEqual(
            store.activeInstallation?.serverFeatures,
            [AidenBotHostFeature.durableSession, "chat-summaries-v1"]
        )
        // Until this connection's /server answers, the saved features decide the Bot chat route.
        XCTAssertNil(coordinator.server)
        XCTAssertEqual(coordinator.knownServerFeatures, [AidenBotHostFeature.durableSession, "chat-summaries-v1"])
        XCTAssertTrue(AidenBotHostFeature.isAdvertised(AidenBotHostFeature.durableSession, coordinator: coordinator))
        if case .durableSession = AidenBotChatRoute.resolve(
            botID: "bot-1", hostFeatures: coordinator.knownServerFeatures)
        {
        } else {
            XCTFail("A durable-session Mac must open the durable route while the phone is still connecting.")
        }

        // The features survive a relaunch with the pairing.
        let restored = try XCTUnwrap(AidenInstallationStore(keychain: keychain).activeInstallation)
        XCTAssertEqual(restored.serverFeatures, [AidenBotHostFeature.durableSession, "chat-summaries-v1"])

        // Pairings saved before the features were kept decode with none.
        let saved = try XCTUnwrap(keychain.values[.remoteInstallations])
        var payload = try XCTUnwrap(JSONSerialization.jsonObject(with: Data(saved.utf8)) as? [String: Any])
        var rows = try XCTUnwrap(payload["installations"] as? [[String: Any]])
        rows[0].removeValue(forKey: "serverFeatures")
        payload["installations"] = rows
        keychain.values[.remoteInstallations] = String(
            decoding: try JSONSerialization.data(withJSONObject: payload), as: UTF8.self)
        XCTAssertEqual(AidenInstallationStore(keychain: keychain).activeInstallation?.serverFeatures, [])
    }

    @MainActor
    func testNegotiatedProgressPersistenceRejectsUnconfirmedSupportAndRollsBackFailedWrites() throws {
        let keychain = AidenRemoteMemoryKeychain()
        let store = AidenInstallationStore(keychain: keychain)
        _ = try store.savePairing(
            makeExchange(
                instanceId: "instance-progress", deviceId: "device-progress", credential: "credential-progress"),
            trust: makeSystemTrust(), name: "Progress Mac"
        )
        let grants: [AidenRemoteCapability] = [.serverRead, .workspaceRead, .tasksRead, .agentsRead]
        func server(support: [AidenRemoteCapability]?) -> AidenServer {
            AidenServer(
                protocolVersion: 1, instanceId: "instance-progress", name: "Progress Mac",
                appVersion: "1.0", capabilities: grants, serverCapabilities: support,
                connectionMode: .lan, minimumClientVersion: nil, serverTime: Date()
            )
        }
        let originalSnapshot = keychain.values[.remoteInstallations]
        for support in [nil, [.serverRead, .workspaceRead]] as [[AidenRemoteCapability]?] {
            XCTAssertThrowsError(
                try store.updateNegotiatedDeviceCapabilities(grants, confirmedBy: server(support: support)))
            XCTAssertEqual(keychain.values[.remoteInstallations], originalSnapshot)
        }
        keychain.failingSaveKeys = [.remoteInstallations]
        XCTAssertThrowsError(try store.updateNegotiatedDeviceCapabilities(grants, confirmedBy: server(support: grants)))
        XCTAssertEqual(store.activeInstallation?.deviceCapabilities, [.serverRead, .workspaceRead])
        XCTAssertEqual(keychain.values[.remoteInstallations], originalSnapshot)
        keychain.failingSaveKeys = []
        try store.updateNegotiatedDeviceCapabilities(grants, confirmedBy: server(support: grants))
        let reloaded = AidenInstallationStore(keychain: keychain)
        XCTAssertEqual(reloaded.activeInstallation?.deviceCapabilities, grants)
        XCTAssertEqual(reloaded.activeInstallation?.serverCapabilities, grants)
    }

    /// Contract revision 26: a phone negotiates `simulators:mobile` after
    /// pairing, and the store persists it like the other negotiable grants.
    @MainActor
    func testNegotiatedSimulatorViewerGrantPersistsAndGatesAccess() async throws {
        let client = makeClient()
        AidenRemoteMockURLProtocol.handler = { request in
            XCTAssertEqual(request.url?.path, "/api/aiden/v1/device/capabilities")
            let body = try Self.jsonBody(request)
            XCTAssertEqual(body["accepts"] as? [String], ["simulators:mobile"])
            return Self.response(
                for: request,
                status: 200,
                json: "{\"capabilities\":[\"server:read\",\"workspace:read\",\"simulators:mobile\"]}"
            )
        }
        let negotiated = try await client.updateDeviceCapabilities(accepts: [.simulatorsMobile])
        XCTAssertEqual(negotiated, [.serverRead, .workspaceRead, .simulatorsMobile])

        let keychain = AidenRemoteMemoryKeychain()
        let store = AidenInstallationStore(keychain: keychain)
        _ = try store.savePairing(
            makeExchange(instanceId: "instance-sim", deviceId: "device-sim", credential: "credential-sim"),
            trust: makeSystemTrust(), name: "Simulator Mac"
        )
        XCTAssertEqual(store.activeInstallation?.hasNegotiatedAccess(to: .simulatorsMobile), false)
        try store.updateNegotiatedDeviceCapabilities(
            negotiated,
            confirmedBy: AidenServer(
                protocolVersion: 1, instanceId: "instance-sim", name: "Simulator Mac",
                appVersion: "1.0", capabilities: negotiated, serverCapabilities: negotiated,
                connectionMode: .lan, minimumClientVersion: nil, serverTime: Date(),
                features: [AidenServer.mobileSimulatorsFeature]
            ))
        let reloaded = AidenInstallationStore(keychain: keychain)
        XCTAssertEqual(reloaded.activeInstallation?.hasNegotiatedAccess(to: .simulatorsMobile), true)
    }

    /// Contract revision 30: `bot:activity` persists like the other negotiable
    /// grants, survives a reload, and goes away when the Mac stops granting it.
    @MainActor
    func testNegotiatedBotActivityGrantPersistsAndDropsWhenTheMacStopsGrantingIt() async throws {
        let client = makeClient()
        AidenRemoteMockURLProtocol.handler = { request in
            XCTAssertEqual(request.url?.path, "/api/aiden/v1/device/capabilities")
            let body = try Self.jsonBody(request)
            XCTAssertEqual(body["accepts"] as? [String], ["bot:activity"])
            return Self.response(
                for: request,
                status: 200,
                json: "{\"capabilities\":[\"server:read\",\"workspace:read\",\"bot:activity\"]}"
            )
        }
        let negotiated = try await client.updateDeviceCapabilities(accepts: [.botActivity])
        XCTAssertEqual(negotiated, [.serverRead, .workspaceRead, .botActivity])

        let keychain = AidenRemoteMemoryKeychain()
        let store = AidenInstallationStore(keychain: keychain)
        _ = try store.savePairing(
            makeExchange(
                instanceId: "instance-activity", deviceId: "device-activity", credential: "credential-activity"),
            trust: makeSystemTrust(), name: "Activity Mac"
        )
        func server(grants: [AidenRemoteCapability]) -> AidenServer {
            AidenServer(
                protocolVersion: 1, instanceId: "instance-activity", name: "Activity Mac",
                appVersion: "1.0", capabilities: grants, serverCapabilities: negotiated,
                connectionMode: .lan, minimumClientVersion: nil, serverTime: Date(),
                features: [AidenServer.botActivityFeature]
            )
        }
        XCTAssertEqual(store.activeInstallation?.hasNegotiatedAccess(to: .botActivity), false)
        try store.updateNegotiatedDeviceCapabilities(negotiated, confirmedBy: server(grants: negotiated))
        XCTAssertEqual(
            AidenInstallationStore(keychain: keychain).activeInstallation?.hasNegotiatedAccess(to: .botActivity),
            true
        )

        // A /server refresh that no longer grants it narrows the stored grants.
        try store.updateServer(server(grants: [.serverRead, .workspaceRead]))
        let reloaded = try XCTUnwrap(AidenInstallationStore(keychain: keychain).activeInstallation)
        XCTAssertEqual(reloaded.deviceCapabilities, [.serverRead, .workspaceRead])
        XCTAssertFalse(reloaded.hasNegotiatedAccess(to: .botActivity))
    }

    /// R21: the pairing remembers what it last knew of Bot activity (the Mac's token
    /// and this device's grant), so a cold or offline open keeps the line, Steer/Queue
    /// and the Chat activity row until `/server` answers; then `/server` decides.
    @MainActor
    func testTheLastKnownBotActivityStandsInUntilTheMacAnswers() throws {
        let keychain = AidenRemoteMemoryKeychain()
        let store = AidenInstallationStore(keychain: keychain)
        _ = try store.savePairing(
            makeExchange(instanceId: "instance-cached", deviceId: "device-cached", credential: "credential-cached"),
            trust: makeSystemTrust(), name: "Cached Mac"
        )
        let negotiated: [AidenRemoteCapability] = [.serverRead, .workspaceRead, .botActivity]
        func server(features: [String], grants: [AidenRemoteCapability]) -> AidenServer {
            AidenServer(
                protocolVersion: 1, instanceId: "instance-cached", name: "Cached Mac",
                appVersion: "1.0", capabilities: grants, serverCapabilities: negotiated,
                connectionMode: .lan, minimumClientVersion: nil, serverTime: Date(), features: features
            )
        }
        XCTAssertFalse(
            aidenBotActivitySupported(server: nil, installation: store.activeInstallation), "nothing known yet")

        try store.updateNegotiatedDeviceCapabilities(
            negotiated, confirmedBy: server(features: [AidenServer.botActivityFeature], grants: negotiated)
        )
        // A relaunch, offline: no /server answer yet.
        let relaunched = try XCTUnwrap(AidenInstallationStore(keychain: keychain).activeInstallation)
        XCTAssertTrue(aidenBotActivitySupported(server: nil, installation: relaunched))
        XCTAssertTrue(
            aidenBotShowsChatActivity(server: nil, installation: relaunched, hasBaseline: true),
            "the Chat activity row stays reachable")

        // Once /server answers, it decides, whatever is cached.
        XCTAssertFalse(
            aidenBotActivitySupported(server: server(features: [], grants: negotiated), installation: relaunched))

        // A Mac that stopped announcing the token is remembered that way too.
        try store.updateServer(server(features: [], grants: negotiated))
        let downgraded = try XCTUnwrap(AidenInstallationStore(keychain: keychain).activeInstallation)
        XCTAssertTrue(downgraded.hasNegotiatedAccess(to: .botActivity), "the grant alone is kept")
        XCTAssertFalse(
            aidenBotActivitySupported(server: nil, installation: downgraded), "but without the token nothing shows")
    }

    @MainActor
    func testAPairingSavedBeforeRevision30ReadsAsNoBotActivity() throws {
        let keychain = AidenRemoteMemoryKeychain()
        let store = AidenInstallationStore(keychain: keychain)
        let saved = try store.savePairing(
            makeExchange(instanceId: "instance-legacy", deviceId: "device-legacy", credential: "credential-legacy"),
            trust: makeSystemTrust(), name: "Legacy Mac"
        )
        var object = try XCTUnwrap(JSONSerialization.jsonObject(with: JSONEncoder().encode(saved)) as? [String: Any])
        XCTAssertNotNil(object.removeValue(forKey: "botActivityAnnounced"))
        let legacy = try JSONDecoder().decode(
            AidenInstallation.self, from: JSONSerialization.data(withJSONObject: object))
        XCTAssertFalse(legacy.botActivityAnnounced)
        XCTAssertFalse(aidenBotActivitySupported(server: nil, installation: legacy))
    }

    @MainActor
    func testServerRefreshCanNarrowButNeverWidenDeviceGrants() throws {
        let keychain = AidenRemoteMemoryKeychain()
        let store = AidenInstallationStore(keychain: keychain)
        _ = try store.savePairing(
            makeExchange(
                instanceId: "instance-limited",
                deviceId: "device-limited",
                credential: String(repeating: "L", count: 43)
            ),
            trust: makeSystemTrust(),
            name: "Limited Mac"
        )

        let server = AidenServer(
            protocolVersion: 1,
            instanceId: "instance-limited",
            name: "Limited Mac",
            appVersion: "1.0",
            capabilities: [.serverRead, .workspaceRead, .botRead, .botWrite],
            serverCapabilities: [.serverRead, .workspaceRead, .botRead, .botWrite],
            connectionMode: .lan,
            minimumClientVersion: nil,
            serverTime: Date()
        )
        try store.updateServer(server)

        let refreshed = try XCTUnwrap(store.activeInstallation)
        XCTAssertEqual(refreshed.deviceCapabilities, [.serverRead, .workspaceRead])
        XCTAssertEqual(refreshed.serverCapabilities, server.serverCapabilities)
        XCTAssertFalse(refreshed.isBotsEligible)
        XCTAssertFalse(refreshed.canWriteBots)
    }

    @MainActor
    func testServerRenamePersistenceFailureRestoresEntireSortedRegistry() throws {
        let keychain = AidenRemoteMemoryKeychain()
        let store = AidenInstallationStore(keychain: keychain)
        _ = try store.savePairing(
            makeExchange(instanceId: "instance-a", deviceId: "device-a", credential: "credential-a"),
            trust: makeSystemTrust(),
            name: "Alpha"
        )
        _ = try store.savePairing(
            makeExchange(instanceId: "instance-z", deviceId: "device-z", credential: "credential-z"),
            trust: makeSystemTrust(),
            name: "Zulu"
        )
        let before = store.installations
        keychain.failingSaveKeys = [.remoteInstallations]

        XCTAssertThrowsError(
            try store.updateServer(
                AidenServer(
                    protocolVersion: 1,
                    instanceId: "instance-a",
                    name: "ZZ Top",
                    appVersion: "1.0",
                    capabilities: [.serverRead],
                    connectionMode: .lan,
                    minimumClientVersion: nil,
                    serverTime: Date()
                )))
        XCTAssertEqual(store.installations, before)
    }

    func testDiscoveryAndInstallationPresentationUsePublicIdentityWithoutEndpointConfusion() throws {
        let txt = NetService.data(fromTXTRecord: [
            "v": Data("1".utf8),
            "instance": Data("instance_studio_1".utf8),
        ])
        XCTAssertEqual(
            AidenDiscoveryIdentity.instanceID(fromTXTRecord: txt),
            "instance_studio_1"
        )
        XCTAssertNil(
            AidenDiscoveryIdentity.instanceID(
                fromTXTRecord: NetService.data(
                    fromTXTRecord: ["instance": Data("bad instance".utf8)]
                )))
        XCTAssertEqual(
            AidenInstallationPresentation.endpointType(
                URL(string: "https://studio.tailnet.ts.net/api/aiden/v1")!
            ),
            "Tailscale"
        )
        XCTAssertEqual(
            AidenInstallationPresentation.endpointType(
                URL(string: "https://studio.local:49220/api/aiden/v1")!
            ),
            "Local Network"
        )
        XCTAssertEqual(AidenInstallationPresentation.lastConnection(nil), "Never connected")
    }

    @MainActor
    func testInstallationTrustPersistsAndLegacyMetadataFailsClosed() throws {
        let keychain = AidenRemoteMemoryKeychain()
        let firstStore = AidenInstallationStore(keychain: keychain)
        let exchange = makeExchange(
            instanceId: "instance-trusted",
            deviceId: "device-trusted",
            credential: "credential-trusted"
        )
        _ = try firstStore.savePairing(
            exchange,
            trust: makeSystemTrust(),
            name: "Trusted Mac"
        )
        let restoredStore = AidenInstallationStore(keychain: keychain)
        XCTAssertEqual(restoredStore.activeInstallation?.pairingTrust, makeSystemTrust())

        let legacySnapshot = """
            {"installations":[{"instanceId":"legacy-instance","deviceId":"legacy-device",
            "name":"Legacy Mac","endpoint":"https://aiden.test/api/aiden/v1",
            "serverSpkiSha256":"sha256/AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA=",
            "capabilities":["server:read","bot:read","bot:write"],
            "serverCapabilities":["server:read","bot:read","bot:write"],"createdAt":0}],
            "activeInstallationId":"legacy-instance"}
            """
        keychain.values[.remoteInstallations] = legacySnapshot
        let legacyStore = AidenInstallationStore(keychain: keychain)
        let legacyInstallation = try XCTUnwrap(legacyStore.activeInstallation)
        XCTAssertNil(legacyInstallation.pairingTrust)
        XCTAssertEqual(legacyInstallation.deviceCapabilities, [.serverRead])
        XCTAssertNil(legacyInstallation.serverCapabilities)
        XCTAssertFalse(legacyInstallation.isBotsEligible)
        XCTAssertFalse(legacyInstallation.canWriteBots)
        XCTAssertThrowsError(
            try AidenRemoteClient(
                installation: legacyInstallation,
                credential: "legacy-credential"
            )
        ) { error in
            guard let clientError = error as? AidenRemoteClientError,
                case .missingTrustConfiguration = clientError
            else {
                return XCTFail("Legacy metadata must require secure re-pairing.")
            }
        }
    }

    @MainActor
    func testCoordinatorConnectsAndAppliesWorkspaceCRUDWithoutLosingAuthoritativeState() async throws {
        let keychain = AidenRemoteMemoryKeychain()
        let store = AidenInstallationStore(keychain: keychain)
        let exchange = makeExchange(
            instanceId: "instance-1",
            deviceId: "device-1",
            credential: "credential-one"
        )
        _ = try store.savePairing(exchange, trust: makeSystemTrust(), name: "Unverified Mac")

        let session = makeSession()
        var workspaceListRequests = 0
        var identityRefreshRequests = 0
        AidenRemoteMockURLProtocol.handler = { request in
            switch (request.httpMethod, request.url?.path) {
            case ("GET", "/api/aiden/v1/server"):
                return Self.response(
                    for: request,
                    status: 200,
                    json: """
                        {"protocolVersion":1,"instanceId":"instance-1","name":"Home Mac",
                        "appVersion":"1.0.0","capabilities":["server:read","workspace:read","workspace:manage"],
                        "deviceName":"iPhone",
                        "connectionMode":"lan","serverTime":"2026-08-19T07:00:00.000Z"}
                        """
                )
            case ("PATCH", "/api/aiden/v1/device/identity"):
                identityRefreshRequests += 1
                let body = try Self.jsonBody(request)
                let name = try XCTUnwrap(body["name"] as? String)
                XCTAssertFalse(name.isEmpty)
                XCTAssertNotEqual(name, "iPhone")
                let data = try JSONSerialization.data(withJSONObject: ["name": name])
                return Self.response(for: request, status: 200, data: data)
            case ("GET", "/api/aiden/v1/workspaces"):
                workspaceListRequests += 1
                return Self.response(
                    for: request,
                    status: 200,
                    json: """
                        {"workspaces":[
                        {"id":"workspace-z","name":"Zulu","permission":"ask","hasFolder":false,
                        "isManagedWorktree":false,"createdAt":"2026-08-19T07:00:00.000Z",
                        "updatedAt":"2026-08-19T07:00:00.000Z","revision":"rev-z"},
                        {"id":"workspace-a","name":"Alpha","permission":"ask","hasFolder":false,
                        "isManagedWorktree":false,"createdAt":"2026-08-19T07:00:00.000Z",
                        "updatedAt":"2026-08-19T07:00:00.000Z","revision":"rev-a"}]}
                        """
                )
            case ("POST", "/api/aiden/v1/workspaces"):
                return Self.workspaceResponse(for: request, status: 201, revision: "rev-created")
            case ("PATCH", "/api/aiden/v1/workspaces/workspace-1"):
                return Self.workspaceResponse(for: request, status: 200, revision: "rev-updated")
            case ("DELETE", "/api/aiden/v1/workspaces/workspace-1"):
                return (
                    HTTPURLResponse(url: request.url!, statusCode: 204, httpVersion: nil, headerFields: nil)!,
                    Data()
                )
            default:
                XCTFail("Unexpected coordinator request: \(request.httpMethod ?? "nil") \(request.url?.path ?? "nil")")
                return Self.response(for: request, status: 500, json: "{}")
            }
        }

        let coordinator = AidenRemoteCoordinator(
            installationStore: store,
            clientFactory: { installation, credential in
                AidenRemoteClient(endpoint: installation.endpoint, credential: credential, session: session)
            }
        )
        await coordinator.start()

        XCTAssertEqual(coordinator.connectionState, .connected)
        XCTAssertEqual(coordinator.server?.name, "Home Mac")
        XCTAssertEqual(store.activeInstallation?.name, "Home Mac")
        XCTAssertEqual(coordinator.workspaces.map(\.name), ["Zulu", "Alpha"])
        XCTAssertEqual(identityRefreshRequests, 1)

        let createdResult = await coordinator.createWorkspace(.folderless(name: "New Workspace"))
        let created = try XCTUnwrap(createdResult)
        XCTAssertTrue(coordinator.workspaces.contains(where: { $0.id == created.id }))
        let updatedResult = await coordinator.updateWorkspace(created, permission: .full)
        let updated = try XCTUnwrap(updatedResult)
        XCTAssertEqual(updated.revision, "rev-updated")
        let removed = await coordinator.removeWorkspace(updated)
        XCTAssertTrue(removed)
        XCTAssertFalse(coordinator.workspaces.contains(where: { $0.id == updated.id }))
        XCTAssertEqual(
            workspaceListRequests, 2,
            "Confirmed removal should reload the canonical registry in case the Mac seeded a default workspace")
    }

    @MainActor
    func testCoordinatorNegotiatesProgressOnlyAfterServerFeatureDiscovery() async throws {
        for outcome in ["success", "refreshFailure", "unconfirmedGrants"] {
            let keychain = AidenRemoteMemoryKeychain()
            let store = AidenInstallationStore(keychain: keychain)
            _ = try store.savePairing(
                makeExchange(instanceId: "instance-other", deviceId: "device-other", credential: "other-credential"),
                trust: makeSystemTrust(), name: "Other Mac"
            )
            let exchange = makeExchange(
                instanceId: "instance-progress",
                deviceId: "device-progress",
                credential: "credential-progress"
            )
            _ = try store.savePairing(exchange, trust: makeSystemTrust(), name: "Progress Mac")

            let session = makeSession()
            var persistedDuringRefresh: String?
            var serverRequests = 0
            var capabilityRequests = 0
            AidenRemoteMockURLProtocol.handler = { request in
                switch (request.httpMethod, request.url?.path) {
                case ("GET", "/api/aiden/v1/server"):
                    serverRequests += 1
                    if serverRequests > 1 {
                        persistedDuringRefresh = keychain.values[.remoteInstallations]
                        if outcome == "refreshFailure" { throw URLError(.networkConnectionLost) }
                    }
                    var serverObject: [String: Any] = [
                        "protocolVersion": 1,
                        "instanceId": "instance-progress",
                        "name": "Progress Mac",
                        "appVersion": "1.0.0",
                        "capabilities": serverRequests == 1 || outcome == "unconfirmedGrants"
                            ? ["server:read", "workspace:read"]
                            : ["server:read", "workspace:read", "tasks:read", "agents:read"],
                        "features": ["chat-tasks-v1", "chat-agents-v1"],
                        "connectionMode": "lan",
                        "serverTime": "2026-09-14T12:00:00.000Z",
                    ]
                    serverObject["serverCapabilities"] = ["server:read", "workspace:read"]
                    if serverRequests > 1 {
                        serverObject["serverCapabilities"] = [
                            "server:read", "workspace:read", "tasks:read", "agents:read",
                        ]
                    }
                    return Self.response(
                        for: request,
                        status: 200,
                        data: try JSONSerialization.data(withJSONObject: serverObject)
                    )
                case ("GET", "/api/aiden/v1/workspaces"):
                    return Self.response(for: request, status: 200, json: "{\"workspaces\":[]}")
                case ("PATCH", "/api/aiden/v1/device/identity"):
                    let body = try Self.jsonBody(request)
                    let name = try XCTUnwrap(body["name"] as? String)
                    return Self.response(
                        for: request,
                        status: 200,
                        data: try JSONSerialization.data(withJSONObject: ["name": name])
                    )
                case ("POST", "/api/aiden/v1/device/capabilities"):
                    capabilityRequests += 1
                    let body = try Self.jsonBody(request)
                    XCTAssertEqual(
                        Set(try XCTUnwrap(body["accepts"] as? [String])), Set(["tasks:read", "agents:read"]))
                    return Self.response(
                        for: request,
                        status: 200,
                        json: "{\"capabilities\":[\"server:read\",\"workspace:read\",\"tasks:read\",\"agents:read\"]}"
                    )
                default:
                    XCTFail(
                        "Unexpected progress negotiation request: \(request.httpMethod ?? "nil") \(request.url?.path ?? "nil")"
                    )
                    return Self.response(for: request, status: 500, json: "{}")
                }
            }

            let coordinator = AidenRemoteCoordinator(
                installationStore: store,
                clientFactory: { installation, credential in
                    AidenRemoteClient(endpoint: installation.endpoint, credential: credential, session: session)
                }
            )
            await coordinator.start()

            XCTAssertEqual(coordinator.connectionState, .connected)
            XCTAssertEqual(serverRequests, 2)
            XCTAssertEqual(capabilityRequests, 1)
            // Reload the exact snapshot saved before the second request returned:
            // a process exit here must preserve both Macs with their old grants.
            let interruptedKeychain = AidenRemoteMemoryKeychain()
            interruptedKeychain.values[.remoteInstallations] = try XCTUnwrap(persistedDuringRefresh)
            let interruptedStore = AidenInstallationStore(keychain: interruptedKeychain)
            XCTAssertEqual(interruptedStore.installations.count, 2, outcome)
            XCTAssertEqual(
                interruptedStore.activeInstallation?.deviceCapabilities, [.serverRead, .workspaceRead], outcome)

            let reloaded = AidenInstallationStore(keychain: keychain)
            XCTAssertEqual(reloaded.installations.count, 2, outcome)
            let installation = try XCTUnwrap(reloaded.activeInstallation)
            XCTAssertEqual(installation.id, "instance-progress")
            XCTAssertEqual(installation.deviceCapabilities.contains(.tasksRead), outcome == "success", outcome)
            XCTAssertEqual(installation.deviceCapabilities.contains(.agentsRead), outcome == "success", outcome)
            XCTAssertTrue(
                Set(installation.deviceCapabilities).isSubset(of: Set(installation.serverCapabilities ?? [])), outcome)
        }
    }

    /// A `/server` answer for another instance after a grant call stops the
    /// connection, as the first check does: it goes offline, keeps the pairing,
    /// saves none of the grants and asks for nothing more.
    @MainActor
    func testAForeignServerAnswerAfterAGrantCallTakesTheConnectionOffline() async throws {
        // After the progress batch, and after a grant asked for alone.
        for afterProgressBatch in [true, false] {
            let keychain = AidenRemoteMemoryKeychain()
            let store = AidenInstallationStore(keychain: keychain)
            _ = try store.savePairing(
                makeExchange(instanceId: "instance-own", deviceId: "device-own", credential: "credential-own"),
                trust: makeSystemTrust(),
                name: "Own Mac"
            )
            let session = makeSession()
            var serverRequests = 0
            var accepts: [[String]] = []
            AidenRemoteMockURLProtocol.handler = { request in
                switch (request.httpMethod, request.url?.path) {
                case ("GET", "/api/aiden/v1/server"):
                    serverRequests += 1
                    let serverObject: [String: Any] = [
                        "protocolVersion": 1,
                        "instanceId": serverRequests == 1 ? "instance-own" : "instance-other",
                        "name": "Own Mac",
                        "appVersion": "1.0.0",
                        "capabilities": ["server:read", "workspace:read"],
                        "serverCapabilities": ["server:read", "workspace:read", "tasks:read", "bot:handoffs"],
                        "features": afterProgressBatch ? ["chat-tasks-v1"] : [],
                        "connectionMode": "lan",
                        "serverTime": "2026-09-14T12:00:00.000Z",
                    ]
                    return Self.response(
                        for: request, status: 200, data: try JSONSerialization.data(withJSONObject: serverObject))
                case ("GET", "/api/aiden/v1/workspaces"):
                    return Self.response(for: request, status: 200, json: "{\"workspaces\":[]}")
                case ("PATCH", "/api/aiden/v1/device/identity"):
                    let name = try XCTUnwrap(try Self.jsonBody(request)["name"] as? String)
                    return Self.response(
                        for: request, status: 200, data: try JSONSerialization.data(withJSONObject: ["name": name]))
                case ("POST", "/api/aiden/v1/device/capabilities"):
                    let asked = try XCTUnwrap(try Self.jsonBody(request)["accepts"] as? [String])
                    accepts.append(asked)
                    let granted = ["server:read", "workspace:read"] + asked
                    return Self.response(
                        for: request, status: 200,
                        data: try JSONSerialization.data(withJSONObject: ["capabilities": granted]))
                default:
                    XCTFail("Unexpected request: \(request.httpMethod ?? "nil") \(request.url?.path ?? "nil")")
                    return Self.response(for: request, status: 500, json: "{}")
                }
            }
            let coordinator = AidenRemoteCoordinator(
                installationStore: store,
                clientFactory: { installation, credential in
                    AidenRemoteClient(endpoint: installation.endpoint, credential: credential, session: session)
                }
            )
            await coordinator.start()

            let label = afterProgressBatch ? "after the progress batch" : "after a grant asked for alone"
            guard case .offline = coordinator.connectionState else {
                return XCTFail("\(label): expected offline, got \(coordinator.connectionState)")
            }
            XCTAssertEqual(
                accepts, [afterProgressBatch ? ["tasks:read"] : ["bot:handoffs"]], "\(label): nothing more is asked for"
            )
            let reloaded = AidenInstallationStore(keychain: keychain)
            XCTAssertEqual(reloaded.installations.map(\.id), ["instance-own"], "\(label): the pairing stays")
            let installation = try XCTUnwrap(reloaded.activeInstallation)
            XCTAssertFalse(installation.deviceCapabilities.contains(.tasksRead), label)
            XCTAssertFalse(installation.deviceCapabilities.contains(.botHandoffs), label)
        }
    }

    /// Contract revision 37: `bot:handoffs` is asked for alone, after the
    /// progress batch, so a Mac that refuses the name (a 400 for the whole
    /// request) cannot cost the device the batch's grants.
    @MainActor
    func testCoordinatorAsksForBotHandoffsInACallOfItsOwnAfterTheProgressBatch() async throws {
        for refused in [false, true] {
            let keychain = AidenRemoteMemoryKeychain()
            let store = AidenInstallationStore(keychain: keychain)
            _ = try store.savePairing(
                makeExchange(
                    instanceId: "instance-handoffs", deviceId: "device-handoffs", credential: "credential-handoffs"),
                trust: makeSystemTrust(),
                name: "Hand-off Mac"
            )
            let session = makeSession()
            var granted = ["server:read", "workspace:read"]
            var accepts: [[String]] = []
            AidenRemoteMockURLProtocol.handler = { request in
                switch (request.httpMethod, request.url?.path) {
                case ("GET", "/api/aiden/v1/server"):
                    let serverObject: [String: Any] = [
                        "protocolVersion": 1,
                        "instanceId": "instance-handoffs",
                        "name": "Hand-off Mac",
                        "appVersion": "1.0.0",
                        "capabilities": granted,
                        "serverCapabilities": ["server:read", "workspace:read", "tasks:read", "bot:handoffs"],
                        "features": ["chat-tasks-v1"],
                        "connectionMode": "lan",
                        "serverTime": "2026-10-20T12:00:00.000Z",
                    ]
                    return Self.response(
                        for: request, status: 200, data: try JSONSerialization.data(withJSONObject: serverObject))
                case ("GET", "/api/aiden/v1/workspaces"):
                    return Self.response(for: request, status: 200, json: "{\"workspaces\":[]}")
                case ("PATCH", "/api/aiden/v1/device/identity"):
                    let name = try XCTUnwrap(try Self.jsonBody(request)["name"] as? String)
                    return Self.response(
                        for: request, status: 200, data: try JSONSerialization.data(withJSONObject: ["name": name]))
                case ("POST", "/api/aiden/v1/device/capabilities"):
                    let asked = try XCTUnwrap(try Self.jsonBody(request)["accepts"] as? [String])
                    accepts.append(asked)
                    if refused, asked.contains("bot:handoffs") {
                        return Self.response(
                            for: request,
                            status: 400,
                            json:
                                #"{"error":{"code":"invalid_request","message":"Unknown capability.","requestId":"request-handoffs","retryable":false}}"#
                        )
                    }
                    granted += asked
                    return Self.response(
                        for: request, status: 200,
                        data: try JSONSerialization.data(withJSONObject: ["capabilities": granted]))
                default:
                    XCTFail("Unexpected request: \(request.httpMethod ?? "nil") \(request.url?.path ?? "nil")")
                    return Self.response(for: request, status: 500, json: "{}")
                }
            }
            let coordinator = AidenRemoteCoordinator(
                installationStore: store,
                clientFactory: { installation, credential in
                    AidenRemoteClient(endpoint: installation.endpoint, credential: credential, session: session)
                }
            )
            await coordinator.start()

            XCTAssertEqual(coordinator.connectionState, .connected, "refused: \(refused)")
            XCTAssertEqual(accepts, [["tasks:read"], ["bot:handoffs"]], "the batch first, then hand-offs alone")
            let installation = try XCTUnwrap(AidenInstallationStore(keychain: keychain).activeInstallation)
            XCTAssertTrue(installation.hasNegotiatedAccess(to: .tasksRead), "a refusal keeps the batch's grants")
            XCTAssertEqual(installation.hasNegotiatedAccess(to: .botHandoffs), !refused)
            XCTAssertEqual(coordinator.server?.supportsBotHandoffs, !refused)
        }
    }

    /// Contract revision 40: a Mac that offers `bot:handoff-notes` is asked
    /// for it with `bot:handoffs`; a Mac on revision 37 is never asked for it,
    /// and once that Mac updates, the device asks for the notes alone.
    /// Revision 43's `bot:handoff-on-mac` rides the same way.
    @MainActor
    func testCoordinatorAsksForBotAccessRequestsInACallOfItsOwnAfterTheProgressBatch() async throws {
        for status in [200, 400, 404] {
            let refused = status != 200
            let keychain = AidenRemoteMemoryKeychain()
            let store = AidenInstallationStore(keychain: keychain)
            _ = try store.savePairing(
                makeExchange(instanceId: "instance-access", deviceId: "device-access", credential: "credential-access"),
                trust: makeSystemTrust(),
                name: "Hand-off Mac"
            )
            let session = makeSession()
            var granted = ["server:read", "workspace:read"]
            var accepts: [[String]] = []
            AidenRemoteMockURLProtocol.handler = { request in
                switch (request.httpMethod, request.url?.path) {
                case ("GET", "/api/aiden/v1/server"):
                    let serverObject: [String: Any] = [
                        "protocolVersion": 1,
                        "instanceId": "instance-access",
                        "name": "Hand-off Mac",
                        "appVersion": "1.0.0",
                        "capabilities": granted,
                        "serverCapabilities": ["server:read", "workspace:read", "tasks:read", "bot:access-requests"],
                        "features": ["chat-tasks-v1"],
                        "connectionMode": "lan",
                        "serverTime": "2026-10-20T12:00:00.000Z",
                    ]
                    return Self.response(
                        for: request, status: 200, data: try JSONSerialization.data(withJSONObject: serverObject))
                case ("GET", "/api/aiden/v1/workspaces"):
                    return Self.response(for: request, status: 200, json: "{\"workspaces\":[]}")
                case ("PATCH", "/api/aiden/v1/device/identity"):
                    let name = try XCTUnwrap(try Self.jsonBody(request)["name"] as? String)
                    return Self.response(
                        for: request, status: 200, data: try JSONSerialization.data(withJSONObject: ["name": name]))
                case ("POST", "/api/aiden/v1/device/capabilities"):
                    let asked = try XCTUnwrap(try Self.jsonBody(request)["accepts"] as? [String])
                    accepts.append(asked)
                    if refused, asked.contains("bot:access-requests") {
                        return Self.response(
                            for: request,
                            status: status,
                            json:
                                #"{"error":{"code":"invalid_request","message":"Unknown capability.","requestId":"request-handoffs","retryable":false}}"#
                        )
                    }
                    granted += asked
                    return Self.response(
                        for: request, status: 200,
                        data: try JSONSerialization.data(withJSONObject: ["capabilities": granted]))
                default:
                    XCTFail("Unexpected request: \(request.httpMethod ?? "nil") \(request.url?.path ?? "nil")")
                    return Self.response(for: request, status: 500, json: "{}")
                }
            }
            let coordinator = AidenRemoteCoordinator(
                installationStore: store,
                clientFactory: { installation, credential in
                    AidenRemoteClient(endpoint: installation.endpoint, credential: credential, session: session)
                }
            )
            await coordinator.start()

            XCTAssertEqual(coordinator.connectionState, .connected, "refused: \(refused)")
            XCTAssertEqual(
                accepts, [["tasks:read"], ["bot:access-requests"]], "the batch first, then access requests alone")
            let installation = try XCTUnwrap(AidenInstallationStore(keychain: keychain).activeInstallation)
            XCTAssertTrue(installation.hasNegotiatedAccess(to: .tasksRead), "a refusal keeps the batch's grants")
            XCTAssertEqual(installation.hasNegotiatedAccess(to: .botAccessRequests), !refused)
            XCTAssertEqual(coordinator.server?.capabilities.contains(.botAccessRequests), !refused)
        }
    }

    @MainActor
    func testCoordinatorNegotiatesPlansAloneAndPreservesOtherGrantsOnOldHosts() async throws {
        for status in [200, 400, 404, 0] {
            let refused = status != 200
            let keychain = AidenRemoteMemoryKeychain()
            let store = AidenInstallationStore(keychain: keychain)
            _ = try store.savePairing(
                makeExchange(instanceId: "instance-access", deviceId: "device-access", credential: "credential-access"),
                trust: makeSystemTrust(),
                name: "Hand-off Mac"
            )
            let session = makeSession()
            var granted = ["server:read", "workspace:read"]
            var accepts: [[String]] = []
            AidenRemoteMockURLProtocol.handler = { request in
                switch (request.httpMethod, request.url?.path) {
                case ("GET", "/api/aiden/v1/server"):
                    let serverObject: [String: Any] = [
                        "protocolVersion": 1,
                        "instanceId": "instance-access",
                        "name": "Hand-off Mac",
                        "appVersion": "1.0.0",
                        "capabilities": granted,
                        "serverCapabilities": ["server:read", "workspace:read", "tasks:read"]
                            + (status == 0 ? [] : ["bot:plans"]),
                        "features": ["chat-tasks-v1"],
                        "connectionMode": "lan",
                        "serverTime": "2026-10-20T12:00:00.000Z",
                    ]
                    return Self.response(
                        for: request, status: 200, data: try JSONSerialization.data(withJSONObject: serverObject))
                case ("GET", "/api/aiden/v1/workspaces"):
                    return Self.response(for: request, status: 200, json: "{\"workspaces\":[]}")
                case ("PATCH", "/api/aiden/v1/device/identity"):
                    let name = try XCTUnwrap(try Self.jsonBody(request)["name"] as? String)
                    return Self.response(
                        for: request, status: 200, data: try JSONSerialization.data(withJSONObject: ["name": name]))
                case ("POST", "/api/aiden/v1/device/capabilities"):
                    let asked = try XCTUnwrap(try Self.jsonBody(request)["accepts"] as? [String])
                    accepts.append(asked)
                    if refused, asked.contains("bot:plans") {
                        return Self.response(
                            for: request,
                            status: status,
                            json:
                                #"{"error":{"code":"invalid_request","message":"Unknown capability.","requestId":"request-handoffs","retryable":false}}"#
                        )
                    }
                    granted += asked
                    return Self.response(
                        for: request, status: 200,
                        data: try JSONSerialization.data(withJSONObject: ["capabilities": granted]))
                default:
                    XCTFail("Unexpected request: \(request.httpMethod ?? "nil") \(request.url?.path ?? "nil")")
                    return Self.response(for: request, status: 500, json: "{}")
                }
            }
            let coordinator = AidenRemoteCoordinator(
                installationStore: store,
                clientFactory: { installation, credential in
                    AidenRemoteClient(endpoint: installation.endpoint, credential: credential, session: session)
                }
            )
            await coordinator.start()

            XCTAssertEqual(coordinator.connectionState, .connected, "refused: \(refused)")
            XCTAssertEqual(
                accepts, status == 0 ? [["tasks:read"]] : [["tasks:read"], ["bot:plans"]],
                "the batch first, then access requests alone")
            let installation = try XCTUnwrap(AidenInstallationStore(keychain: keychain).activeInstallation)
            XCTAssertTrue(installation.hasNegotiatedAccess(to: .tasksRead), "a refusal keeps the batch's grants")
            XCTAssertEqual(installation.hasNegotiatedAccess(to: .botPlans), !refused)
            XCTAssertEqual(coordinator.server?.capabilities.contains(.botPlans), !refused)
        }
    }

    @MainActor
    func testCoordinatorNegotiatesMessagingAccessPlansAllowedAndContinuityAloneWithoutLosingEarlierGrants() async throws
    {
        for status in [200, 400, 404, 0] {
            let refused = status != 200
            let keychain = AidenRemoteMemoryKeychain()
            let store = AidenInstallationStore(keychain: keychain)
            _ = try store.savePairing(
                makeExchange(instanceId: "instance-access", deviceId: "device-access", credential: "credential-access"),
                trust: makeSystemTrust(),
                name: "Hand-off Mac"
            )
            let session = makeSession()
            var granted = ["server:read", "workspace:read"]
            var accepts: [[String]] = []
            let mergedTokens = [
                "bot:watches", "bot:open-work", "bot:routine-models", "bot:peers", "bot:messaging",
                "bot:access-requests", "bot:plans",
            ]
            AidenRemoteMockURLProtocol.handler = { request in
                switch (request.httpMethod, request.url?.path) {
                case ("GET", "/api/aiden/v1/server"):
                    let serverObject: [String: Any] = [
                        "protocolVersion": 1,
                        "instanceId": "instance-access",
                        "name": "Hand-off Mac",
                        "appVersion": "1.0.0",
                        "capabilities": granted,
                        "serverCapabilities": ["server:read", "workspace:read", "tasks:read"] + mergedTokens
                            + (status == 0 ? [] : ["bot:allowed"]),
                        "features": ["chat-tasks-v1"],
                        "connectionMode": "lan",
                        "serverTime": "2026-10-20T12:00:00.000Z",
                    ]
                    return Self.response(
                        for: request, status: 200, data: try JSONSerialization.data(withJSONObject: serverObject))
                case ("GET", "/api/aiden/v1/workspaces"):
                    return Self.response(for: request, status: 200, json: "{\"workspaces\":[]}")
                case ("PATCH", "/api/aiden/v1/device/identity"):
                    let name = try XCTUnwrap(try Self.jsonBody(request)["name"] as? String)
                    return Self.response(
                        for: request, status: 200, data: try JSONSerialization.data(withJSONObject: ["name": name]))
                case ("POST", "/api/aiden/v1/device/capabilities"):
                    let asked = try XCTUnwrap(try Self.jsonBody(request)["accepts"] as? [String])
                    accepts.append(asked)
                    if refused, asked.contains("bot:allowed") {
                        return Self.response(
                            for: request,
                            status: status,
                            json:
                                #"{"error":{"code":"invalid_request","message":"Unknown capability.","requestId":"request-handoffs","retryable":false}}"#
                        )
                    }
                    granted += asked
                    return Self.response(
                        for: request, status: 200,
                        data: try JSONSerialization.data(withJSONObject: ["capabilities": granted]))
                default:
                    XCTFail("Unexpected request: \(request.httpMethod ?? "nil") \(request.url?.path ?? "nil")")
                    return Self.response(for: request, status: 500, json: "{}")
                }
            }
            let coordinator = AidenRemoteCoordinator(
                installationStore: store,
                clientFactory: { installation, credential in
                    AidenRemoteClient(endpoint: installation.endpoint, credential: credential, session: session)
                }
            )
            await coordinator.start()

            XCTAssertEqual(coordinator.connectionState, .connected, "refused: \(refused)")
            XCTAssertEqual(accepts.first, ["tasks:read"])
            if status == 200 {
                // Modern hosts negotiate all advertised opt-ins in one batch.
                XCTAssertEqual(accepts.count, 2, "Expected progress batch + one combined advertised batch")
                XCTAssertEqual(Set(accepts[1]), Set(mergedTokens + ["bot:allowed"]))
            } else if status == 0 {
                XCTAssertEqual(accepts.count, 2)
                XCTAssertEqual(Set(accepts[1]), Set(mergedTokens))
            } else {
                // On 400/404 batch refusal, falls back per-group so every valid token still lands.
                XCTAssertEqual(Set(accepts.dropFirst().flatMap { $0 }), Set(mergedTokens + ["bot:allowed"]))
            }
            for token in mergedTokens {
                XCTAssertTrue(granted.contains(token), "A later refusal must retain \(token)")
                XCTAssertTrue(coordinator.server?.capabilities.contains(AidenRemoteCapability(rawValue: token)) == true)
            }
            let installation = try XCTUnwrap(AidenInstallationStore(keychain: keychain).activeInstallation)
            XCTAssertTrue(installation.hasNegotiatedAccess(to: .tasksRead), "a refusal keeps the batch's grants")
            XCTAssertEqual(installation.hasNegotiatedAccess(to: .botAllowed), !refused)
            XCTAssertEqual(coordinator.server?.capabilities.contains(.botAllowed), !refused)
        }
    }

    /// Contract revision 61: each Bot UX opt-in is asked for alone and only
    /// while the Mac lists it; one refused name leaves every other grant.
    @MainActor
    func testCoordinatorNegotiatesBotUXOptInsAloneAndOnlyWhatTheMacOffers() async throws {
        for status in [200, 400, 404] {
            let refused = status != 200
            let keychain = AidenRemoteMemoryKeychain()
            let store = AidenInstallationStore(keychain: keychain)
            _ = try store.savePairing(
                makeExchange(instanceId: "instance-ux", deviceId: "device-ux", credential: "credential-ux"),
                trust: makeSystemTrust(),
                name: "Bot UX Mac"
            )
            let session = makeSession()
            var granted = ["server:read", "workspace:read"]
            var accepts: [[String]] = []
            // This Mac offers four of the five; `bot:templates` is not listed.
            let offered = ["approval:cards", "approvals:settings", "bot:settings-changes", "bot:suggestions"]
            AidenRemoteMockURLProtocol.handler = { request in
                switch (request.httpMethod, request.url?.path) {
                case ("GET", "/api/aiden/v1/server"):
                    let serverObject: [String: Any] = [
                        "protocolVersion": 1,
                        "instanceId": "instance-ux",
                        "name": "Bot UX Mac",
                        "appVersion": "1.0.0",
                        "capabilities": granted,
                        "serverCapabilities": ["server:read", "workspace:read", "tasks:read"] + offered,
                        "features": ["chat-tasks-v1"],
                        "connectionMode": "lan",
                        "serverTime": "2026-11-13T12:00:00.000Z",
                    ]
                    return Self.response(
                        for: request, status: 200, data: try JSONSerialization.data(withJSONObject: serverObject))
                case ("GET", "/api/aiden/v1/workspaces"):
                    return Self.response(for: request, status: 200, json: "{\"workspaces\":[]}")
                case ("PATCH", "/api/aiden/v1/device/identity"):
                    let name = try XCTUnwrap(try Self.jsonBody(request)["name"] as? String)
                    return Self.response(
                        for: request, status: 200, data: try JSONSerialization.data(withJSONObject: ["name": name]))
                case ("POST", "/api/aiden/v1/device/capabilities"):
                    let asked = try XCTUnwrap(try Self.jsonBody(request)["accepts"] as? [String])
                    accepts.append(asked)
                    if refused, asked.contains("approvals:settings") {
                        return Self.response(
                            for: request,
                            status: status,
                            json:
                                #"{"error":{"code":"invalid_request","message":"Unknown capability.","requestId":"request-ux","retryable":false}}"#
                        )
                    }
                    granted += asked
                    return Self.response(
                        for: request, status: 200,
                        data: try JSONSerialization.data(withJSONObject: ["capabilities": granted]))
                default:
                    XCTFail("Unexpected request: \(request.httpMethod ?? "nil") \(request.url?.path ?? "nil")")
                    return Self.response(for: request, status: 500, json: "{}")
                }
            }
            let coordinator = AidenRemoteCoordinator(
                installationStore: store,
                clientFactory: { installation, credential in
                    AidenRemoteClient(endpoint: installation.endpoint, credential: credential, session: session)
                }
            )
            await coordinator.start()

            XCTAssertEqual(coordinator.connectionState, .connected, "status \(status)")
            XCTAssertEqual(accepts.first, ["tasks:read"])
            if status == 200 {
                XCTAssertEqual(accepts.count, 2, "All offered opt-ins batch into a single request")
                XCTAssertEqual(Set(accepts[1]), Set(offered))
            } else {
                XCTAssertEqual(Set(accepts.dropFirst().flatMap { $0 }), Set(offered))
            }
            XCTAssertFalse(accepts.joined().contains("bot:templates"), "A name the Mac doesn't list is never asked for")

            let installation = try XCTUnwrap(AidenInstallationStore(keychain: keychain).activeInstallation)
            XCTAssertTrue(installation.hasNegotiatedAccess(to: .tasksRead), "a refusal keeps the batch's grants")
            for capability in [AidenRemoteCapability.approvalCards, .botSettingsChanges, .botSuggestions] {
                XCTAssertTrue(
                    installation.hasNegotiatedAccess(to: capability),
                    "status \(status): \(capability.rawValue) survives the refusal")
            }
            XCTAssertEqual(installation.hasNegotiatedAccess(to: .approvalsSettings), !refused)
            XCTAssertFalse(installation.hasNegotiatedAccess(to: .botTemplates))
        }
    }

    /// Contract revision 40: a Mac that offers `bot:handoff-notes` is asked
    /// for it with `bot:handoffs`; a Mac on revision 37 is never asked for it,
    /// and once that Mac updates, the device asks for the notes alone.
    /// Revision 43's `bot:handoff-on-mac` rides the same way.
    @MainActor
    func testCoordinatorAsksForHandoffNotesOnlyFromAMacThatOffersThem() async throws {
        for macUpdates in [false, true] {
            let keychain = AidenRemoteMemoryKeychain()
            let store = AidenInstallationStore(keychain: keychain)
            _ = try store.savePairing(
                makeExchange(instanceId: "instance-notes", deviceId: "device-notes", credential: "credential-notes"),
                trust: makeSystemTrust(),
                name: "Notes Mac"
            )
            let session = makeSession()
            var granted = ["server:read", "workspace:read"]
            var accepts: [[String]] = []
            var offersNotes = !macUpdates
            AidenRemoteMockURLProtocol.handler = { request in
                switch (request.httpMethod, request.url?.path) {
                case ("GET", "/api/aiden/v1/server"):
                    let serverObject: [String: Any] = [
                        "protocolVersion": 1,
                        "instanceId": "instance-notes",
                        "name": "Notes Mac",
                        "appVersion": "1.0.0",
                        "capabilities": granted,
                        "serverCapabilities": ["server:read", "workspace:read", "tasks:read", "bot:handoffs"]
                            + (offersNotes ? ["bot:handoff-notes", "bot:handoff-on-mac"] : []),
                        "features": ["chat-tasks-v1"],
                        "connectionMode": "lan",
                        "serverTime": "2026-10-26T12:00:00.000Z",
                    ]
                    return Self.response(
                        for: request, status: 200, data: try JSONSerialization.data(withJSONObject: serverObject))
                case ("GET", "/api/aiden/v1/workspaces"):
                    return Self.response(for: request, status: 200, json: "{\"workspaces\":[]}")
                case ("PATCH", "/api/aiden/v1/device/identity"):
                    let name = try XCTUnwrap(try Self.jsonBody(request)["name"] as? String)
                    return Self.response(
                        for: request, status: 200, data: try JSONSerialization.data(withJSONObject: ["name": name]))
                case ("POST", "/api/aiden/v1/device/capabilities"):
                    let asked = try XCTUnwrap(try Self.jsonBody(request)["accepts"] as? [String])
                    accepts.append(asked)
                    granted += asked.filter { !granted.contains($0) }
                    return Self.response(
                        for: request, status: 200,
                        data: try JSONSerialization.data(withJSONObject: ["capabilities": granted]))
                default:
                    XCTFail("Unexpected request: \(request.httpMethod ?? "nil") \(request.url?.path ?? "nil")")
                    return Self.response(for: request, status: 500, json: "{}")
                }
            }
            let connect: @MainActor () async -> Void = {
                let coordinator = AidenRemoteCoordinator(
                    installationStore: AidenInstallationStore(keychain: keychain),
                    clientFactory: { installation, credential in
                        AidenRemoteClient(endpoint: installation.endpoint, credential: credential, session: session)
                    }
                )
                await coordinator.start()
                XCTAssertEqual(coordinator.connectionState, .connected, "macUpdates: \(macUpdates)")
            }
            await connect()
            if macUpdates {
                XCTAssertEqual(
                    accepts, [["tasks:read"], ["bot:handoffs"]], "a revision 37 Mac is never asked for notes")
                let before = try XCTUnwrap(AidenInstallationStore(keychain: keychain).activeInstallation)
                XCTAssertFalse(aidenBotSessionFeedGrants(before).contains(.botHandoffNotes))
                offersNotes = true
                accepts = []
                await connect()
                XCTAssertEqual(
                    accepts, [["bot:handoff-notes", "bot:handoff-on-mac"]],
                    "after the update, only the notes and on-Mac steps are missing")
            } else {
                XCTAssertEqual(
                    accepts, [["tasks:read"], ["bot:handoffs", "bot:handoff-notes", "bot:handoff-on-mac"]],
                    "notes ride with hand-offs")
            }
            let installation = try XCTUnwrap(AidenInstallationStore(keychain: keychain).activeInstallation)
            XCTAssertTrue(installation.hasNegotiatedAccess(to: .botHandoffs))
            XCTAssertTrue(installation.hasNegotiatedAccess(to: .botHandoffNotes))
            XCTAssertTrue(installation.hasNegotiatedAccess(to: .botHandoffOnMac))
            XCTAssertTrue(
                aidenBotSessionFeedGrants(installation).contains(.botHandoffNotes),
                "a Bot chat reopens its feed once the notes are granted"
            )
        }
    }

    /// Contract revision 45: `bot:images` is asked for alone, after the other
    /// opt-ins, only from a Mac that offers it, and a Bot chat reopens its feed
    /// once it is granted.
    @MainActor
    func testCoordinatorAsksForBotImagesAloneFromAMacThatOffersThem() async throws {
        for offered in [false, true] {
            let keychain = AidenRemoteMemoryKeychain()
            let store = AidenInstallationStore(keychain: keychain)
            _ = try store.savePairing(
                makeExchange(instanceId: "instance-images", deviceId: "device-images", credential: "credential-images"),
                trust: makeSystemTrust(),
                name: "Images Mac"
            )
            let session = makeSession()
            var granted = ["server:read", "workspace:read"]
            var accepts: [[String]] = []
            AidenRemoteMockURLProtocol.handler = { request in
                switch (request.httpMethod, request.url?.path) {
                case ("GET", "/api/aiden/v1/server"):
                    let serverObject: [String: Any] = [
                        "protocolVersion": 1,
                        "instanceId": "instance-images",
                        "name": "Images Mac",
                        "appVersion": "1.0.0",
                        "capabilities": granted,
                        "serverCapabilities": ["server:read", "workspace:read", "tasks:read"]
                            + (offered ? ["bot:images"] : []),
                        "features": ["chat-tasks-v1"],
                        "connectionMode": "lan",
                        "serverTime": "2026-10-27T12:00:00.000Z",
                    ]
                    return Self.response(
                        for: request, status: 200, data: try JSONSerialization.data(withJSONObject: serverObject))
                case ("GET", "/api/aiden/v1/workspaces"):
                    return Self.response(for: request, status: 200, json: "{\"workspaces\":[]}")
                case ("PATCH", "/api/aiden/v1/device/identity"):
                    let name = try XCTUnwrap(try Self.jsonBody(request)["name"] as? String)
                    return Self.response(
                        for: request, status: 200, data: try JSONSerialization.data(withJSONObject: ["name": name]))
                case ("POST", "/api/aiden/v1/device/capabilities"):
                    let asked = try XCTUnwrap(try Self.jsonBody(request)["accepts"] as? [String])
                    accepts.append(asked)
                    granted += asked.filter { !granted.contains($0) }
                    return Self.response(
                        for: request, status: 200,
                        data: try JSONSerialization.data(withJSONObject: ["capabilities": granted]))
                default:
                    XCTFail("Unexpected request: \(request.httpMethod ?? "nil") \(request.url?.path ?? "nil")")
                    return Self.response(for: request, status: 500, json: "{}")
                }
            }
            let coordinator = AidenRemoteCoordinator(
                installationStore: store,
                clientFactory: { installation, credential in
                    AidenRemoteClient(endpoint: installation.endpoint, credential: credential, session: session)
                }
            )
            await coordinator.start()
            XCTAssertEqual(coordinator.connectionState, .connected, "offered: \(offered)")
            XCTAssertEqual(accepts, offered ? [["tasks:read"], ["bot:images"]] : [["tasks:read"]])
            let installation = try XCTUnwrap(AidenInstallationStore(keychain: keychain).activeInstallation)
            XCTAssertEqual(installation.hasNegotiatedAccess(to: .botImages), offered)
            XCTAssertEqual(aidenBotSessionFeedGrants(installation).contains(.botImages), offered)
        }
    }

    /// Contract revision 49: `chat:jobs` is asked for alone, after the other
    /// opt-ins, only from a Mac that offers it, and the phone keeps the grant.
    @MainActor
    func testCoordinatorAsksForChatJobsAloneFromAMacThatOffersThem() async throws {
        for offered in [false, true] {
            let keychain = AidenRemoteMemoryKeychain()
            let store = AidenInstallationStore(keychain: keychain)
            _ = try store.savePairing(
                makeExchange(instanceId: "instance-jobs", deviceId: "device-jobs", credential: "credential-jobs"),
                trust: makeSystemTrust(),
                name: "Jobs Mac"
            )
            let session = makeSession()
            var granted = ["server:read", "workspace:read"]
            var accepts: [[String]] = []
            AidenRemoteMockURLProtocol.handler = { request in
                switch (request.httpMethod, request.url?.path) {
                case ("GET", "/api/aiden/v1/server"):
                    let serverObject: [String: Any] = [
                        "protocolVersion": 1,
                        "instanceId": "instance-jobs",
                        "name": "Jobs Mac",
                        "appVersion": "1.0.0",
                        "capabilities": granted,
                        "serverCapabilities": ["server:read", "workspace:read", "tasks:read"]
                            + (offered ? ["chat:jobs"] : []),
                        "features": ["chat-tasks-v1"],
                        "connectionMode": "lan",
                        "serverTime": "2026-10-27T12:00:00.000Z",
                    ]
                    return Self.response(
                        for: request, status: 200, data: try JSONSerialization.data(withJSONObject: serverObject))
                case ("GET", "/api/aiden/v1/workspaces"):
                    return Self.response(for: request, status: 200, json: "{\"workspaces\":[]}")
                case ("PATCH", "/api/aiden/v1/device/identity"):
                    let name = try XCTUnwrap(try Self.jsonBody(request)["name"] as? String)
                    return Self.response(
                        for: request, status: 200, data: try JSONSerialization.data(withJSONObject: ["name": name]))
                case ("POST", "/api/aiden/v1/device/capabilities"):
                    let asked = try XCTUnwrap(try Self.jsonBody(request)["accepts"] as? [String])
                    accepts.append(asked)
                    granted += asked.filter { !granted.contains($0) }
                    return Self.response(
                        for: request, status: 200,
                        data: try JSONSerialization.data(withJSONObject: ["capabilities": granted]))
                default:
                    XCTFail("Unexpected request: \(request.httpMethod ?? "nil") \(request.url?.path ?? "nil")")
                    return Self.response(for: request, status: 500, json: "{}")
                }
            }
            let coordinator = AidenRemoteCoordinator(
                installationStore: store,
                clientFactory: { installation, credential in
                    AidenRemoteClient(endpoint: installation.endpoint, credential: credential, session: session)
                }
            )
            await coordinator.start()
            XCTAssertEqual(coordinator.connectionState, .connected, "offered: \(offered)")
            XCTAssertEqual(accepts, offered ? [["tasks:read"], ["chat:jobs"]] : [["tasks:read"]])
            let installation = try XCTUnwrap(AidenInstallationStore(keychain: keychain).activeInstallation)
            XCTAssertEqual(installation.hasNegotiatedAccess(to: .chatJobs), offered)
            XCTAssertEqual(coordinator.server?.capabilities.contains(.chatJobs), offered)
        }
    }

    /// Contract revision 50: `attachments:raw` is asked for alone, after the other
    /// opt-ins, only from a Mac that offers it, and the phone keeps the grant.
    @MainActor
    func testCoordinatorAsksForRawUploadsAloneFromAMacThatOffersThem() async throws {
        for offered in [false, true] {
            let keychain = AidenRemoteMemoryKeychain()
            let store = AidenInstallationStore(keychain: keychain)
            _ = try store.savePairing(
                makeExchange(instanceId: "instance-raw", deviceId: "device-raw", credential: "credential-raw"),
                trust: makeSystemTrust(),
                name: "Raw Mac"
            )
            let session = makeSession()
            var granted = ["server:read", "workspace:read"]
            var accepts: [[String]] = []
            AidenRemoteMockURLProtocol.handler = { request in
                switch (request.httpMethod, request.url?.path) {
                case ("GET", "/api/aiden/v1/server"):
                    let serverObject: [String: Any] = [
                        "protocolVersion": 1,
                        "instanceId": "instance-raw",
                        "name": "Raw Mac",
                        "appVersion": "1.0.0",
                        "capabilities": granted,
                        "serverCapabilities": ["server:read", "workspace:read", "tasks:read"]
                            + (offered ? ["attachments:raw"] : []),
                        "features": ["chat-tasks-v1"],
                        "connectionMode": "lan",
                        "serverTime": "2026-10-27T12:00:00.000Z",
                    ]
                    return Self.response(
                        for: request, status: 200, data: try JSONSerialization.data(withJSONObject: serverObject))
                case ("GET", "/api/aiden/v1/workspaces"):
                    return Self.response(for: request, status: 200, json: "{\"workspaces\":[]}")
                case ("PATCH", "/api/aiden/v1/device/identity"):
                    let name = try XCTUnwrap(try Self.jsonBody(request)["name"] as? String)
                    return Self.response(
                        for: request, status: 200, data: try JSONSerialization.data(withJSONObject: ["name": name]))
                case ("POST", "/api/aiden/v1/device/capabilities"):
                    let asked = try XCTUnwrap(try Self.jsonBody(request)["accepts"] as? [String])
                    accepts.append(asked)
                    granted += asked.filter { !granted.contains($0) }
                    return Self.response(
                        for: request, status: 200,
                        data: try JSONSerialization.data(withJSONObject: ["capabilities": granted]))
                default:
                    XCTFail("Unexpected request: \(request.httpMethod ?? "nil") \(request.url?.path ?? "nil")")
                    return Self.response(for: request, status: 500, json: "{}")
                }
            }
            let coordinator = AidenRemoteCoordinator(
                installationStore: store,
                clientFactory: { installation, credential in
                    AidenRemoteClient(endpoint: installation.endpoint, credential: credential, session: session)
                }
            )
            await coordinator.start()
            XCTAssertEqual(coordinator.connectionState, .connected, "offered: \(offered)")
            XCTAssertEqual(accepts, offered ? [["tasks:read"], ["attachments:raw"]] : [["tasks:read"]])
            let installation = try XCTUnwrap(AidenInstallationStore(keychain: keychain).activeInstallation)
            XCTAssertEqual(installation.hasNegotiatedAccess(to: .attachmentsRaw), offered)
            XCTAssertEqual(coordinator.server?.capabilities.contains(.attachmentsRaw), offered)
        }
    }

    /// Contract revision 39: `schedule:cards` is asked for only when the Mac
    /// offers it, alone and after every other opt-in, and a Mac that answers
    /// 400 or 404 leaves the device's other grants in place.
    @MainActor
    func testCoordinatorAsksForScheduleCardsAloneAfterTheOtherOptIns() async throws {
        for outcome in ["not offered", "granted", "400", "404"] {
            let keychain = AidenRemoteMemoryKeychain()
            let store = AidenInstallationStore(keychain: keychain)
            _ = try store.savePairing(
                makeExchange(instanceId: "instance-cards", deviceId: "device-cards", credential: "credential-cards"),
                trust: makeSystemTrust(),
                name: "Card Mac"
            )
            let session = makeSession()
            var offered = ["server:read", "workspace:read", "tasks:read", "bot:handoffs"]
            if outcome != "not offered" { offered.append("schedule:cards") }
            var granted = ["server:read", "workspace:read"]
            var accepts: [[String]] = []
            AidenRemoteMockURLProtocol.handler = { request in
                switch (request.httpMethod, request.url?.path) {
                case ("GET", "/api/aiden/v1/server"):
                    let serverObject: [String: Any] = [
                        "protocolVersion": 1,
                        "instanceId": "instance-cards",
                        "name": "Card Mac",
                        "appVersion": "1.0.0",
                        "capabilities": granted,
                        "serverCapabilities": offered,
                        "features": ["chat-tasks-v1"],
                        "connectionMode": "lan",
                        "serverTime": "2026-10-22T12:00:00.000Z",
                    ]
                    return Self.response(
                        for: request, status: 200, data: try JSONSerialization.data(withJSONObject: serverObject))
                case ("GET", "/api/aiden/v1/workspaces"):
                    return Self.response(for: request, status: 200, json: "{\"workspaces\":[]}")
                case ("PATCH", "/api/aiden/v1/device/identity"):
                    let name = try XCTUnwrap(try Self.jsonBody(request)["name"] as? String)
                    return Self.response(
                        for: request, status: 200, data: try JSONSerialization.data(withJSONObject: ["name": name]))
                case ("POST", "/api/aiden/v1/device/capabilities"):
                    let asked = try XCTUnwrap(try Self.jsonBody(request)["accepts"] as? [String])
                    accepts.append(asked)
                    if asked.contains("schedule:cards"), outcome == "400" || outcome == "404" {
                        let code = outcome == "400" ? "invalid_request" : "not_found"
                        return Self.response(
                            for: request,
                            status: Int(outcome)!,
                            json:
                                #"{"error":{"code":"\#(code)","message":"Not offered.","requestId":"request-cards","retryable":false}}"#
                        )
                    }
                    granted += asked
                    return Self.response(
                        for: request, status: 200,
                        data: try JSONSerialization.data(withJSONObject: ["capabilities": granted]))
                default:
                    XCTFail("Unexpected request: \(request.httpMethod ?? "nil") \(request.url?.path ?? "nil")")
                    return Self.response(for: request, status: 500, json: "{}")
                }
            }
            let coordinator = AidenRemoteCoordinator(
                installationStore: store,
                clientFactory: { installation, credential in
                    AidenRemoteClient(endpoint: installation.endpoint, credential: credential, session: session)
                }
            )
            await coordinator.start()

            XCTAssertEqual(coordinator.connectionState, .connected, outcome)
            let expectedAccepts: [[String]] =
                switch outcome {
                case "not offered":
                    [["tasks:read"], ["bot:handoffs"]]
                case "granted":
                    [["tasks:read"], ["bot:handoffs", "schedule:cards"]]
                default:
                    // Batched opt-in call fails on `schedule:cards`, then falls back
                    // per-group so `bot:handoffs` is still granted without losing it.
                    [["tasks:read"], ["bot:handoffs", "schedule:cards"], ["bot:handoffs"], ["schedule:cards"]]
                }
            XCTAssertEqual(accepts, expectedAccepts, outcome)
            let installation = try XCTUnwrap(AidenInstallationStore(keychain: keychain).activeInstallation)
            XCTAssertTrue(installation.hasNegotiatedAccess(to: .tasksRead), outcome)
            XCTAssertTrue(installation.hasNegotiatedAccess(to: .botHandoffs), outcome)
            XCTAssertEqual(installation.hasNegotiatedAccess(to: .scheduleCards), outcome == "granted", outcome)
        }
    }

    @MainActor
    func testSuccessfulStagedPairingPersistsNegotiatedBotSupportBeforeConnecting() async throws {
        let keychain = AidenRemoteMemoryKeychain()
        let store = AidenInstallationStore(keychain: keychain)
        let exchange = makeExchange(
            instanceId: "instance-1",
            deviceId: "device-bot-aware",
            credential: String(repeating: "B", count: 43),
            capabilities: [.serverRead, .workspaceRead, .botRead, .botWrite]
        )
        let payload = makePairingPayload(
            bootstrap: makeBootstrap(now: Date(timeIntervalSince1970: 1_787_100_000))
        )
        let session = makeSession()
        AidenRemoteMockURLProtocol.handler = { request in
            switch request.url?.path {
            case "/api/aiden/v1/server":
                return Self.response(
                    for: request,
                    status: 200,
                    json: """
                        {"protocolVersion":1,"instanceId":"instance-1","name":"Bot Mac",
                        "appVersion":"1.0.0",
                        "capabilities":["server:read","workspace:read","bot:read","bot:write"],
                        "serverCapabilities":["server:read","workspace:read","bot:read","bot:write"],
                        "connectionMode":"lan","serverTime":"2026-08-19T07:00:00.000Z"}
                        """
                )
            case "/api/aiden/v1/workspaces":
                return Self.response(for: request, status: 200, json: "{\"workspaces\":[]}")
            default:
                XCTFail("Unexpected staged-pairing request: \(request.url?.path ?? "nil")")
                return Self.response(for: request, status: 500, json: "{}")
            }
        }
        let coordinator = AidenRemoteCoordinator(
            installationStore: store,
            clientFactory: { installation, credential in
                AidenRemoteClient(
                    endpoint: installation.endpoint,
                    credential: credential,
                    session: session
                )
            }
        )

        try await coordinator.activatePairing(payload: payload, exchange: exchange)

        XCTAssertEqual(coordinator.connectionState, .connected)
        let active = try XCTUnwrap(store.activeInstallation)
        XCTAssertEqual(active.deviceCapabilities, exchange.capabilities)
        XCTAssertEqual(active.serverCapabilities, exchange.capabilities)
        XCTAssertTrue(active.isBotsEligible)
        XCTAssertTrue(active.canWriteBots)

        let restored = try XCTUnwrap(AidenInstallationStore(keychain: keychain).activeInstallation)
        XCTAssertEqual(restored.deviceCapabilities, exchange.capabilities)
        XCTAssertEqual(restored.serverCapabilities, exchange.capabilities)
        XCTAssertTrue(restored.isBotsEligible)
    }

    @MainActor
    func testFailedStagedPairingCannotReplaceTheWorkingInstallation() async throws {
        let keychain = AidenRemoteMemoryKeychain()
        let store = AidenInstallationStore(keychain: keychain)
        let previousExchange = makeExchange(
            instanceId: "instance-1",
            deviceId: "device-working",
            credential: "credential-working"
        )
        let previousInstallation = try store.savePairing(
            previousExchange,
            trust: makeSystemTrust(),
            name: "Working Mac"
        )
        let stagedExchange = makeExchange(
            instanceId: "instance-1",
            deviceId: "device-staged",
            credential: "credential-staged"
        )
        let payload = makePairingPayload(
            bootstrap: makeBootstrap(now: Date(timeIntervalSince1970: 1_787_100_000))
        )
        let session = makeSession()
        AidenRemoteMockURLProtocol.handler = { request in
            switch request.url?.path {
            case "/api/aiden/v1/server":
                return Self.response(
                    for: request,
                    status: 200,
                    json: """
                        {"protocolVersion":1,"instanceId":"instance-impostor","name":"Wrong Mac",
                        "appVersion":"1.0.0","capabilities":["server:read","workspace:read"],
                        "connectionMode":"lan","serverTime":"2026-08-19T07:00:00.000Z"}
                        """
                )
            case "/api/aiden/v1/workspaces":
                return Self.response(for: request, status: 200, json: "{\"workspaces\":[]}")
            default:
                XCTFail("Unexpected staged-pairing request: \(request.url?.path ?? "nil")")
                return Self.response(for: request, status: 500, json: "{}")
            }
        }
        let coordinator = AidenRemoteCoordinator(
            installationStore: store,
            clientFactory: { installation, credential in
                AidenRemoteClient(endpoint: installation.endpoint, credential: credential, session: session)
            }
        )

        do {
            try await coordinator.activatePairing(payload: payload, exchange: stagedExchange)
            XCTFail("A staged Mac with a mismatched authenticated identity was promoted.")
        } catch {
            XCTAssertEqual(error as? AidenRemoteContractError, .invalidPairingExchange)
        }

        let active = try XCTUnwrap(store.activeInstallation)
        XCTAssertEqual(active.deviceId, previousInstallation.deviceId)
        XCTAssertEqual(active.credentialScope, previousInstallation.credentialScope)
        XCTAssertEqual(try store.credential(for: active), previousExchange.credential)
        XCTAssertFalse(keychain.scoped.values.contains(stagedExchange.credential))
    }

    @MainActor
    func testRejectedWorkspaceRemovalReconcilesWithoutLosingDeviceArchiveState() async throws {
        let keychain = AidenRemoteMemoryKeychain()
        let store = AidenInstallationStore(keychain: keychain)
        _ = try store.savePairing(
            makeExchange(instanceId: "instance-1", deviceId: "device-1", credential: "credential-one"),
            trust: makeSystemTrust(),
            name: "Home Mac"
        )
        let suiteName = "AidenRejectedRemovalArchiveTests.\(UUID().uuidString)"
        let defaults = try XCTUnwrap(UserDefaults(suiteName: suiteName))
        defer { defaults.removePersistentDomain(forName: suiteName) }
        let archiveStore = AidenWorkspaceArchiveStore(defaults: defaults)
        archiveStore.archive(workspaceID: "workspace-a", instanceID: "instance-1")

        let session = makeSession()
        AidenRemoteMockURLProtocol.handler = { request in
            switch (request.httpMethod, request.url?.path) {
            case ("GET", "/api/aiden/v1/server"):
                return Self.response(
                    for: request,
                    status: 200,
                    json: """
                        {"protocolVersion":1,"instanceId":"instance-1","name":"Home Mac",
                        "appVersion":"1.0.0","capabilities":["server:read","workspace:read","workspace:manage"],
                        "connectionMode":"lan","serverTime":"2026-08-19T07:00:00.000Z"}
                        """
                )
            case ("GET", "/api/aiden/v1/workspaces"):
                return Self.response(
                    for: request,
                    status: 200,
                    json: """
                        {"workspaces":[
                        {"id":"workspace-a","name":"Archive Me","permission":"ask","hasFolder":true,
                        "isManagedWorktree":false,"createdAt":"2026-08-19T07:00:00.000Z",
                        "updatedAt":"2026-08-19T07:01:00.000Z","revision":"rev-current"},
                        {"id":"workspace-b","name":"Keep Me","permission":"ask","hasFolder":true,
                        "isManagedWorktree":false,"createdAt":"2026-08-19T07:00:00.000Z",
                        "updatedAt":"2026-08-19T07:01:00.000Z","revision":"rev-b"}]}
                        """
                )
            case ("DELETE", "/api/aiden/v1/workspaces/workspace-a"):
                return Self.response(
                    for: request,
                    status: 409,
                    json: """
                        {"error":{"code":"revision_conflict","message":"The workspace changed.",
                        "requestId":"request-conflict","retryable":false}}
                        """
                )
            default:
                XCTFail(
                    "Unexpected rejected-removal request: \(request.httpMethod ?? "nil") \(request.url?.path ?? "nil")")
                return Self.response(for: request, status: 500, json: "{}")
            }
        }

        let coordinator = AidenRemoteCoordinator(
            installationStore: store,
            workspaceArchiveStore: archiveStore,
            clientFactory: { installation, credential in
                AidenRemoteClient(endpoint: installation.endpoint, credential: credential, session: session)
            }
        )
        await coordinator.start()
        let workspace = try XCTUnwrap(coordinator.workspaces.first(where: { $0.id == "workspace-a" }))

        let removalOutcome = await coordinator.removeWorkspaceOutcome(workspace)
        XCTAssertTrue(removalOutcome.isDefinitiveFailure)
        XCTAssertNil(removalOutcome.value)
        XCTAssertTrue(coordinator.workspaces.contains(where: { $0.id == workspace.id }))
        XCTAssertTrue(archiveStore.isArchived(workspaceID: workspace.id, instanceID: "instance-1"))
        XCTAssertEqual(coordinator.connectionState, .connected)
        XCTAssertEqual(coordinator.workspaceSnapshotRevision, 2)
        XCTAssertEqual(coordinator.presentedError, "The workspace changed.")
    }

    @MainActor
    func testAuthoritativeEmptyWorkspaceSnapshotPrunesStaleDeviceArchives() async throws {
        let keychain = AidenRemoteMemoryKeychain()
        let store = AidenInstallationStore(keychain: keychain)
        _ = try store.savePairing(
            makeExchange(instanceId: "instance-empty", deviceId: "device-empty", credential: "credential-empty"),
            trust: makeSystemTrust(),
            name: "Empty Mac"
        )
        let suiteName = "AidenEmptySnapshotArchiveTests.\(UUID().uuidString)"
        let defaults = try XCTUnwrap(UserDefaults(suiteName: suiteName))
        defer { defaults.removePersistentDomain(forName: suiteName) }
        let archiveStore = AidenWorkspaceArchiveStore(defaults: defaults)
        archiveStore.archive(workspaceID: "stale", instanceID: "instance-empty")

        let session = makeSession()
        AidenRemoteMockURLProtocol.handler = { request in
            if request.url?.path == "/api/aiden/v1/server" {
                return Self.response(
                    for: request,
                    status: 200,
                    json: """
                        {"protocolVersion":1,"instanceId":"instance-empty","name":"Empty Mac",
                        "appVersion":"1.0.0","capabilities":["server:read","workspace:read"],
                        "connectionMode":"lan","serverTime":"2026-08-19T07:00:00.000Z"}
                        """
                )
            }
            return Self.response(for: request, status: 200, json: "{\"workspaces\":[]}")
        }
        let coordinator = AidenRemoteCoordinator(
            installationStore: store,
            workspaceArchiveStore: archiveStore,
            clientFactory: { installation, credential in
                AidenRemoteClient(endpoint: installation.endpoint, credential: credential, session: session)
            }
        )

        await coordinator.start()

        XCTAssertEqual(coordinator.workspaceSnapshotRevision, 1)
        XCTAssertEqual(archiveStore.archivedWorkspaceIDs(for: "instance-empty"), [])
    }

    @MainActor
    func testSlowerPreviousInstallationLoadCannotOverwriteNewActiveMac() async throws {
        let keychain = AidenRemoteMemoryKeychain()
        let store = AidenInstallationStore(keychain: keychain)
        _ = try store.savePairing(
            makeExchange(instanceId: "instance-1", deviceId: "device-1", credential: "credential-one"),
            trust: makeSystemTrust(),
            name: "Slow Mac"
        )
        _ = try store.savePairing(
            makeExchange(instanceId: "instance-2", deviceId: "device-2", credential: "credential-two"),
            trust: makeSystemTrust(),
            name: "Fast Mac"
        )
        try store.setActive("instance-1")

        let session = makeSession()
        AidenRemoteMockURLProtocol.handler = { request in
            let isSlowMac = request.value(forHTTPHeaderField: "Authorization") == "Bearer credential-one"
            let instanceID = isSlowMac ? "instance-1" : "instance-2"
            if request.url?.path == "/api/aiden/v1/server" {
                return Self.response(
                    for: request,
                    status: 200,
                    json: """
                        {"protocolVersion":1,"instanceId":"\(instanceID)","name":"\(isSlowMac ? "Slow Mac" : "Fast Mac")",
                        "appVersion":"1.0.0","capabilities":["server:read","workspace:read"],
                        "connectionMode":"lan","serverTime":"2026-08-19T07:00:00.000Z"}
                        """
                )
            }
            if isSlowMac { Thread.sleep(forTimeInterval: 0.2) }
            return Self.response(
                for: request,
                status: 200,
                json: """
                    {"workspaces":[{"id":"workspace-\(instanceID)","name":"Workspace \(instanceID)",
                    "permission":"ask","hasFolder":false,"isManagedWorktree":false,
                    "createdAt":"2026-08-19T07:00:00.000Z","updatedAt":"2026-08-19T07:00:00.000Z",
                    "revision":"rev-\(instanceID)"}]}
                    """
            )
        }
        let coordinator = AidenRemoteCoordinator(
            installationStore: store,
            clientFactory: { installation, credential in
                AidenRemoteClient(endpoint: installation.endpoint, credential: credential, session: session)
            }
        )
        let slowLoad = Task { await coordinator.connectActiveInstallation() }
        try await Task.sleep(for: .milliseconds(25))
        let firstActivation = try coordinator.requestContext()
        await coordinator.switchInstallation(to: "instance-2")
        await slowLoad.value

        XCTAssertEqual(coordinator.defaultInstanceId, "instance-2")
        XCTAssertEqual(coordinator.server?.instanceId, "instance-2")
        XCTAssertEqual(coordinator.workspaces.map(\.id), ["workspace-instance-2"])
        XCTAssertEqual(coordinator.connectionState, .connected)
        XCTAssertThrowsError(try coordinator.requestContext(for: "instance-1")) { error in
            guard case AidenRemoteClientError.installationChanged = error else {
                return XCTFail("A stale feature must not borrow the newly active Mac client.")
            }
        }

        await coordinator.switchInstallation(to: "instance-1")
        XCTAssertFalse(
            coordinator.isCurrent(firstActivation), "A -> B -> A must invalidate the first A activation lease.")
        XCTAssertThrowsError(try coordinator.remoteClient(for: firstActivation)) { error in
            guard case AidenRemoteClientError.installationChanged = error else {
                return XCTFail("An ABA-stale feature must not regain access to the current Mac client.")
            }
        }
    }

    @MainActor
    func testStaleFolderBrowserLeaseNeverSendsOpaqueLocationToAnotherMacOrABAActivation() async throws {
        let keychain = AidenRemoteMemoryKeychain()
        let store = AidenInstallationStore(keychain: keychain)
        _ = try store.savePairing(
            makeExchange(instanceId: "instance-1", deviceId: "device-1", credential: "credential-one"),
            trust: makeSystemTrust(),
            name: "First Mac"
        )
        _ = try store.savePairing(
            makeExchange(instanceId: "instance-2", deviceId: "device-2", credential: "credential-two"),
            trust: makeSystemTrust(),
            name: "Second Mac"
        )
        try store.setActive("instance-1")
        let session = makeSession()
        var browserRequests = 0
        var scheduledRequests = 0
        AidenRemoteMockURLProtocol.handler = { request in
            let instanceID =
                request.value(forHTTPHeaderField: "Authorization") == "Bearer credential-one"
                ? "instance-1" : "instance-2"
            if request.url?.path.contains("/browser/") == true {
                browserRequests += 1
                return Self.response(for: request, status: 500, json: "{}")
            }
            if request.url?.path.contains("/scheduled-tasks") == true {
                scheduledRequests += 1
                return Self.response(for: request, status: 500, json: "{}")
            }
            if request.url?.path == "/api/aiden/v1/server" {
                return Self.response(
                    for: request, status: 200,
                    json: """
                        {"protocolVersion":1,"instanceId":"\(instanceID)","name":"Mac",
                        "appVersion":"1.0","capabilities":["server:read","workspace:read","workspace:browse","workspace:manage"],
                        "connectionMode":"lan","serverTime":"2026-08-19T07:00:00.000Z"}
                        """)
            }
            return Self.response(for: request, status: 200, json: "{\"workspaces\":[]}")
        }
        let coordinator = AidenRemoteCoordinator(
            installationStore: store,
            clientFactory: { installation, credential in
                AidenRemoteClient(endpoint: installation.endpoint, credential: credential, session: session)
            }
        )
        await coordinator.start()
        let firstLease = try coordinator.requestContext()
        let retainedScheduledModel = AidenScheduledTasksModel(coordinator: coordinator)
        var staleDraft = AidenScheduledTaskDraft()
        staleDraft.name = "Must stay on First Mac"
        staleDraft.schedule = "0 9 * * *"
        staleDraft.prompt = "Run the stale draft"
        await coordinator.switchInstallation(to: "instance-2")
        XCTAssertFalse(retainedScheduledModel.isConnected)
        await retainedScheduledModel.loadScripts(workspaceId: nil)
        let savedOnSecondMac = await retainedScheduledModel.save(staleDraft, replacing: nil)
        XCTAssertFalse(savedOnSecondMac)
        let afterSwitch = await coordinator.createSelectedFolderWorkspace(
            context: firstLease,
            location: "loc_AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA",
            name: nil
        )
        XCTAssertNil(afterSwitch)
        await coordinator.switchInstallation(to: "instance-1")
        XCTAssertFalse(retainedScheduledModel.isConnected)
        await retainedScheduledModel.loadScripts(workspaceId: nil)
        let savedAfterABA = await retainedScheduledModel.save(staleDraft, replacing: nil)
        XCTAssertFalse(savedAfterABA)
        let afterABA = await coordinator.createSelectedFolderWorkspace(
            context: firstLease,
            location: "loc_AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA",
            name: nil
        )
        XCTAssertNil(afterABA)
        XCTAssertEqual(browserRequests, 0)
        XCTAssertEqual(scheduledRequests, 0)
    }

    @MainActor
    func testCoordinatorRevocationRemovesOnlyAffectedInstallationAndConnectsNextMac() async throws {
        let keychain = AidenRemoteMemoryKeychain()
        let store = AidenInstallationStore(keychain: keychain)
        let cacheRoot = FileManager.default.temporaryDirectory
            .appending(path: "aiden-revocation-cache-\(UUID().uuidString)", directoryHint: .isDirectory)
        defer { try? FileManager.default.removeItem(at: cacheRoot) }
        let chatCache = AidenChatCache(root: cacheRoot.appending(path: "chats"))
        let scheduledCache = AidenScheduledTaskCache(root: cacheRoot.appending(path: "schedules"))
        let environmentCache = AidenWorkspaceEnvironmentCache(
            directory: cacheRoot.appending(path: "environment")
        )
        let suiteName = "AidenRevocationArchiveTests.\(UUID().uuidString)"
        let defaults = try XCTUnwrap(UserDefaults(suiteName: suiteName))
        defer { defaults.removePersistentDomain(forName: suiteName) }
        let archiveStore = AidenWorkspaceArchiveStore(defaults: defaults)
        let first = makeExchange(
            instanceId: "instance-1",
            deviceId: "device-1",
            credential: "credential-one"
        )
        let second = makeExchange(
            instanceId: "instance-2",
            deviceId: "device-2",
            credential: "credential-two"
        )
        let firstInstallation = try store.savePairing(first, trust: makeSystemTrust(), name: "Revoked Mac")
        let secondInstallation = try store.savePairing(second, trust: makeSystemTrust(), name: "Backup Mac")
        try store.setActive("instance-1")
        try await chatCache.saveActiveStream(
            .init(deviceId: "device-1", streamId: "stream-1", turnId: "turn-1", lastSequence: 2),
            instanceId: "instance-1",
            chatId: "chat-1", chatWriteToken: chatCache.reserveChatWrite()
        )
        try await chatCache.saveActiveStream(
            .init(deviceId: "device-2", streamId: "stream-2", turnId: "turn-2", lastSequence: 4),
            instanceId: "instance-2",
            chatId: "chat-2", chatWriteToken: chatCache.reserveChatWrite()
        )
        try await scheduledCache.store(instanceId: "instance-1", tasks: [], settings: nil)
        try await scheduledCache.store(instanceId: "instance-2", tasks: [], settings: nil)
        archiveStore.archive(workspaceID: "workspace-1", instanceID: "instance-1")
        archiveStore.archive(workspaceID: "workspace-2", instanceID: "instance-2")

        let session = makeSession()
        AidenRemoteMockURLProtocol.handler = { request in
            if request.value(forHTTPHeaderField: "Authorization") == "Bearer credential-one" {
                return Self.response(
                    for: request,
                    status: 401,
                    json: """
                        {"error":{"code":"credential_revoked","message":"Pair this device again.",
                        "requestId":"request-revoked","retryable":false}}
                        """
                )
            }
            XCTAssertEqual(request.value(forHTTPHeaderField: "Authorization"), "Bearer credential-two")
            if request.url?.path == "/api/aiden/v1/server" {
                return Self.response(
                    for: request,
                    status: 200,
                    json: """
                        {"protocolVersion":1,"instanceId":"instance-2","name":"Backup Mac",
                        "appVersion":"1.0.0","capabilities":["server:read","workspace:read"],
                        "connectionMode":"lan","serverTime":"2026-08-19T07:00:00.000Z"}
                        """
                )
            }
            return Self.response(
                for: request,
                status: 200,
                json: """
                    {"workspaces":[{"id":"workspace-2","name":"Backup Workspace",
                    "permission":"ask","hasFolder":false,"isManagedWorktree":false,
                    "createdAt":"2026-08-19T07:00:00.000Z","updatedAt":"2026-08-19T07:00:00.000Z",
                    "revision":"rev-workspace-2"}]}
                    """
            )
        }

        let coordinator = AidenRemoteCoordinator(
            installationStore: store,
            workspaceArchiveStore: archiveStore,
            chatCache: chatCache,
            scheduledTaskCache: scheduledCache,
            workspaceEnvironmentCache: environmentCache,
            clientFactory: { installation, credential in
                AidenRemoteClient(endpoint: installation.endpoint, credential: credential, session: session)
            }
        )
        await coordinator.start()

        XCTAssertEqual(coordinator.connectionState, .connected)
        XCTAssertEqual(store.activeInstallationId, "instance-2")
        XCTAssertNil(
            keychain.scoped[KeychainStore.scopedKey(.remoteCredential, scope: firstInstallation.credentialScope)])
        XCTAssertEqual(
            keychain.scoped[KeychainStore.scopedKey(.remoteCredential, scope: secondInstallation.credentialScope)],
            "credential-two"
        )
        XCTAssertTrue(coordinator.presentedError?.contains("revoked") == true)
        let removedStream = await chatCache.loadActiveStream(instanceId: "instance-1", chatId: "chat-1")
        let retainedStream = await chatCache.loadActiveStream(instanceId: "instance-2", chatId: "chat-2")
        let removedSchedule = await scheduledCache.load(instanceId: "instance-1")
        let retainedSchedule = await scheduledCache.load(instanceId: "instance-2")
        XCTAssertNil(removedStream)
        XCTAssertNotNil(retainedStream)
        XCTAssertNil(removedSchedule)
        XCTAssertNotNil(retainedSchedule)
        XCTAssertEqual(archiveStore.archivedWorkspaceIDs(for: "instance-1"), [])
        XCTAssertEqual(archiveStore.archivedWorkspaceIDs(for: "instance-2"), ["workspace-2"])
    }

    @MainActor
    func testBotRequestCredentialRevocationImmediatelyRemovesThePairing() async throws {
        let keychain = AidenRemoteMemoryKeychain()
        let store = AidenInstallationStore(keychain: keychain)
        let exchange = makeExchange(
            instanceId: "instance-bot-revoked",
            deviceId: "device-bot-revoked",
            credential: "credential-bot-revoked"
        )
        let installation = try store.savePairing(
            exchange,
            trust: makeSystemTrust(),
            name: "Revoked Bot Mac"
        )
        let session = makeSession()
        AidenRemoteMockURLProtocol.handler = { request in
            XCTAssertEqual(request.url?.path, "/api/aiden/v1/bots")
            return Self.response(
                for: request,
                status: 401,
                json: """
                    {"error":{"code":"credential_revoked","message":"Pair this device again.",
                    "requestId":"request-bot-revoked","retryable":false}}
                    """
            )
        }
        let coordinator = AidenRemoteCoordinator(
            installationStore: store,
            clientFactory: { installation, credential in
                AidenRemoteClient(endpoint: installation.endpoint, credential: credential, session: session)
            }
        )
        let context = try coordinator.requestContext()

        do {
            _ = try await coordinator.remoteClient(for: context).bots()
            XCTFail("Expected the Bot request to report credential revocation.")
        } catch {
            let handled = await coordinator.handleCredentialRevocation(error, context: context)
            XCTAssertTrue(handled)
        }

        XCTAssertNil(store.activeInstallation)
        XCTAssertEqual(coordinator.connectionState, .needsPairing)
        XCTAssertNil(
            keychain.scoped[
                KeychainStore.scopedKey(.remoteCredential, scope: installation.credentialScope)
            ]
        )
        XCTAssertTrue(coordinator.presentedError?.contains("revoked") == true)
    }

    @MainActor
    func testRemovalSerializesAgainstAcceptedTurnWritesAndPurgesTheLateCommit() async throws {
        let keychain = AidenRemoteMemoryKeychain()
        let store = AidenInstallationStore(keychain: keychain)
        let exchange = makeExchange(
            instanceId: "instance-race",
            deviceId: "device-race",
            credential: String(repeating: "R", count: 43)
        )
        _ = try store.savePairing(exchange, trust: makeSystemTrust(), name: "Race Mac")
        let root = FileManager.default.temporaryDirectory
            .appending(path: "aiden-removal-race-\(UUID().uuidString)", directoryHint: .isDirectory)
        defer { try? FileManager.default.removeItem(at: root) }
        let cache = AidenChatCache(root: root)
        let coordinator = AidenRemoteCoordinator(installationStore: store, chatCache: cache)
        let context = try coordinator.requestContext()
        let probe = AidenInstallationDataRaceProbe()

        let acceptedCommit = Task { @MainActor in
            await coordinator.withRetainedInstallationData(for: context) {
                await probe.markEntered()
                await probe.waitForRelease()
                _ = try? await cache.saveActiveStream(
                    .init(
                        deviceId: "device-race",
                        streamId: "stream-race",
                        turnId: "turn-race",
                        lastSequence: 0
                    ),
                    instanceId: "instance-race",
                    chatId: "chat-race", chatWriteToken: cache.reserveChatWrite()
                )
            }
        }
        await probe.waitUntilEntered()
        let removal = Task { @MainActor in
            await coordinator.removeInstallation("instance-race")
        }
        for _ in 0..<20 where !store.installations.isEmpty {
            await Task.yield()
        }
        XCTAssertTrue(store.installations.isEmpty)
        XCTAssertTrue(coordinator.isMutating)
        let overlappingSwitch = await coordinator.switchInstallationOutcome(to: "another-instance")
        guard case .busy = overlappingSwitch else {
            return XCTFail("An installation switch must not overlap removal and cache purging.")
        }
        await probe.release()
        _ = await acceptedCommit.value
        await removal.value
        XCTAssertFalse(coordinator.isMutating)

        let restored = await cache.loadActiveStream(
            instanceId: "instance-race",
            chatId: "chat-race"
        )
        XCTAssertNil(restored)
    }

    func testBotCatalogRequestsUseExactTargetAndKeepLegacyCreateGeneric() async throws {
        let client = makeClient()
        let data = try botFixtureData(at: ["botCapabilityCatalog"])
        let targets: [String?] = [nil, "bot:first", "bot:second"]
        var requests = 0
        AidenRemoteMockURLProtocol.handler = { request in
            let target = targets[requests]
            requests += 1
            XCTAssertEqual(request.httpMethod, "GET")
            XCTAssertEqual(request.url?.path, "/api/aiden/v1/bot-capabilities")
            let query = URLComponents(url: request.url!, resolvingAgainstBaseURL: false)?.queryItems ?? []
            XCTAssertEqual(query, target.map { [URLQueryItem(name: "botId", value: $0)] } ?? [])
            XCTAssertEqual(request.value(forHTTPHeaderField: "Authorization"), "Bearer device-credential")
            XCTAssertFalse(request.url!.absoluteString.contains("device-credential"))
            return Self.response(for: request, status: 200, data: data)
        }
        _ = try await client.botCapabilityCatalog()
        _ = try await client.botCapabilityCatalog(botId: "bot:first")
        _ = try await client.botCapabilityCatalog(botId: "bot:second")
        XCTAssertEqual(requests, 3)
    }

    func testBotCatalogRejectsInvalidTargetsBeforeIssuingAnyRequest() async throws {
        let client = makeClient()
        var requests = 0
        AidenRemoteMockURLProtocol.handler = { request in
            requests += 1
            XCTFail("Invalid Bot target reached the transport: \(request.url?.path ?? "")")
            throw AidenRemoteClientError.invalidResponse
        }
        for target in [
            "", "../bot", "bot/other", "bot?other", "bot&other", "bot other", "bot\nother",
            String(repeating: "a", count: AidenRemoteProtocol.maxBotIdentifierLength + 1),
        ] {
            do {
                _ = try await client.botCapabilityCatalog(botId: target)
                XCTFail("Invalid Bot target was accepted")
            } catch {
                XCTAssertTrue(error is AidenRemoteClientError)
            }
        }
        XCTAssertEqual(requests, 0)
    }

    func testForkWithSummarySendsContractRequestAndDecodesFixtureLineage() async throws {
        let responseData = try botFixtureData(at: ["chatFork", "fork", "response"])
        let expectedBody = try XCTUnwrap(
            JSONSerialization.jsonObject(
                with: botFixtureData(at: ["chatFork", "fork", "request"])
            ) as? [String: Any]
        )
        let key = UUID()
        AidenRemoteMockURLProtocol.handler = { request in
            XCTAssertEqual(
                request.url?.absoluteString,
                "https://aiden.test/api/aiden/v1/chats/chat_fixture_source_01/fork"
            )
            XCTAssertEqual(request.httpMethod, "POST")
            XCTAssertEqual(request.value(forHTTPHeaderField: "If-Match"), "chat_revision_source_7")
            XCTAssertEqual(
                request.value(forHTTPHeaderField: "Idempotency-Key"),
                key.uuidString.lowercased()
            )
            XCTAssertEqual(try Self.jsonBody(request) as NSDictionary, expectedBody as NSDictionary)
            return Self.response(for: request, status: 201, data: responseData)
        }

        let result = try await makeClient().forkChat(
            chatId: "chat_fixture_source_01",
            revision: "chat_revision_source_7",
            messageId: "message_fixture_source_assistant_01",
            position: .after,
            summaryFocus: "  the protocol decisions\n",
            idempotencyKey: key
        )

        XCTAssertEqual(result.chat.id, "chat_fixture_fork_01")
        XCTAssertNil(result.prefill)
        let lineage = try XCTUnwrap(result.chat.forkedFrom)
        XCTAssertEqual(lineage.chatId, "chat_fixture_source_01")
        XCTAssertEqual(lineage.position, .after)
        XCTAssertEqual(lineage.summary?.state, .pending)
        XCTAssertEqual(lineage.summary?.afterMessageId, "message_fixture_fork_assistant_01")
        XCTAssertEqual(lineage.summary?.focus, "the protocol decisions")
    }

    func testEditInForkOmitsSummaryAndReturnsPrefill() async throws {
        let responseData = try botFixtureData(at: ["chatFork", "editFork", "response"])
        let expectedBody = try XCTUnwrap(
            JSONSerialization.jsonObject(
                with: botFixtureData(at: ["chatFork", "editFork", "request"])
            ) as? [String: Any]
        )
        AidenRemoteMockURLProtocol.handler = { request in
            XCTAssertEqual(try Self.jsonBody(request) as NSDictionary, expectedBody as NSDictionary)
            return Self.response(for: request, status: 201, data: responseData)
        }

        let result = try await makeClient().forkChat(
            chatId: "chat_fixture_source_01",
            revision: "chat_revision_source_7",
            messageId: "message_fixture_source_user_02",
            position: .before
        )

        XCTAssertEqual(result.chat.id, "chat_fixture_fork_02")
        XCTAssertEqual(result.chat.forkedFrom?.position, .before)
        XCTAssertNil(result.chat.forkedFrom?.summary)
        XCTAssertEqual(result.prefill?.text, "Now check the error codes.")
        XCTAssertEqual(result.prefill?.attachments.map(\.name), ["codes.txt"])
    }

    func testForkSummaryRequestShapesMatchTheContract() async throws {
        var bodies: [[String: Any]] = []
        let responseData = try botFixtureData(at: ["chatFork", "fork", "response"])
        AidenRemoteMockURLProtocol.handler = { request in
            bodies.append(try Self.jsonBody(request))
            return Self.response(for: request, status: 201, data: responseData)
        }
        let client = makeClient()
        for focus in [nil, " \n", "the protocol decisions"] as [String?] {
            _ = try await client.forkChat(
                chatId: "chat_fixture_source_01",
                revision: "chat_revision_source_7",
                messageId: "message_fixture_source_assistant_01",
                position: .after,
                summaryFocus: focus
            )
        }

        XCTAssertEqual(bodies.count, 3)
        XCTAssertNil(bodies[0]["summary"], "A plain fork asks for no summary.")
        XCTAssertEqual(bodies[1]["summary"] as? NSDictionary, [:] as NSDictionary)
        XCTAssertEqual(
            bodies[2]["summary"] as? NSDictionary,
            ["focus": "the protocol decisions"] as NSDictionary
        )

        await assertInvalidResponse {
            try await client.forkChat(
                chatId: "chat_fixture_source_01",
                revision: "chat_revision_source_7",
                messageId: "message_fixture_source_assistant_01",
                position: .after,
                summaryFocus: String(repeating: "é", count: 1_001)
            )
        }
        XCTAssertEqual(bodies.count, 3, "An over-long focus never leaves the phone.")
    }

    func testForkRejectsResultsThatDoNotRecordTheRequestedCut() async throws {
        let fixture = try XCTUnwrap(
            JSONSerialization.jsonObject(
                with: botFixtureData(at: ["chatFork", "editFork", "response"])
            ) as? [String: Any]
        )
        func mutated(_ change: (inout [String: Any]) -> Void) throws -> Data {
            var value = fixture
            change(&value)
            return try JSONSerialization.data(withJSONObject: value)
        }
        func chat(_ value: [String: Any], _ change: (inout [String: Any]) -> Void) -> [String: Any] {
            var chat = value["chat"] as! [String: Any]
            change(&chat)
            return chat
        }
        let cases: [(position: AidenChatForkPosition, data: Data)] = [
            (.before, try mutated { $0["chat"] = chat($0) { $0.removeValue(forKey: "forkedFrom") } }),
            (.before, try mutated { $0["chat"] = chat($0) { $0["id"] = "chat_fixture_source_01" } }),
            (.after, try mutated { _ in }),
        ]
        for testCase in cases {
            AidenRemoteMockURLProtocol.handler = { request in
                Self.response(for: request, status: 201, data: testCase.data)
            }
            await assertInvalidResponse {
                try await self.makeClient().forkChat(
                    chatId: "chat_fixture_source_01",
                    revision: "chat_revision_source_7",
                    messageId: "message_fixture_source_user_02",
                    position: testCase.position
                )
            }
        }
    }

    func testForkSummaryActionsPostToTheirRoutes() async throws {
        var paths: [String] = []
        let cancelData = try botFixtureData(at: ["chatFork", "summaryCancel"])
        AidenRemoteMockURLProtocol.handler = { request in
            XCTAssertEqual(request.httpMethod, "POST")
            let path = try XCTUnwrap(request.url?.path)
            paths.append(path)
            if path.hasSuffix("/cancel") {
                return Self.response(for: request, status: 200, data: cancelData)
            }
            return Self.chatResponse(for: request, status: 200, revision: "rev-2", id: "chat-1")
        }
        let client = makeClient()

        let retried = try await client.retryForkSummary(chatId: "chat-1")
        let skipped = try await client.skipForkSummary(chatId: "chat-1")
        XCTAssertEqual(retried.id, "chat-1")
        XCTAssertEqual(skipped.id, "chat-1")
        let cancelled = try await client.cancelForkSummary(chatId: "chat-1")
        XCTAssertTrue(cancelled)
        XCTAssertEqual(
            paths,
            [
                "/api/aiden/v1/chats/chat-1/fork-summary/retry",
                "/api/aiden/v1/chats/chat-1/fork-summary/skip",
                "/api/aiden/v1/chats/chat-1/fork-summary/cancel",
            ])

        AidenRemoteMockURLProtocol.handler = { request in
            Self.chatResponse(for: request, status: 200, revision: "rev-2", id: "chat-2")
        }
        await assertInvalidResponse { try await client.skipForkSummary(chatId: "chat-1") }
    }

    func testForkLineageDecodingKeepsChatsReadableWhenLineageIsDamaged() throws {
        var chat = try XCTUnwrap(
            JSONSerialization.jsonObject(
                with: botFixtureData(at: ["chatFork", "fork", "response", "chat"])
            ) as? [String: Any]
        )
        func decode(_ value: [String: Any]) throws -> AidenChat {
            try AidenRemoteJSONDecoder.decode(
                AidenChat.self,
                from: JSONSerialization.data(withJSONObject: value)
            )
        }
        // A chat read keeps the summary's focus text.
        XCTAssertEqual(try decode(chat).forkedFrom?.summary?.focus, "the protocol decisions")
        var leaked = chat
        leaked["instructions"] = "the protocol decisions"
        XCTAssertThrowsError(try decode(leaked))

        var lineage = try XCTUnwrap(chat["forkedFrom"] as? [String: Any])

        // A damaged summary is dropped on its own; the chat stays a fork.
        lineage["summary"] = ["state": "thinking", "afterMessageId": "message_fixture_fork_assistant_01"]
        chat["forkedFrom"] = lineage
        let unsummarized = try decode(chat)
        XCTAssertEqual(unsummarized.forkedFrom?.chatId, "chat_fixture_source_01")
        XCTAssertNil(unsummarized.forkedFrom?.summary)

        // Damaged lineage identity is dropped; the chat itself still decodes.
        lineage["chatId"] = "chat with spaces"
        chat["forkedFrom"] = lineage
        let unlinked = try decode(chat)
        XCTAssertEqual(unlinked.id, "chat_fixture_fork_01")
        XCTAssertNil(unlinked.forkedFrom)

        chat.removeValue(forKey: "forkedFrom")
        XCTAssertNil(try decode(chat).forkedFrom)
    }

    func testForkSummaryStatesDecodeInChatReadsAndChatLists() throws {
        let chat = try XCTUnwrap(
            JSONSerialization.jsonObject(
                with: botFixtureData(at: ["chatFork", "fork", "response", "chat"])
            ) as? [String: Any]
        )
        let lineage = try XCTUnwrap(chat["forkedFrom"] as? [String: Any])
        let pending = try XCTUnwrap(lineage["summary"] as? [String: Any])
        let settled = try XCTUnwrap(
            JSONSerialization.jsonObject(
                with: botFixtureData(at: ["chatFork", "summaryStates"])
            ) as? [[String: Any]]
        )
        func withSummary(_ summary: [String: Any]) -> [String: Any] {
            var forkedFrom = lineage
            forkedFrom["summary"] = summary
            var value = chat
            value["forkedFrom"] = forkedFrom
            return value
        }
        func decodedSummaries(_ summary: [String: Any]) throws -> [AidenChatForkSummary?] {
            let value = withSummary(summary)
            let read = try AidenRemoteJSONDecoder.decode(
                AidenChat.self,
                from: JSONSerialization.data(withJSONObject: value)
            )
            let list = try AidenRemoteJSONDecoder.decode(
                AidenChatListResponse.self,
                from: JSONSerialization.data(withJSONObject: ["chats": [value]])
            )
            XCTAssertEqual(list.chats.map(\.id), ["chat_fixture_fork_01"])
            return [read.forkedFrom?.summary, list.chats.first?.forkedFrom?.summary]
        }

        let expected: [AidenChatForkSummary] = [
            AidenChatForkSummary(
                state: .pending,
                afterMessageId: "message_fixture_fork_assistant_01",
                focus: "the protocol decisions"
            ),
            AidenChatForkSummary(
                state: .ready,
                afterMessageId: "message_fixture_fork_assistant_01",
                focus: "the protocol decisions",
                text: "The review settled on revision 21 and kept every route additive."
            ),
            AidenChatForkSummary(
                state: .failed,
                afterMessageId: "message_fixture_fork_assistant_01",
                focus: "the protocol decisions",
                error: "The summary could not be generated."
            ),
        ]
        let fixtures = [pending] + settled
        XCTAssertEqual(fixtures.count, expected.count)
        for (fixture, summary) in zip(fixtures, expected) {
            XCTAssertEqual(try decodedSummaries(fixture), [summary, summary])
        }

        // The pre-rename `instructions` key is private text again everywhere,
        // so a chat carrying it is refused outright rather than half-shown.
        var renamed = pending
        renamed.removeValue(forKey: "focus")
        renamed["instructions"] = "the protocol decisions"
        XCTAssertThrowsError(try decodedSummaries(renamed))

        // File paths stay on the Mac: a summary that still lists them is
        // dropped on its own and the chat stays a readable fork.
        var withFiles = settled[0]
        withFiles["files"] = ["read": ["Sources/App.swift"], "modified": []]
        XCTAssertEqual(try decodedSummaries(withFiles), [nil, nil])
    }

    func testChatSummaryRowsCarryLineageWithoutTheSummary() throws {
        var object = try XCTUnwrap(
            JSONSerialization.jsonObject(with: botFixtureData(at: ["chatSummaries"])) as? [String: Any]
        )
        let lineage = try XCTUnwrap(
            JSONSerialization.jsonObject(
                with: botFixtureData(at: ["chatFork", "fork", "response", "chat", "forkedFrom"])
            ) as? [String: Any]
        )
        var summaries = try XCTUnwrap(object["summaries"] as? [[String: Any]])
        // Rows never need the focus text; a row that sends a summary still
        // shows only the lineage.
        var rowLineage = lineage
        rowLineage["summary"] = ["state": "pending", "afterMessageId": "message_fixture_fork_assistant_01"]
        summaries[0]["forkedFrom"] = rowLineage
        summaries[1]["forkedFrom"] = ["chatId": "chat_fixture_source_01"]
        object["summaries"] = summaries
        let page = try AidenRemoteJSONDecoder.decode(
            AidenChatSummaryPage.self,
            from: JSONSerialization.data(withJSONObject: object)
        )

        XCTAssertEqual(page.summaries[0].forkedFrom?.chatId, "chat_fixture_source_01")
        XCTAssertEqual(page.summaries[0].forkedFrom?.position, .after)
        XCTAssertNil(page.summaries[0].forkedFrom?.summary)
        XCTAssertNil(page.summaries[1].forkedFrom, "An incomplete lineage is dropped, not the row.")
    }

    func testProviderCreationUsesForegroundWriteOnlyCredentialAndStableKey() async throws {
        let client = makeClient()
        let key = UUID(uuidString: "10000000-0000-4000-8000-000000000001")!
        AidenRemoteMockURLProtocol.handler = { request in
            XCTAssertEqual(request.url?.path, "/api/aiden/v1/providers")
            XCTAssertEqual(request.httpMethod, "POST")
            XCTAssertEqual(request.value(forHTTPHeaderField: "Idempotency-Key"), key.uuidString.lowercased())
            let payload = try XCTUnwrap(JSONSerialization.jsonObject(with: Self.bodyData(request)) as? [String: Any])
            XCTAssertEqual(payload["confirmedForeground"] as? Bool, true)
            XCTAssertEqual(payload["apiKey"] as? String, "synthetic-provider-key")
            let models = try XCTUnwrap(payload["models"] as? [[String: Any]])
            XCTAssertEqual(models.first?["vision"] as? Bool, true)
            return Self.response(
                for: request, status: 201,
                json: #"{"id":"custom:remote-fixture","label":"Private","models":["vision"]}"#)
        }
        let input = AidenProviderCreation(
            label: "Private", baseUrl: "https://models.example.test/v1", kind: "openai", deployment: "hosted",
            needsKey: true, apiKey: "synthetic-provider-key",
            models: [.init(id: "vision", vision: true, reasoning: false, toolCall: true)])
        XCTAssertTrue(input.isValid)
        let receipt = try await client.createProvider(input, idempotencyKey: key)
        XCTAssertEqual(receipt.models, ["vision"])
        XCTAssertThrowsError(
            try AidenRemoteJSONDecoder.decode(
                AidenProviderCreationReceipt.self,
                from: Data(#"{"id":"google","label":"Private","models":["vision"]}"#.utf8)))
        XCTAssertThrowsError(
            try AidenRemoteJSONDecoder.decode(
                AidenProviderCreationReceipt.self,
                from: Data(#"{"id":"custom:remote-fixture","label":"Private","models":[]}"#.utf8)))
    }

    func testProviderCreationValidationRejectsControlCharactersAndOversizedFields() {
        func input(
            label: String = "Private", url: String = "https://models.example.test/v1", key: String = "synthetic-key",
            id: String = "vision"
        ) -> AidenProviderCreation {
            AidenProviderCreation(
                label: label, baseUrl: url, kind: "openai", deployment: "hosted", needsKey: true, apiKey: key,
                models: [.init(id: id, vision: true, reasoning: false, toolCall: true)])
        }
        XCTAssertTrue(input(key: String(repeating: "a", count: 4096)).isValid)
        XCTAssertFalse(input(key: String(repeating: "a", count: 4097)).isValid)
        XCTAssertFalse(input(url: "https://models.example.test/" + String(repeating: "a", count: 2048)).isValid)
        XCTAssertFalse(input(label: "private\tname").isValid)
        XCTAssertFalse(input(id: "model\nnext").isValid)
        XCTAssertFalse(input(id: " ").isValid)
        XCTAssertTrue(input().isValid)
        XCTAssertNotNil(input(id: "model\nnext").validationMessage)
    }

    func testProviderCreationSharedFixtureOmitsCredentialsForKeylessConnections() throws {
        let input = try botFixtureData(at: ["providerCreation"])
        let payload = try XCTUnwrap(JSONSerialization.jsonObject(with: input) as? [String: Any])
        XCTAssertNil(payload["apiKey"])
        XCTAssertEqual(payload["needsKey"] as? Bool, false)
        let receipt: AidenProviderCreationReceipt = try botFixtureValue(at: ["providerCreationReceipt"])
        XCTAssertEqual(receipt.models, ["fixture-vision"])
    }

    func testWatchRoutesCarryOpaqueChoicesRevisionAndStableMutationBody() async throws {
        let url = try XCTUnwrap(Bundle(for: Self.self).url(forResource: "bot-watches", withExtension: "json"))
        let fixture = try XCTUnwrap(JSONSerialization.jsonObject(with: Data(contentsOf: url)) as? [String: Any])
        let watch = try AidenRemoteJSONDecoder.decode(
            AidenBotWatch.self, from: JSONSerialization.data(withJSONObject: XCTUnwrap(fixture["watch"])))
        let sources = try AidenRemoteJSONDecoder.decode(
            AidenBotWatchSources.self, from: JSONSerialization.data(withJSONObject: XCTUnwrap(fixture["sources"])))
        let choice = try XCTUnwrap(sources.choices.first)
        let mutation = try XCTUnwrap(UUID(uuidString: watch.id))
        let save = AidenBotWatchSaveRequest(
            name: watch.name, prompt: watch.prompt, condition: watch.condition,
            everyMinutes: watch.everyMinutes, sourceChoiceId: choice.id, expectedRevision: nil, mutationId: mutation)
        var paths: [String] = []
        AidenRemoteMockURLProtocol.handler = { request in
            let path = request.url!.path
            paths.append(path)
            XCTAssertEqual(request.value(forHTTPHeaderField: "Authorization"), "Bearer device-credential")
            XCTAssertNil(request.url?.query)
            let data = request.httpBody ?? self.readBodyStream(request.httpBodyStream)
            let body = data.flatMap { try? JSONSerialization.jsonObject(with: $0) as? [String: Any] }
            XCTAssertNil(body?["botId"])
            XCTAssertNil(body?["toolArguments"])
            let root: String
            if path.hasSuffix("/sources") {
                XCTAssertEqual(request.httpMethod, "POST")
                XCTAssertEqual(body?.count, 0)
                root = "sources"
            } else if path.hasSuffix("/test") {
                XCTAssertEqual(request.httpMethod, "POST")
                XCTAssertNil(body?["mutationId"])
                XCTAssertEqual(body?["id"] as? String, watch.id)
                XCTAssertEqual(body?["expectedRevision"] as? String, watch.revision)
                root = "test"
            } else if path.hasSuffix("/enabled") {
                XCTAssertEqual(request.httpMethod, "POST")
                XCTAssertEqual(body?["enabled"] as? Bool, false)
                XCTAssertEqual(body?["expectedRevision"] as? String, watch.revision)
                XCTAssertNotNil(UUID(uuidString: body?["mutationId"] as? String ?? ""))
                root = "watch"
            } else if path.hasSuffix("/run") || request.httpMethod == "DELETE" {
                XCTAssertEqual(body?["expectedRevision"] as? String, watch.revision)
                XCTAssertEqual(Set(body?.keys.map { $0 } ?? []), ["expectedRevision", "mutationId"])
                root = path.hasSuffix("/run") ? "run" : "removal"
            } else if request.httpMethod == "GET" {
                XCTAssertNil(data)
                root = "list"
            } else {
                XCTAssertEqual(body?["sourceChoiceId"] as? String, choice.id)
                XCTAssertEqual(body?["mutationId"] as? String, mutation.uuidString)
                XCTAssertEqual(
                    body?["expectedRevision"] as? String, request.httpMethod == "PATCH" ? watch.revision : nil)
                root = "watch"
            }
            let response = try JSONSerialization.data(withJSONObject: XCTUnwrap(fixture[root]))
            return (HTTPURLResponse(url: request.url!, statusCode: 200, httpVersion: nil, headerFields: nil)!, response)
        }
        let client = makeClient()
        _ = try await client.botWatches(botId: watch.botId)
        _ = try await client.discoverBotWatchSources(botId: watch.botId)
        _ = try await client.saveBotWatch(botId: watch.botId, id: nil, request: save)
        _ = try await client.saveBotWatch(
            botId: watch.botId, id: watch.id,
            request: .init(
                name: watch.name, prompt: watch.prompt,
                condition: watch.condition, everyMinutes: watch.everyMinutes, sourceChoiceId: choice.id,
                expectedRevision: watch.revision, mutationId: mutation))
        _ = try await client.setBotWatchEnabled(
            botId: watch.botId, id: watch.id,
            request: .init(expectedRevision: watch.revision, mutationId: mutation, enabled: false))
        _ = try await client.testBotWatch(
            botId: watch.botId, request: .saved(id: watch.id, expectedRevision: watch.revision))
        _ = try await client.runBotWatch(
            botId: watch.botId, id: watch.id, request: .init(expectedRevision: watch.revision, mutationId: mutation))
        _ = try await client.removeBotWatch(
            botId: watch.botId, id: watch.id, request: .init(expectedRevision: watch.revision, mutationId: mutation))
        XCTAssertEqual(paths.count, 8)
        XCTAssertTrue(paths.allSatisfy { $0.hasPrefix("/api/aiden/v1/bots/\(watch.botId)/watches") })
    }

    func testWatchReadRejectsCrossBotOwnershipAndNegotiatesOnlyAdvertisedCapability() async throws {
        let url = try XCTUnwrap(Bundle(for: Self.self).url(forResource: "bot-watches", withExtension: "json"))
        let fixture = try XCTUnwrap(JSONSerialization.jsonObject(with: Data(contentsOf: url)) as? [String: Any])
        AidenRemoteMockURLProtocol.handler = { request in
            (
                HTTPURLResponse(url: request.url!, statusCode: 200, httpVersion: nil, headerFields: nil)!,
                try JSONSerialization.data(withJSONObject: XCTUnwrap(fixture["list"]))
            )
        }
        do {
            _ = try await makeClient().botWatches(botId: "other-bot")
            XCTFail("Cross-Bot views must fail closed")
        } catch {
            if case AidenRemoteClientError.invalidResponse = error {} else { XCTFail("Unexpected failure: \(error)") }
        }
        AidenRemoteMockURLProtocol.handler = { request in
            let data = request.httpBody ?? self.readBodyStream(request.httpBodyStream)
            let body = try JSONSerialization.jsonObject(with: XCTUnwrap(data)) as? [String: Any]
            XCTAssertEqual(body?["accepts"] as? [String], ["bot:watches"])
            return (
                HTTPURLResponse(url: request.url!, statusCode: 200, httpVersion: nil, headerFields: nil)!,
                Data(#"{"capabilities":["server:read","bot:read","bot:write","bot:watches"]}"#.utf8)
            )
        }
        let granted = try await makeClient().updateDeviceCapabilities(accepts: [.botWatches])
        XCTAssertTrue(granted.contains(.botWatches))
    }

    private func readBodyStream(_ stream: InputStream?) -> Data? {
        guard let stream else { return nil }
        stream.open()
        defer { stream.close() }
        var result = Data()
        var bytes = [UInt8](repeating: 0, count: 4096)
        while stream.hasBytesAvailable {
            let count = stream.read(&bytes, maxLength: bytes.count)
            guard count > 0 else { break }
            result.append(contentsOf: bytes.prefix(count))
        }
        return result
    }

    func testOpenWorkRoutesUseBareBodiesAndPreserveTypedBusinessRefusals() async throws {
        let url = try XCTUnwrap(Bundle(for: Self.self).url(forResource: "bot-open-work", withExtension: "json"))
        let fixture = try XCTUnwrap(JSONSerialization.jsonObject(with: Data(contentsOf: url)) as? [String: Any])
        let snapshot = try AidenRemoteJSONDecoder.decode(
            AidenOpenWorkSnapshot.self, from: JSONSerialization.data(withJSONObject: XCTUnwrap(fixture["snapshot"])))
        let item = try XCTUnwrap(snapshot.items.first)
        let mutations = try XCTUnwrap(fixture["mutations"] as? [String: Any])
        let mutation = try AidenRemoteJSONDecoder.decode(
            AidenOpenWorkMutation.self, from: JSONSerialization.data(withJSONObject: XCTUnwrap(mutations["add"])))
        var posts = 0
        var routes: [String] = []
        AidenRemoteMockURLProtocol.handler = { request in
            routes.append(request.url!.path)
            XCTAssertNil(request.url?.query)
            XCTAssertEqual(request.value(forHTTPHeaderField: "Authorization"), "Bearer device-credential")
            let key: String
            if request.httpMethod == "POST" {
                posts += 1
                let bytes = try XCTUnwrap(request.httpBody ?? self.readBodyStream(request.httpBodyStream))
                let body = try XCTUnwrap(JSONSerialization.jsonObject(with: bytes) as? [String: Any])
                XCTAssertEqual(Set(body.keys), ["action", "mutationId", "expectedRevision", "title", "note"])
                XCTAssertEqual(body["mutationId"] as? String, mutation.mutationId.uuidString)
                XCTAssertEqual(body["expectedRevision"] as? String, mutation.expectedRevision)
                XCTAssertNil(request.value(forHTTPHeaderField: "If-Match"))
                key = posts == 1 ? "result" : "stale"
            } else if request.url!.path.hasSuffix("/evidence/source") {
                key = "evidenceSource"
            } else if request.url!.path.hasSuffix("/evidence/result") {
                key = "evidenceResult"
            } else {
                key = "snapshot"
            }
            return (
                HTTPURLResponse(url: request.url!, statusCode: 200, httpVersion: nil, headerFields: nil)!,
                try JSONSerialization.data(withJSONObject: XCTUnwrap(fixture[key]))
            )
        }
        let client = makeClient()
        let loaded = try await client.botOpenWork(botId: snapshot.botId)
        XCTAssertEqual(loaded.items.first?.id, item.id)
        guard
            case .accepted(let accepted) = try await client.mutateBotOpenWork(botId: snapshot.botId, mutation: mutation)
        else { return XCTFail("Accepted bare result") }
        XCTAssertEqual(accepted.mutationId, mutation.mutationId)
        guard
            case .rejected(let rejected) = try await client.mutateBotOpenWork(botId: snapshot.botId, mutation: mutation)
        else { return XCTFail("HTTP200 typed business refusal") }
        XCTAssertEqual(rejected.code, .stale)
        let source = try await client.botOpenWorkEvidence(botId: snapshot.botId, itemId: item.id, kind: .source)
        let result = try await client.botOpenWorkEvidence(botId: snapshot.botId, itemId: item.id, kind: .result)
        XCTAssertEqual(source.text, "Review the project brief and note any open questions.")
        XCTAssertEqual(result.kind, .result)
        XCTAssertEqual(
            routes,
            [
                "/api/aiden/v1/bots/\(snapshot.botId)/open-work", "/api/aiden/v1/bots/\(snapshot.botId)/open-work",
                "/api/aiden/v1/bots/\(snapshot.botId)/open-work",
                "/api/aiden/v1/bots/\(snapshot.botId)/open-work/\(item.id)/evidence/source",
                "/api/aiden/v1/bots/\(snapshot.botId)/open-work/\(item.id)/evidence/result",
            ])
    }

    func testOpenWorkClientRejectsCrossBotReceiptsAndCrossItemEvidence() async throws {
        let url = try XCTUnwrap(Bundle(for: Self.self).url(forResource: "bot-open-work", withExtension: "json"))
        let fixture = try XCTUnwrap(JSONSerialization.jsonObject(with: Data(contentsOf: url)) as? [String: Any])
        let snapshot = try AidenRemoteJSONDecoder.decode(
            AidenOpenWorkSnapshot.self, from: JSONSerialization.data(withJSONObject: XCTUnwrap(fixture["snapshot"])))
        let item = try XCTUnwrap(snapshot.items.first)
        let mutation = try AidenOpenWorkMutation(
            action: .add, expectedRevision: snapshot.revision, title: "Metadata only")
        var body = try XCTUnwrap(fixture["snapshot"] as? [String: Any])
        body["botId"] = "other-bot"
        AidenRemoteMockURLProtocol.handler = { request in
            (
                HTTPURLResponse(url: request.url!, statusCode: 200, httpVersion: nil, headerFields: nil)!,
                try JSONSerialization.data(withJSONObject: body)
            )
        }
        do {
            _ = try await makeClient().botOpenWork(botId: snapshot.botId)
            XCTFail("Cross-Bot snapshot")
        } catch {}
        body = try XCTUnwrap(fixture["result"] as? [String: Any])
        do {
            _ = try await makeClient().mutateBotOpenWork(botId: snapshot.botId, mutation: mutation)
            XCTFail("Wrong mutation receipt")
        } catch {}
        body = try XCTUnwrap(fixture["evidenceSource"] as? [String: Any])
        body["itemId"] = "other-item"
        do {
            _ = try await makeClient().botOpenWorkEvidence(botId: snapshot.botId, itemId: item.id, kind: .source)
            XCTFail("Cross-item evidence")
        } catch {}
        body["itemId"] = item.id
        body["text"] = String(repeating: "a", count: 32769)
        do {
            _ = try await makeClient().botOpenWorkEvidence(botId: snapshot.botId, itemId: item.id, kind: .source)
            XCTFail("Oversized retained text")
        } catch {}
        body = try XCTUnwrap(fixture["evidenceSource"] as? [String: Any])
        body["safeFutureMetadata"] = String(repeating: "a", count: 256 * 1024)
        do {
            _ = try await makeClient().botOpenWorkEvidence(botId: snapshot.botId, itemId: item.id, kind: .source)
            XCTFail("Evidence aggregate budget")
        } catch {}
        body = try XCTUnwrap(fixture["snapshot"] as? [String: Any])
        body["safeFutureMetadata"] = String(repeating: "a", count: 900 * 1024)
        do {
            _ = try await makeClient().botOpenWork(botId: snapshot.botId)
            XCTFail("Snapshot aggregate budget")
        } catch {}
    }

    func testOpenWorkCapabilityIsNegotiatedAlone() async throws {
        AidenRemoteMockURLProtocol.handler = { request in
            let data = try XCTUnwrap(request.httpBody ?? self.readBodyStream(request.httpBodyStream))
            let body = try XCTUnwrap(JSONSerialization.jsonObject(with: data) as? [String: Any])
            XCTAssertEqual(body["accepts"] as? [String], ["bot:open-work"])
            return (
                HTTPURLResponse(url: request.url!, statusCode: 200, httpVersion: nil, headerFields: nil)!,
                Data(#"{"capabilities":["server:read","chat:read","bot:read","bot:write","bot:open-work"]}"#.utf8)
            )
        }
        let grants = try await makeClient().updateDeviceCapabilities(accepts: [.botOpenWork])
        XCTAssertTrue(grants.contains(.botOpenWork))
    }

    func testRoutineModelRoutesCarryFullCASBodyAndTypedHTTP200Conflict() async throws {
        let url = try XCTUnwrap(Bundle(for: Self.self).url(forResource: "bot-routine-models", withExtension: "json"))
        let fixture = try XCTUnwrap(JSONSerialization.jsonObject(with: Data(contentsOf: url)) as? [String: Any])
        let request = try AidenRemoteJSONDecoder.decode(
            AidenRoutineModelSave.self, from: JSONSerialization.data(withJSONObject: XCTUnwrap(fixture["save"])))
        var paths: [String] = []
        var saves = 0
        AidenRemoteMockURLProtocol.handler = { wire in
            paths.append(wire.url!.path)
            XCTAssertNil(wire.url?.query)
            let key: String
            if wire.httpMethod == "POST" {
                let object = try XCTUnwrap(JSONSerialization.jsonObject(with: Self.bodyData(wire)) as? [String: Any])
                XCTAssertEqual(
                    Set(object.keys),
                    ["botId", "routineId", "mutationId", "expectedRevision", "catalogRevision", "selection"])
                XCTAssertEqual(object["botId"] as? String, "bot_model")
                XCTAssertEqual(object["routineId"] as? String, "routine_model")
                XCTAssertEqual(object["catalogRevision"] as? String, "catalog_1")
                XCTAssertEqual(object["expectedRevision"] as? String, "model_settings_1")
                saves += 1
                key = saves == 1 ? "result" : "conflict"
            } else if wire.url!.path.hasSuffix("/catalog") {
                key = "catalog"
            } else if wire.url!.path.hasSuffix("/runs") {
                key = "runs"
            } else {
                key = "settings"
            }
            return (
                HTTPURLResponse(url: wire.url!, statusCode: 200, httpVersion: nil, headerFields: nil)!,
                try JSONSerialization.data(withJSONObject: XCTUnwrap(fixture[key]))
            )
        }
        let client = makeClient()
        let settings = try await client.routineModelSettings(botId: "bot_model", routineId: "routine_model")
        XCTAssertEqual(settings.selection.primary?.thinkingLevel, .high)
        let catalog = try await client.routineModelCatalog(botId: "bot_model", routineId: "routine_model")
        XCTAssertEqual(catalog.providers.count, 2)
        let runs = try await client.routineModelRuns(botId: "bot_model", routineId: "routine_model")
        XCTAssertEqual(runs.first?.submissionId, "9007199254740993")
        guard case .accepted = try await client.saveRoutineModel(request) else {
            return XCTFail("Accepted bare result")
        }
        guard case .rejected(.conflict, _) = try await client.saveRoutineModel(request) else {
            return XCTFail("Business conflict remains HTTP200")
        }
        XCTAssertEqual(
            paths,
            [
                "/api/aiden/v1/bots/bot_model/routine-models/routine_model",
                "/api/aiden/v1/bots/bot_model/routine-models/routine_model/catalog",
                "/api/aiden/v1/bots/bot_model/routine-models/routine_model/runs",
                "/api/aiden/v1/bots/bot_model/routine-models/routine_model",
                "/api/aiden/v1/bots/bot_model/routine-models/routine_model",
            ])
    }

    func testRoutineModelRejectsCrossRoutineReceiptAndAggregateOverflow() async throws {
        let url = try XCTUnwrap(Bundle(for: Self.self).url(forResource: "bot-routine-models", withExtension: "json"))
        let fixture = try XCTUnwrap(JSONSerialization.jsonObject(with: Data(contentsOf: url)) as? [String: Any])
        var object = try XCTUnwrap(fixture["settings"] as? [String: Any])
        object["routineId"] = "other"
        var body = try JSONSerialization.data(withJSONObject: object)
        AidenRemoteMockURLProtocol.handler = { wire in
            (HTTPURLResponse(url: wire.url!, statusCode: 200, httpVersion: nil, headerFields: nil)!, body)
        }
        do {
            _ = try await makeClient().routineModelSettings(botId: "bot_model", routineId: "routine_model")
            XCTFail("Wrong routine")
        } catch {}
        object = try XCTUnwrap(fixture["settings"] as? [String: Any])
        object["safeFuture"] = String(repeating: "x", count: 900 * 1024)
        body = try JSONSerialization.data(withJSONObject: object)
        do {
            _ = try await makeClient().routineModelSettings(botId: "bot_model", routineId: "routine_model")
            XCTFail("Budget")
        } catch {}
        let request = try AidenRemoteJSONDecoder.decode(
            AidenRoutineModelSave.self, from: JSONSerialization.data(withJSONObject: XCTUnwrap(fixture["save"])))
        var result = try XCTUnwrap(fixture["result"] as? [String: Any])
        result["mutationId"] = UUID().uuidString
        body = try JSONSerialization.data(withJSONObject: result)
        do {
            _ = try await makeClient().saveRoutineModel(request)
            XCTFail("Wrong nonce")
        } catch {}
    }

    func testResumeStatusAndExplicitAcknowledgementUseExactBodyAndStableKey() async throws {
        let key = UUID()
        var bodies: [[String: Any]] = []
        AidenRemoteMockURLProtocol.handler = { wire in
            if wire.httpMethod == "GET" {
                XCTAssertEqual(wire.url!.path, "/api/aiden/v1/bots/bot_model/routine-resume-status")
                return (
                    HTTPURLResponse(url: wire.url!, statusCode: 200, httpVersion: nil, headerFields: nil)!,
                    Data(
                        #"{"requiresUnknownCostAcknowledgement":true,"interruptedSubmissionId":"9007199254740993","costReceiptId":"cost_aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa"}"#
                            .utf8)
                )
            }
            XCTAssertEqual(wire.url!.path, "/api/aiden/v1/bots/bot_model/resume")
            XCTAssertEqual(wire.value(forHTTPHeaderField: "Idempotency-Key"), key.uuidString.lowercased())
            bodies.append(try XCTUnwrap(JSONSerialization.jsonObject(with: Self.bodyData(wire)) as? [String: Any]))
            return (
                HTTPURLResponse(url: wire.url!, statusCode: 200, httpVersion: nil, headerFields: nil)!,
                Data(#"{"state":"running","interrupted":false}"#.utf8)
            )
        }
        let client = makeClient()
        let status = try await client.botRoutineResumeStatus(botId: "bot_model")
        XCTAssertTrue(status.requiresUnknownCostAcknowledgement)
        _ = try await client.resumeBotSession(
            botId: "bot_model", idempotencyKey: key, acknowledgeUnknownCost: true,
            expectedSubmissionId: "9007199254740993", expectedCostReceiptId: "cost_" + String(repeating: "a", count: 64)
        )
        _ = try await client.resumeBotSession(botId: "bot_model", idempotencyKey: key, acknowledgeUnknownCost: false)
        XCTAssertEqual(bodies[0].count, 3)
        XCTAssertEqual(bodies[0]["expectedCostReceiptId"] as? String, "cost_" + String(repeating: "a", count: 64))
        XCTAssertEqual(bodies[0]["expectedSubmissionId"] as? String, "9007199254740993")
        XCTAssertEqual(bodies[0]["acknowledgeUnknownCost"] as? Bool, true)
        XCTAssertTrue(bodies[1].isEmpty)
        do {
            _ = try await client.resumeBotSession(
                botId: "bot_model", idempotencyKey: UUID(), acknowledgeUnknownCost: true,
                expectedSubmissionId: "9007199254740993")
            XCTFail("A missing receipt must fail before transmission")
        } catch {}
        XCTAssertEqual(bodies.count, 2)
    }

    func testRoutineModelDirectoryIsPassiveAndRejectsCrossBotOwnership() async throws {
        let url = try XCTUnwrap(Bundle(for: Self.self).url(forResource: "bot-routine-models", withExtension: "json"))
        let fixture = try XCTUnwrap(JSONSerialization.jsonObject(with: Data(contentsOf: url)) as? [String: Any])
        var directory = try XCTUnwrap(fixture["directory"] as? [String: Any])
        AidenRemoteMockURLProtocol.handler = { wire in
            XCTAssertEqual(wire.httpMethod, "GET")
            XCTAssertNil(wire.httpBody)
            XCTAssertEqual(wire.url!.path, "/api/aiden/v1/bots/bot_model/routine-models")
            return (
                HTTPURLResponse(url: wire.url!, statusCode: 200, httpVersion: nil, headerFields: nil)!,
                try JSONSerialization.data(withJSONObject: directory)
            )
        }
        let listed = try await makeClient().routineModelDirectory(botId: "bot_model")
        XCTAssertEqual(listed.routines.map(\.kind), [.scheduled, .event, .watch])
        directory["botId"] = "other"
        do {
            _ = try await makeClient().routineModelDirectory(botId: "bot_model")
            XCTFail("Other Bot’s directory")
        } catch {}
    }

    func testRoutineModelCapabilityIsNegotiatedAlone() async throws {
        AidenRemoteMockURLProtocol.handler = { request in
            let body = try XCTUnwrap(JSONSerialization.jsonObject(with: Self.bodyData(request)) as? [String: Any])
            XCTAssertEqual(body["accepts"] as? [String], ["bot:routine-models"])
            return (
                HTTPURLResponse(url: request.url!, statusCode: 200, httpVersion: nil, headerFields: nil)!,
                Data(#"{"capabilities":["server:read","chat:read","bot:read","bot:write","bot:routine-models"]}"#.utf8)
            )
        }
        let grants = try await makeClient().updateDeviceCapabilities(accepts: [.botRoutineModels])
        XCTAssertTrue(grants.contains(.botRoutineModels))
    }

    func testPeerRoutesUseBoundedBareDTOsExactFlatBodiesAndStableMutationIDs() async throws {
        let url = try XCTUnwrap(Bundle(for: Self.self).url(forResource: "bot-peers", withExtension: "json"))
        let f = try XCTUnwrap(JSONSerialization.jsonObject(with: Data(contentsOf: url)) as? [String: Any])
        let approve = try AidenRemoteJSONDecoder.decode(
            AidenPeerMutation.self, from: JSONSerialization.data(withJSONObject: XCTUnwrap(f["approve"])))
        let stop = try AidenRemoteJSONDecoder.decode(
            AidenPeerStopMutation.self, from: JSONSerialization.data(withJSONObject: XCTUnwrap(f["stop"])))
        var paths: [String] = []
        var writes = 0
        AidenRemoteMockURLProtocol.handler = { wire in
            let path = wire.url!.path
            paths.append(path)
            XCTAssertNil(wire.url?.query)
            let key: String
            if wire.httpMethod == "POST" {
                writes += 1
                let body = try XCTUnwrap(JSONSerialization.jsonObject(with: Self.bodyData(wire)) as? [String: Any])
                XCTAssertEqual(body["botId"] as? String, "bot_planner")
                if path.hasSuffix("/stop") {
                    key = "stopAccepted"
                    XCTAssertEqual(Set(body.keys), ["botId", "exchangeId", "mutationId", "expectedRevision"])
                    XCTAssertEqual(body["mutationId"] as? String, stop.mutationId.uuidString)
                    XCTAssertEqual(body["exchangeId"] as? String, "exchange_one")
                } else {
                    key = "accepted"
                    XCTAssertEqual(
                        Set(body.keys),
                        ["action", "botId", "mutationId", "expectedRevision", "catalogRevision", "peerBotId"])
                    XCTAssertEqual(body["mutationId"] as? String, approve.mutationId.uuidString)
                    XCTAssertEqual(body["peerBotId"] as? String, "bot_researcher")
                }
            } else {
                XCTAssertEqual(wire.httpMethod, "GET")
                XCTAssertNil(wire.httpBody)
                XCTAssertNil(wire.httpBodyStream)
                if path.hasSuffix("/catalog") {
                    key = "catalog"
                } else if path.hasSuffix("/evidence/source") {
                    key = "evidence"
                } else if path.hasSuffix("/exchange_one") {
                    key = "detail"
                } else if path.hasSuffix("/peer-exchanges") {
                    key = "exchanges"
                } else {
                    key = "settings"
                }
            }
            return (
                HTTPURLResponse(url: wire.url!, statusCode: 200, httpVersion: nil, headerFields: nil)!,
                try JSONSerialization.data(withJSONObject: XCTUnwrap(f[key]))
            )
        }
        let c = makeClient()
        _ = try await c.botPeerSettings(botId: "bot_planner")
        _ = try await c.botPeerCatalog(botId: "bot_planner")
        _ = try await c.mutateBotPeers(approve)
        _ = try await c.mutateBotPeers(approve)
        _ = try await c.botPeerExchanges(botId: "bot_planner")
        _ = try await c.botPeerExchange(botId: "bot_planner", exchangeId: "exchange_one")
        _ = try await c.stopBotPeerExchange(stop)
        let evidence = try await c.botPeerEvidence(botId: "bot_planner", exchangeId: "exchange_one", kind: .source)
        XCTAssertEqual(evidence.entryId, "9007199254740995")
        XCTAssertEqual(writes, 3)
        XCTAssertEqual(
            paths,
            [
                "peers", "peers/catalog", "peers", "peers", "peer-exchanges", "peer-exchanges/exchange_one",
                "peer-exchanges/exchange_one/stop", "peer-exchanges/exchange_one/evidence/source",
            ].map { "/api/aiden/v1/bots/bot_planner/" + $0 })
    }

    func testPeerWireRejectsCrossBotExchangeNonceAndResponseBudgets() async throws {
        let url = try XCTUnwrap(Bundle(for: Self.self).url(forResource: "bot-peers", withExtension: "json"))
        let f = try XCTUnwrap(JSONSerialization.jsonObject(with: Data(contentsOf: url)) as? [String: Any])
        var response = f["settings"] as! [String: Any]
        response["botId"] = "unrelated"
        AidenRemoteMockURLProtocol.handler = { wire in
            (
                HTTPURLResponse(url: wire.url!, statusCode: 200, httpVersion: nil, headerFields: nil)!,
                try JSONSerialization.data(withJSONObject: response)
            )
        }
        do {
            _ = try await makeClient().botPeerSettings(botId: "bot_planner")
            XCTFail("Cross Bot")
        } catch {}
        response = f["detail"] as! [String: Any]
        response["id"] = "another_exchange"
        do {
            _ = try await makeClient().botPeerExchange(botId: "bot_planner", exchangeId: "exchange_one")
            XCTFail("Cross exchange")
        } catch {}
        response = f["accepted"] as! [String: Any]
        response["mutationId"] = UUID().uuidString
        let approve = try AidenRemoteJSONDecoder.decode(
            AidenPeerMutation.self, from: JSONSerialization.data(withJSONObject: XCTUnwrap(f["approve"])))
        do {
            _ = try await makeClient().mutateBotPeers(approve)
            XCTFail("Cross nonce")
        } catch {}
        response = f["settings"] as! [String: Any]
        response["routingDescription"] = String(repeating: "x", count: 900 * 1024)
        do {
            _ = try await makeClient().botPeerSettings(botId: "bot_planner")
            XCTFail("Response budget")
        } catch {}
        response = f["evidence"] as! [String: Any]
        response["kind"] = "result"
        do {
            _ = try await makeClient().botPeerEvidence(botId: "bot_planner", exchangeId: "exchange_one", kind: .source)
            XCTFail("Cross evidence kind")
        } catch {}
    }

    func testPeerMalformedPathAndMutationFailBeforeNetworkAndBusinessConflictStaysTyped() async throws {
        var requests = 0
        AidenRemoteMockURLProtocol.handler = { wire in
            requests += 1
            return (
                HTTPURLResponse(url: wire.url!, statusCode: 200, httpVersion: nil, headerFields: nil)!,
                Data(#"{"ok":false,"code":"conflict","error":"Review current pair settings"}"#.utf8)
            )
        }
        let c = makeClient()
        do {
            _ = try await c.botPeerExchange(botId: "bot_planner", exchangeId: "../all")
            XCTFail()
        } catch {}
        do {
            _ = try await c.mutateBotPeers(
                .init(action: .approve, botId: "bot_planner", expectedRevision: "r", peerBotId: "peer"))
            XCTFail()
        } catch {}
        XCTAssertEqual(requests, 0)
        let reply = try await c.mutateBotPeers(
            .init(
                action: .describe, botId: "bot_planner", expectedRevision: "r", routingDescription: "A helpful reviewer"
            ))
        guard case .rejected(.conflict, _, nil) = reply else { return XCTFail("HTTP200 business conflict") }
        XCTAssertEqual(requests, 1)
    }

    func testPeerCapabilityNegotiatedAloneAndPeerNotificationUsesExistingFeed() async throws {
        AidenRemoteMockURLProtocol.handler = { request in
            if request.httpMethod == "POST" {
                let body = try XCTUnwrap(JSONSerialization.jsonObject(with: Self.bodyData(request)) as? [String: Any])
                XCTAssertEqual(body["accepts"] as? [String], ["bot:peers"])
                return (
                    HTTPURLResponse(url: request.url!, statusCode: 200, httpVersion: nil, headerFields: nil)!,
                    Data(#"{"capabilities":["bot:read","chat:read","bot:peers"]}"#.utf8)
                )
            }
            XCTAssertEqual(request.url!.path, "/api/aiden/v1/bots/routine-notifications")
            XCTAssertEqual(
                URLComponents(url: request.url!, resolvingAgainstBaseURL: false)?.queryItems?.first?.name, "since")
            return (
                HTTPURLResponse(url: request.url!, statusCode: 200, httpVersion: nil, headerFields: nil)!,
                Data(
                    #"{"notifications":[{"id":"peer_final_one","kind":"peer","botId":"bot_planner","botName":"Planner","routineName":"Review complete","finishedAt":"2026-11-03T12:00:00.000Z","preview":"Researcher supplied a result."}],"now":"2026-11-03T12:00:01.000Z"}"#
                        .utf8)
            )
        }
        let c = makeClient()
        let grants = try await c.updateDeviceCapabilities(accepts: [.botPeers])
        XCTAssertTrue(grants.contains(.botPeers))
        let feed = try await c.botRoutineNotifications(since: "2026-11-03T11:00:00.000Z")
        XCTAssertEqual(feed.notifications.first?.kind, .peer)
        XCTAssertNil(feed.notifications.first?.routineId)
    }

    func testBotPlanResponseRouteBodyHeaderAndStrictReceiptIdentity() async throws {
        let botId = "bot:00000000-0000-4000-8000-000000000056"
        for (decision, body) in [(AidenBotPlanDecision.approve, "approve"), (.notNow, "not_now"), (.stop, "stop")] {
            let key = UUID()
            AidenRemoteMockURLProtocol.handler = { request in
                XCTAssertEqual(request.httpMethod, "POST")
                XCTAssertEqual(request.url?.path, "/api/aiden/v1/bots/\(botId)/plans/plan-fixture-56/respond")
                XCTAssertEqual(request.value(forHTTPHeaderField: "Idempotency-Key"), key.uuidString.lowercased())
                XCTAssertEqual(try Self.jsonBody(request) as NSDictionary, ["decision": body] as NSDictionary)
                return Self.response(
                    for: request, status: 200, json: "{\"planId\":\"plan-fixture-56\",\"status\":\"stopped\"}")
            }
            let receipt = try await makeClient().respondBotPlan(
                botId: botId, planId: "plan-fixture-56", request: AidenBotPlanRespondRequest(decision: decision),
                idempotencyKey: key)
            XCTAssertEqual(receipt.status, .stopped)
        }
        for receipt in [
            "{\"planId\":\"wrong-plan\",\"status\":\"active\"}",
            "{\"planId\":\"plan-fixture-56\",\"status\":\"pending\"}",
            "{\"planId\":\"plan-fixture-56\",\"status\":\"active\",\"revision\":1}",
        ] {
            AidenRemoteMockURLProtocol.handler = { request in Self.response(for: request, status: 200, json: receipt) }
            do {
                _ = try await makeClient().respondBotPlan(
                    botId: botId, planId: "plan-fixture-56", request: .init(decision: .approve), idempotencyKey: UUID())
                XCTFail("An invalid plan receipt was accepted")
            } catch {}
        }
    }

    func testAllowedClientRoutesCursorRemoveAndRejectsForeignBot() async throws {
        let botId = "bot:00000000-0000-4000-8000-000000000057"
        let cursor = "cur_" + String(repeating: "A", count: 43)
        AidenRemoteMockURLProtocol.handler = { request in
            XCTAssertEqual(request.httpMethod, "GET")
            XCTAssertEqual(request.url?.path, "/api/aiden/v1/bots/\(botId)/allowed")
            XCTAssertEqual(
                URLComponents(url: request.url!, resolvingAgainstBaseURL: false)?.queryItems,
                [URLQueryItem(name: "cursor", value: cursor)])
            return Self.response(for: request, status: 200, json: "{\"botId\":\"\(botId)\",\"entries\":[]}")
        }
        let page = try await makeClient().botAllowed(botId: botId, cursor: cursor)
        XCTAssertTrue(page.entries.isEmpty)
        AidenRemoteMockURLProtocol.handler = { request in
            XCTAssertEqual(request.httpMethod, "POST")
            XCTAssertEqual(request.url?.path, "/api/aiden/v1/bots/\(botId)/allowed/allowed-rule-01/remove")
            XCTAssertTrue(try Self.jsonBody(request).isEmpty)
            return Self.response(for: request, status: 200, json: "{\"botId\":\"\(botId)\",\"entries\":[]}")
        }
        _ = try await makeClient().removeBotAllowed(botId: botId, entryId: "allowed-rule-01")
        AidenRemoteMockURLProtocol.handler = { request in
            Self.response(
                for: request, status: 200,
                json: "{\"botId\":\"bot:00000000-0000-4000-8000-000000000058\",\"entries\":[]}")
        }
        do {
            _ = try await makeClient().botAllowed(botId: botId)
            XCTFail("Foreign Bot accepted")
        } catch {}
    }

    private func makeClient() -> AidenRemoteClient {
        AidenRemoteClient(
            endpoint: URL(string: "https://aiden.test/api/aiden/v1")!,
            credential: "device-credential",
            session: makeSession()
        )
    }

    private func makeSession() -> URLSession {
        let configuration = URLSessionConfiguration.ephemeral
        configuration.protocolClasses = [AidenRemoteMockURLProtocol.self]
        configuration.httpAdditionalHeaders = [AidenRemoteMockURLProtocol.epochHeader: AidenRemoteMockURLProtocol.epoch]
        return URLSession(configuration: configuration)
    }

    private static func remoteDate(_ text: String) throws -> Date {
        try AidenRemoteJSONDecoder.decode(AidenRemoteTimestamp.self, from: Data("\"\(text)\"".utf8)).date
    }

    private func sampleChatForInbox(id: String, workspaceId: String) -> AidenChat {
        AidenChat(
            id: id,
            workspaceId: workspaceId,
            title: "Idle fixture chat",
            providerId: "openai",
            modelId: "gpt-5.6",
            messages: [],
            createdAt: Date(timeIntervalSince1970: 1_787_078_000),
            updatedAt: Date(timeIntervalSince1970: 1_787_079_000),
            revision: "revision-inbox"
        )
    }

    private func botFixtureData(at keyPath: [String]) throws -> Data {
        let fixtureURL = try XCTUnwrap(
            Bundle(for: Self.self).url(forResource: "contract", withExtension: "json")
        )
        var value: Any = try JSONSerialization.jsonObject(with: Data(contentsOf: fixtureURL))
        for key in keyPath {
            value = try XCTUnwrap((value as? [String: Any])?[key])
        }
        return try JSONSerialization.data(withJSONObject: value, options: [.sortedKeys])
    }

    private func botFixtureValue<Value: Decodable>(at keyPath: [String]) throws -> Value {
        try AidenRemoteJSONDecoder.decode(Value.self, from: botFixtureData(at: keyPath))
    }

    private func assertInvalidResponse<Value>(
        file: StaticString = #filePath,
        line: UInt = #line,
        _ operation: () async throws -> Value
    ) async {
        do {
            _ = try await operation()
            XCTFail("Expected an invalid response.", file: file, line: line)
        } catch let error as AidenRemoteClientError {
            guard case .invalidResponse = error else {
                XCTFail("Expected invalidResponse, got \(error).", file: file, line: line)
                return
            }
        } catch {
            XCTFail("Expected AidenRemoteClientError, got \(error).", file: file, line: line)
        }
    }

    private func assertUnexpectedStatus<Value>(
        _ expectedStatus: Int,
        file: StaticString = #filePath,
        line: UInt = #line,
        _ operation: () async throws -> Value
    ) async {
        do {
            _ = try await operation()
            XCTFail("Expected an unexpected HTTP status.", file: file, line: line)
        } catch let error as AidenRemoteClientError {
            guard case .unexpectedStatus(let status) = error, status == expectedStatus else {
                XCTFail("Expected status \(expectedStatus), got \(error).", file: file, line: line)
                return
            }
        } catch {
            XCTFail("Expected AidenRemoteClientError, got \(error).", file: file, line: line)
        }
    }

    private static func pngData(width: Int, height: Int, color: UIColor) -> Data {
        let format = UIGraphicsImageRendererFormat()
        format.scale = 1
        return UIGraphicsImageRenderer(
            size: CGSize(width: width, height: height),
            format: format
        ).pngData { context in
            color.setFill()
            context.fill(CGRect(x: 0, y: 0, width: width, height: height))
        }
    }

    private static func animatedPNGData() throws -> Data {
        let mutableData = NSMutableData()
        let destination = try XCTUnwrap(
            CGImageDestinationCreateWithData(mutableData, "public.png" as CFString, 2, nil)
        )
        CGImageDestinationSetProperties(
            destination,
            [kCGImagePropertyPNGDictionary: [kCGImagePropertyAPNGLoopCount: 0]] as CFDictionary
        )
        let format = UIGraphicsImageRendererFormat()
        format.scale = 1
        for color in [UIColor.systemIndigo, UIColor.systemOrange] {
            let image = try XCTUnwrap(
                UIGraphicsImageRenderer(
                    size: CGSize(width: 512, height: 512),
                    format: format
                ).image { context in
                    color.setFill()
                    context.fill(CGRect(x: 0, y: 0, width: 512, height: 512))
                }.cgImage
            )
            CGImageDestinationAddImage(
                destination,
                image,
                [
                    kCGImagePropertyPNGDictionary: [
                        kCGImagePropertyAPNGDelayTime: 0.1,
                        kCGImagePropertyAPNGUnclampedDelayTime: 0.1,
                    ]
                ] as CFDictionary
            )
        }
        guard CGImageDestinationFinalize(destination) else {
            throw CocoaError(.fileWriteUnknown)
        }
        return mutableData as Data
    }

    private func makeBootstrap(now: Date) -> AidenRemoteContractFixture.PairingBootstrap {
        AidenRemoteContractFixture.PairingBootstrap(
            protocolVersion: 1,
            instanceId: "instance-1",
            endpoint: URL(string: "https://aiden.test/api/aiden/v1")!,
            serverSpkiSha256: "sha256/\(Data(repeating: 7, count: 32).base64EncodedString())",
            secret: String(repeating: "B", count: 43),
            expiresAt: now.addingTimeInterval(120)
        )
    }

    private func makeSystemTrust() -> AidenRemoteContractFixture.PairingTrust {
        AidenRemoteContractFixture.PairingTrust(mode: .system)
    }

    private func makePairingPayload(
        bootstrap: AidenRemoteContractFixture.PairingBootstrap
    ) -> AidenRemoteContractFixture.PairingPayload {
        AidenRemoteContractFixture.PairingPayload(
            bootstrap: bootstrap,
            trust: makeSystemTrust()
        )
    }

    private func makeExchange(
        instanceId: String,
        deviceId: String,
        credential: String,
        endpoint: URL = URL(string: "https://aiden.test/api/aiden/v1")!,
        capabilities: [AidenRemoteCapability] = [.serverRead, .workspaceRead]
    ) -> AidenRemoteContractFixture.PairingExchange {
        AidenRemoteContractFixture.PairingExchange(
            protocolVersion: 1,
            instanceId: instanceId,
            deviceId: deviceId,
            credential: credential,
            capabilities: capabilities,
            endpoint: endpoint,
            serverSpkiSha256: "sha256/\(Data(repeating: 7, count: 32).base64EncodedString())"
        )
    }

    private static func jsonBody(_ request: URLRequest) throws -> [String: Any] {
        let data = try bodyData(request)
        return try XCTUnwrap(JSONSerialization.jsonObject(with: data) as? [String: Any])
    }

    private static func bodyData(_ request: URLRequest) throws -> Data {
        if let body = request.httpBody { return body }
        let stream = try XCTUnwrap(request.httpBodyStream)
        stream.open()
        defer { stream.close() }
        var data = Data()
        var buffer = [UInt8](repeating: 0, count: 4_096)
        while stream.hasBytesAvailable {
            let count = stream.read(&buffer, maxLength: buffer.count)
            guard count >= 0 else { throw stream.streamError ?? URLError(.cannotDecodeRawData) }
            if count == 0 { break }
            data.append(buffer, count: count)
        }
        return data
    }

    private static func gunzip(_ input: Data) throws -> Data {
        var stream = z_stream()
        guard
            inflateInit2_(
                &stream, MAX_WBITS + 16, ZLIB_VERSION,
                Int32(MemoryLayout<z_stream>.size)) == Z_OK
        else { throw URLError(.cannotDecodeRawData) }
        defer { inflateEnd(&stream) }
        let capacity = 128 * 1_024
        var output = Data(count: capacity)
        let written = try input.withUnsafeBytes { source in
            try output.withUnsafeMutableBytes { destination in
                stream.next_in = UnsafeMutablePointer<Bytef>(mutating: source.bindMemory(to: Bytef.self).baseAddress)
                stream.avail_in = uInt(input.count)
                stream.next_out = destination.bindMemory(to: Bytef.self).baseAddress
                stream.avail_out = uInt(capacity)
                guard inflate(&stream, Z_FINISH) == Z_STREAM_END else { throw URLError(.cannotDecodeRawData) }
                return Int(stream.total_out)
            }
        }
        output.count = written
        return output
    }

    private static func workspaceResponse(
        for request: URLRequest,
        status: Int,
        revision: String
    ) -> (HTTPURLResponse, Data) {
        response(
            for: request,
            status: status,
            json: """
                {"id":"workspace-1","name":"New Workspace","permission":"full",
                "hasFolder":false,"isManagedWorktree":false,
                "createdAt":"2026-08-19T07:00:00.000Z",
                "updatedAt":"2026-08-19T07:01:00.000Z","revision":"\(revision)"}
                """
        )
    }

    private static func chatResponse(
        for request: URLRequest,
        status: Int,
        revision: String,
        title: String = "New Chat",
        id: String = "chat-1"
    ) -> (HTTPURLResponse, Data) {
        response(
            for: request,
            status: status,
            json: """
                {"id":"\(id)","workspaceId":"workspace-1","title":"\(title)","messages":[],
                "createdAt":"2026-08-19T07:00:00.000Z","updatedAt":"2026-08-19T07:00:01.000Z",
                "revision":"\(revision)"}
                """
        )
    }

    private static func streamStatusResponse(
        for request: URLRequest,
        state: String
    ) -> (HTTPURLResponse, Data) {
        response(
            for: request,
            status: state == "cancelled" ? 202 : 200,
            json: """
                {"streamId":"stream-1","chatId":"chat-1","turnId":"turn-1","state":"\(state)",
                "lastSequence":3,"updatedAt":"2026-08-19T07:00:01.000Z"}
                """
        )
    }

    private static func response(
        for request: URLRequest,
        status: Int,
        json: String
    ) -> (HTTPURLResponse, Data) {
        let response = HTTPURLResponse(
            url: request.url!,
            statusCode: status,
            httpVersion: nil,
            headerFields: ["Content-Type": "application/json"]
        )!
        return (response, Data(json.utf8))
    }

    private static func response(
        for request: URLRequest,
        status: Int,
        data: Data
    ) -> (HTTPURLResponse, Data) {
        let response = HTTPURLResponse(
            url: request.url!,
            statusCode: status,
            httpVersion: nil,
            headerFields: ["Content-Type": "application/json"]
        )!
        return (response, data)
    }

    private static func imageResponse(
        for request: URLRequest,
        status: Int,
        data: Data,
        headers: [String: String] = [
            "Cache-Control": "no-store",
            "X-Content-Type-Options": "nosniff",
        ]
    ) -> (HTTPURLResponse, Data) {
        var responseHeaders = headers
        responseHeaders["Content-Type"] = "image/png"
        responseHeaders["Content-Length"] = String(data.count)
        let response = HTTPURLResponse(
            url: request.url!,
            statusCode: status,
            httpVersion: nil,
            headerFields: responseHeaders
        )!
        return (response, data)
    }
}

private actor AidenInstallationDataRaceProbe {
    private var entered = false
    private var released = false
    private var enteredWaiters: [CheckedContinuation<Void, Never>] = []
    private var releaseWaiters: [CheckedContinuation<Void, Never>] = []

    func markEntered() {
        entered = true
        let waiters = enteredWaiters
        enteredWaiters.removeAll()
        for waiter in waiters { waiter.resume() }
    }

    func waitUntilEntered() async {
        guard !entered else { return }
        await withCheckedContinuation { enteredWaiters.append($0) }
    }

    func waitForRelease() async {
        guard !released else { return }
        await withCheckedContinuation { releaseWaiters.append($0) }
    }

    func release() {
        released = true
        let waiters = releaseWaiters
        releaseWaiters.removeAll()
        for waiter in waiters { waiter.resume() }
    }
}

private final class AidenRemoteMockURLProtocol: URLProtocol {
    static var handler: ((URLRequest) throws -> (HTTPURLResponse, Data))?
    /// A request this returns a semaphore for is answered off the loading
    /// thread once the semaphore is signalled, so the session's other
    /// requests keep being answered while it is held.
    static var hold: ((URLRequest) -> DispatchSemaphore?)?
    /// Sessions carry the epoch of the test that made them. A request an
    /// earlier test left behind (a cancelled `async let` can still reach
    /// `startLoading`) fails instead of answering from a later test's handler.
    static let epochHeader = "X-Aiden-Test-Epoch"
    static var epoch = UUID().uuidString

    override class func canInit(with request: URLRequest) -> Bool { true }
    override class func canonicalRequest(for request: URLRequest) -> URLRequest { request }

    override func startLoading() {
        guard request.value(forHTTPHeaderField: Self.epochHeader) == Self.epoch else {
            client?.urlProtocol(self, didFailWithError: URLError(.cancelled))
            return
        }
        guard let handler = Self.handler else {
            client?.urlProtocol(self, didFailWithError: URLError(.badServerResponse))
            return
        }
        if let gate = Self.hold?(request) {
            let request = request
            let epoch = Self.epoch
            DispatchQueue.global().async {
                // The test opens the gate when its scenario is ready, however
                // long a busy runner takes to get there. A gate its test never
                // opened is a test that went wrong: the request fails once that
                // test has ended, rather than answer as if it had been let go.
                while gate.wait(timeout: .now() + 0.1) == .timedOut {
                    guard Self.epoch == epoch else {
                        self.client?.urlProtocol(self, didFailWithError: URLError(.cancelled))
                        return
                    }
                }
                self.answer(request, with: handler)
            }
            return
        }
        answer(request, with: handler)
    }

    private func answer(_ request: URLRequest, with handler: (URLRequest) throws -> (HTTPURLResponse, Data)) {
        do {
            let (response, data) = try handler(request)
            client?.urlProtocol(self, didReceive: response, cacheStoragePolicy: .notAllowed)
            client?.urlProtocol(self, didLoad: data)
            client?.urlProtocolDidFinishLoading(self)
        } catch {
            client?.urlProtocol(self, didFailWithError: error)
        }
    }

    override func stopLoading() {}
}

private final class AidenRemoteMemoryKeychain: KeychainStoring {
    var values: [KeychainStore.Key: String] = [:]
    var scoped: [String: String] = [:]
    var failingSaveKeys: Set<KeychainStore.Key> = []
    var failingScopedSaveScopes: Set<String> = []
    var failingScopedDeleteScopes: Set<String> = []

    func save(_ value: String, forKey key: KeychainStore.Key) throws {
        if failingSaveKeys.contains(key) { throw CocoaError(.fileWriteUnknown) }
        values[key] = value
    }
    func load(_ key: KeychainStore.Key) throws -> String? { values[key] }
    func delete(_ key: KeychainStore.Key) throws { values[key] = nil }

    func save(_ value: String, forKey key: KeychainStore.Key, scope: String) throws {
        if failingScopedSaveScopes.contains(scope) { throw CocoaError(.fileWriteUnknown) }
        scoped[KeychainStore.scopedKey(key, scope: scope)] = value
    }

    private(set) var scopedLoadCount = 0

    func load(_ key: KeychainStore.Key, scope: String) throws -> String? {
        scopedLoadCount += 1
        return scoped[KeychainStore.scopedKey(key, scope: scope)]
    }

    func delete(_ key: KeychainStore.Key, scope: String) throws {
        if failingScopedDeleteScopes.contains(scope) { throw CocoaError(.fileWriteUnknown) }
        scoped[KeychainStore.scopedKey(key, scope: scope)] = nil
    }
}

// MARK: Inbox swipe writes (AidenHomeModel)

extension AidenRemoteClientTests {
    private struct InboxHome {
        let home: AidenHomeModel
        let coordinator: AidenRemoteCoordinator
        let cache: AidenChatCache
        let root: URL
    }

    private static let otherMacID = "instance-inbox-other"

    private static let inboxChatID = "chat_inbox_triage_01"

    /// One idle row on a connected Mac, loaded through the real Home load.
    /// `triage` answers each `POST …/triage` (its body and Idempotency-Key);
    /// `markRead` answers each `POST …/read`. With `otherMac` a second,
    /// empty Mac is paired too, to switch to.
    @MainActor
    private func makeInboxHome(
        features: [String] = [AidenServer.chatTriageFeature, AidenServer.chatReadStateFeature],
        failed: Bool = false,
        otherMac: Bool = false,
        triage: @escaping (URLRequest, [String: Any]) -> (Int, String),
        markRead: @escaping () -> Int = { 204 },
        summaryReads: @escaping () -> Void = {},
        summaryOverride: @escaping () -> String? = { nil }
    ) async throws -> InboxHome {
        let root = FileManager.default.temporaryDirectory
            .appending(path: "aiden-inbox-home-\(UUID().uuidString)", directoryHint: .isDirectory)
        let cache = AidenChatCache(root: root)
        let store = AidenInstallationStore(keychain: AidenRemoteMemoryKeychain())
        let otherCredential = String(repeating: "O", count: 43)
        if otherMac {
            _ = try store.savePairing(
                makeExchange(
                    instanceId: Self.otherMacID,
                    deviceId: "device-inbox-other",
                    credential: otherCredential,
                    capabilities: [.serverRead, .workspaceRead, .chatRead, .chatWrite]
                ), trust: makeSystemTrust(), name: "Other Mac")
        }
        let exchange = makeExchange(
            instanceId: "instance-inbox",
            deviceId: "device-inbox",
            credential: String(repeating: "I", count: 43),
            capabilities: [.serverRead, .workspaceRead, .chatRead, .chatWrite]
        )
        _ = try store.savePairing(exchange, trust: makeSystemTrust(), name: "Inbox Mac")
        let session = makeSession()
        let featureList = (features + [AidenServer.chatSummariesFeature]).map { "\"\($0)\"" }.joined(separator: ",")
        let row = """
            {"summaries":[{"id":"\(Self.inboxChatID)","workspaceId":"alpha","title":"Reply","titlePending":false,
            "createdAt":"2026-08-18T18:30:00.000Z","updatedAt":"2026-08-18T19:01:00.000Z",
            "revision":"rev_EEEEEEEEEEEEEEEEEEEEEEEEEEEEEEEEEEEEEEEEEEE","activity":"idle","rowState":"idle",
            "unread":true,"lastRunFailed":\(failed),"lastAssistantMessageId":"shown-reply","lastAssistantAt":"2026-08-18T19:01:00.000Z",
            "pinnedAt":"2026-08-18T18:45:00.000Z","triageRevision":3,
            "inboxBucket":"\(failed ? "needs_you" : "pinned")","inboxSortAt":"2026-08-18T19:01:00.000Z"}]}
            """
        AidenRemoteMockURLProtocol.handler = { request in
            if request.value(forHTTPHeaderField: "Authorization")?.contains(otherCredential) == true {
                switch (request.httpMethod, request.url?.path ?? "") {
                case ("GET", "/api/aiden/v1/server"):
                    return Self.response(
                        for: request, status: 200,
                        json: """
                            {"protocolVersion":1,"instanceId":"\(Self.otherMacID)","name":"Other Mac","appVersion":"1.0.0",
                            "capabilities":["server:read","workspace:read","chat:read","chat:write"],
                            "serverCapabilities":["server:read","workspace:read","chat:read","chat:write"],
                            "features":[\(featureList)],"connectionMode":"lan","serverTime":"2026-08-18T19:05:00.000Z"}
                            """)
                case ("GET", "/api/aiden/v1/workspaces"):
                    return Self.response(for: request, status: 200, json: #"{"workspaces":[]}"#)
                case ("GET", "/api/aiden/v1/chat-summaries"):
                    return Self.response(for: request, status: 200, json: #"{"summaries":[]}"#)
                default:
                    return Self.response(for: request, status: 404, json: Self.inboxError("not_found"))
                }
            }
            switch (request.httpMethod, request.url?.path ?? "") {
            case ("GET", "/api/aiden/v1/server"):
                return Self.response(
                    for: request, status: 200,
                    json: """
                        {"protocolVersion":1,"instanceId":"instance-inbox","name":"Inbox Mac","appVersion":"1.0.0",
                        "capabilities":["server:read","workspace:read","chat:read","chat:write"],
                        "serverCapabilities":["server:read","workspace:read","chat:read","chat:write"],
                        "features":[\(featureList)],"connectionMode":"lan","serverTime":"2026-08-18T19:05:00.000Z"}
                        """)
            case ("GET", "/api/aiden/v1/workspaces"):
                return Self.response(for: request, status: 200, json: #"{"workspaces":[]}"#)
            case ("GET", "/api/aiden/v1/chat-summaries"):
                summaryReads()
                return Self.response(for: request, status: 200, json: summaryOverride() ?? row)
            case ("POST", "/api/aiden/v1/chats/\(Self.inboxChatID)/triage"):
                let (status, json) = triage(request, (try? Self.jsonBody(request)) ?? [:])
                return Self.response(for: request, status: status, json: json)
            case ("POST", "/api/aiden/v1/chats/\(Self.inboxChatID)/read"):
                XCTAssertEqual((try? Self.jsonBody(request))?["throughMessageId"] as? String, "shown-reply")
                let status = markRead()
                return Self.response(
                    for: request, status: status,
                    json: status < 300 ? "{}" : Self.inboxError("internal_error", retryable: true))
            default:
                return Self.response(for: request, status: 404, json: Self.inboxError("not_found"))
            }
        }
        let coordinator = AidenRemoteCoordinator(
            installationStore: store,
            clientFactory: { installation, credential in
                AidenRemoteClient(endpoint: installation.endpoint, credential: credential, session: session)
            }
        )
        await coordinator.start()
        XCTAssertEqual(coordinator.connectionState, .connected)
        let home = AidenHomeModel(chatCache: cache)
        await home.load(coordinator: coordinator)
        XCTAssertEqual(home.chats.map(\.id), [Self.inboxChatID])
        return InboxHome(home: home, coordinator: coordinator, cache: cache, root: root)
    }

    private static func inboxError(_ code: String, retryable: Bool = false, currentRevision: String? = nil) -> String {
        let details = currentRevision.map { #","details":{"currentRevision":"\#($0)"}"# } ?? ""
        return #"{"error":{"code":"\#(code)","message":"No.","requestId":"r1","retryable":\#(retryable)\#(details)}}"#
    }

    private static func triageResult(revision: Int, doneAt: String? = nil) -> String {
        let done = doneAt.map { #","doneAt":"\#($0)""# } ?? ""
        return
            #"{"chatId":"\#(inboxChatID)","revision":\#(revision),"updatedAt":"2026-08-18T19:06:00.000Z","pinnedAt":"2026-08-18T18:45:00.000Z"\#(done)}"#
    }

    @MainActor
    func testInboxDoneLandsWithTheHostsTriageAndItsUndoSendsTheBumpedRevision() async throws {
        var bodies: [[String: Any]] = []
        let inbox = try await makeInboxHome(triage: { _, body in
            bodies.append(body)
            return body["done"] as? Bool == true
                ? (200, Self.triageResult(revision: 4, doneAt: "2026-08-18T19:06:00.000Z"))
                : (200, Self.triageResult(revision: 5))
        })
        defer { try? FileManager.default.removeItem(at: inbox.root) }
        let home = inbox.home
        XCTAssertEqual(home.chats[0].inbox.bucket, .pinned)

        let landed = await home.setTriage(.done(true), chatID: Self.inboxChatID, coordinator: inbox.coordinator)

        XCTAssertTrue(landed)
        XCTAssertEqual(bodies.first as NSDictionary?, ["done": true, "ifRevision": 3])
        XCTAssertEqual(home.chats[0].inbox.triageRevision, 4)
        XCTAssertEqual(home.chats[0].inbox.doneAt, try Self.remoteDate("2026-08-18T19:06:00.000Z"))
        // The host's Pinned bucket predates the write, so the phone places the row itself.
        XCTAssertNil(home.chats[0].inbox.bucket)
        XCTAssertNil(home.chats[0].inbox.sortAt)
        XCTAssertNil(
            AidenInbox.placement(for: home.chats[0], isOpen: false, now: Date()).section, "Done hides the row.")
        let notice = try XCTUnwrap(home.inboxNotice)
        XCTAssertEqual(notice.undo, .done(false))

        XCTAssertEqual(notice.revision, 4, "The banner keeps the revision its swipe left.")
        let undone = await home.setTriage(
            try XCTUnwrap(notice.undo), chatID: Self.inboxChatID, coordinator: inbox.coordinator,
            undoRevision: notice.revision
        )

        XCTAssertTrue(undone)
        XCTAssertEqual(
            bodies.last as NSDictionary?, ["done": false, "ifRevision": 4],
            "Undo writes from the revision the first write returned.")
        XCTAssertNil(home.chats[0].inbox.doneAt)
        XCTAssertEqual(home.chats[0].inbox.triageRevision, 5)
        XCTAssertEqual(AidenInbox.placement(for: home.chats[0], isOpen: false, now: Date()).section, .pinned)
    }

    @MainActor
    func testInboxUndoThatConflictsIsNeverRetriedAndLeavesTheChatAsItIs() async throws {
        var bodies: [[String: Any]] = []
        var summaryReads = 0
        let inbox = try await makeInboxHome(
            triage: { _, body in
                bodies.append(body)
                if body["done"] as? Bool == true {
                    return (200, Self.triageResult(revision: 4, doneAt: "2026-08-18T19:06:00.000Z"))
                }
                // Another device changed the chat after the Done landed.
                return (409, Self.inboxError("revision_conflict", currentRevision: "6"))
            },
            summaryReads: { summaryReads += 1 }
        )
        defer { try? FileManager.default.removeItem(at: inbox.root) }
        let home = inbox.home
        let landed = await home.setTriage(.done(true), chatID: Self.inboxChatID, coordinator: inbox.coordinator)
        XCTAssertTrue(landed)
        let undo = try XCTUnwrap(home.inboxNotice?.undo)
        let revision = home.inboxNotice?.revision
        let readsBeforeUndo = summaryReads
        bodies = []

        let undone = await home.setTriage(
            undo, chatID: Self.inboxChatID, coordinator: inbox.coordinator, undoRevision: revision)

        XCTAssertFalse(undone)
        XCTAssertEqual(bodies.count, 1, "Retrying from the host's revision would write over the other device's change.")
        XCTAssertEqual(bodies.first as NSDictionary?, ["done": false, "ifRevision": 4])
        XCTAssertEqual(home.inboxNotice?.message, "That chat changed since, so Undo left it as it is.")
        XCTAssertNil(home.inboxNotice?.undo)
        XCTAssertGreaterThan(summaryReads, readsBeforeUndo, "The Inbox reloads to show what the other device wrote.")
    }

    @MainActor
    func testInboxUndoIsSentAgainstTheSwipesRevisionNotOneAReloadBroughtIn() async throws {
        var bodies: [[String: Any]] = []
        var reloaded: String?
        let inbox = try await makeInboxHome(
            triage: { _, body in
                bodies.append(body)
                if body["done"] as? Bool == true {
                    return (200, Self.triageResult(revision: 4, doneAt: "2026-08-18T19:06:00.000Z"))
                }
                // The host is at revision 5 now, so an Undo from 4 is refused.
                return body["ifRevision"] as? Int == 5
                    ? (200, Self.triageResult(revision: 6))
                    : (409, Self.inboxError("revision_conflict", currentRevision: "5"))
            },
            summaryOverride: { reloaded }
        )
        defer { try? FileManager.default.removeItem(at: inbox.root) }
        let home = inbox.home
        let landed = await home.setTriage(.done(true), chatID: Self.inboxChatID, coordinator: inbox.coordinator)
        XCTAssertTrue(landed)
        let notice = try XCTUnwrap(home.inboxNotice)

        // Another device snoozed the chat after the Done; a reload brings
        // the row in at revision 5 while the banner is still up.
        reloaded = """
            {"summaries":[{"id":"\(Self.inboxChatID)","workspaceId":"alpha","title":"Reply","titlePending":false,
            "createdAt":"2026-08-18T18:30:00.000Z","updatedAt":"2026-08-18T19:07:00.000Z",
            "revision":"rev_EEEEEEEEEEEEEEEEEEEEEEEEEEEEEEEEEEEEEEEEEEE","activity":"idle","rowState":"idle",
            "unread":false,"lastRunFailed":false,"lastAssistantAt":"2026-08-18T19:01:00.000Z",
            "pinnedAt":"2026-08-18T18:45:00.000Z","snoozedUntil":"2099-01-01T09:00:00.000Z","triageRevision":5}]}
            """
        await home.load(coordinator: inbox.coordinator)
        XCTAssertEqual(home.chats.first?.inbox.triageRevision, 5)
        bodies = []

        let undone = await home.setTriage(
            try XCTUnwrap(notice.undo), chatID: Self.inboxChatID, coordinator: inbox.coordinator,
            undoRevision: notice.revision
        )

        XCTAssertFalse(undone)
        XCTAssertEqual(
            bodies.map { $0 as NSDictionary }, [["done": false, "ifRevision": 4] as NSDictionary],
            "Sent once, at the swipe's revision.")
        XCTAssertEqual(home.inboxNotice?.message, "That chat changed since, so Undo left it as it is.")
        XCTAssertEqual(home.chats.first?.inbox.triageRevision, 5, "The other device's write stands.")
        XCTAssertEqual(home.chats.first?.inbox.snoozedUntil, try Self.remoteDate("2099-01-01T09:00:00.000Z"))
    }

    @MainActor
    func testInboxTriageConflictIsSentOnceMoreFromTheHostsRevisionWithANewKey() async throws {
        var bodies: [[String: Any]] = []
        var keys: [String] = []
        var conflicts = 1
        var summaryReads = 0
        let inbox = try await makeInboxHome(
            triage: { request, body in
                bodies.append(body)
                keys.append(request.value(forHTTPHeaderField: "Idempotency-Key") ?? "")
                if conflicts > 0 {
                    conflicts -= 1
                    return (409, Self.inboxError("revision_conflict", currentRevision: "7"))
                }
                return (200, Self.triageResult(revision: 8, doneAt: "2026-08-18T19:06:00.000Z"))
            },
            summaryReads: { summaryReads += 1 }
        )
        defer { try? FileManager.default.removeItem(at: inbox.root) }
        let readsAfterLoad = summaryReads

        let landed = await inbox.home.setTriage(.done(true), chatID: Self.inboxChatID, coordinator: inbox.coordinator)

        XCTAssertTrue(landed)
        XCTAssertEqual(bodies.map { $0["ifRevision"] as? Int }, [3, 7])
        XCTAssertEqual(Set(keys).count, 2, "The retry is a new request, not a replay of the refused one.")
        XCTAssertEqual(inbox.home.chats[0].inbox.triageRevision, 8)
        XCTAssertNil(
            inbox.home.inboxNotice,
            "The retry wrote over another device's change; Undo could put back a state the Mac no longer had.")
        XCTAssertEqual(summaryReads, readsAfterLoad, "A retry that lands needs no reload.")

        // A second conflict in a row is a refusal: one retry only, the row
        // goes back, and the Inbox reloads from the Mac.
        conflicts = 2
        bodies = []
        let refused = await inbox.home.setTriage(.wake, chatID: Self.inboxChatID, coordinator: inbox.coordinator)
        XCTAssertFalse(refused)
        XCTAssertEqual(bodies.count, 2)
        XCTAssertNil(inbox.home.inboxNotice?.undo)
        XCTAssertGreaterThan(summaryReads, readsAfterLoad)
    }

    @MainActor
    func testInboxTriageRefusalPutsBackOnlyWhatTheWriteChanged() async throws {
        var home: AidenHomeModel?
        let newerReply = Date(timeIntervalSince1970: 1_787_100_500)
        let inbox = try await makeInboxHome(
            failed: true,
            triage: { _, _ in
                // Newer output arrives while the write is in flight.
                DispatchQueue.main.sync {
                    MainActor.assumeIsolated {
                        home?.chats[0].inbox.lastAssistantAt = newerReply
                        home?.chats[0].inbox.attentionSince = newerReply
                    }
                }
                return (500, Self.inboxError("internal_error", retryable: true))
            })
        defer { try? FileManager.default.removeItem(at: inbox.root) }
        home = inbox.home
        let before = inbox.home.chats[0]
        XCTAssertTrue(before.showsFailed)

        let landed = await inbox.home.setTriage(
            .snooze(until: Date().addingTimeInterval(3600)), chatID: Self.inboxChatID, coordinator: inbox.coordinator)

        XCTAssertFalse(landed)
        let row = inbox.home.chats[0]
        XCTAssertNil(row.inbox.snoozedUntil)
        XCTAssertTrue(row.unread, "Snooze on unseen failed output read it; the refusal unreads it again.")
        XCTAssertEqual(row.inbox.pinnedAt, before.inbox.pinnedAt)
        XCTAssertEqual(row.inbox.lastAssistantAt, newerReply, "Output that arrived meanwhile stays.")
        XCTAssertEqual(row.inbox.attentionSince, newerReply)
        XCTAssertNil(row.inbox.bucket, "The old host bucket isn't put back over newer signals.")
        XCTAssertNotNil(inbox.home.inboxNotice)
        XCTAssertNil(inbox.home.inboxNotice?.undo)
    }

    @MainActor
    func testInboxDoneOnUnseenFailedOutputNeedsTheMacsReadMarkers() async throws {
        var triageWrites = 0
        let inbox = try await makeInboxHome(
            features: [AidenServer.chatTriageFeature],
            failed: true,
            triage: { _, _ in
                triageWrites += 1
                return (200, Self.triageResult(revision: 4, doneAt: "2026-08-18T19:06:00.000Z"))
            }
        )
        defer { try? FileManager.default.removeItem(at: inbox.root) }
        let before = inbox.home.chats[0]

        let landed = await inbox.home.setTriage(.done(true), chatID: Self.inboxChatID, coordinator: inbox.coordinator)

        XCTAssertFalse(landed)
        XCTAssertEqual(triageWrites, 0, "Done would hide unseen failed output the Mac can't mark read.")
        XCTAssertEqual(inbox.home.chats[0], before)
    }

    @MainActor
    func testInboxChatViewedWhileItsWriteWasOutStaysReadWhenTheMacRefuses() async throws {
        var home: AidenHomeModel?
        var viewsDuringWrite = true
        let viewDuringWrite = {
            guard viewsDuringWrite else { return }
            DispatchQueue.main.sync { MainActor.assumeIsolated { home?.markViewed(chatID: Self.inboxChatID) } }
        }
        let readStatus = 500
        let inbox = try await makeInboxHome(
            failed: true,
            triage: { _, body in
                viewDuringWrite()
                return body["snoozeUntil"] != nil
                    ? (500, Self.inboxError("internal_error", retryable: true))
                    : (200, Self.triageResult(revision: 4, doneAt: "2026-08-18T19:06:00.000Z"))
            },
            markRead: {
                viewDuringWrite()
                return readStatus
            }
        )
        defer { try? FileManager.default.removeItem(at: inbox.root) }
        home = inbox.home
        func unread() { inbox.home.chats[0].unread = true }

        // A refused Mark read.
        await inbox.home.markRead(chatID: Self.inboxChatID, coordinator: inbox.coordinator)
        XCTAssertFalse(inbox.home.chats[0].unread, "The chat was opened meanwhile, so it has been read.")
        XCTAssertNotNil(inbox.home.inboxNotice)

        // A refused Snooze that also read unseen failed output.
        unread()
        let snoozed = await inbox.home.setTriage(
            .snooze(until: Date().addingTimeInterval(3600)), chatID: Self.inboxChatID, coordinator: inbox.coordinator)
        XCTAssertFalse(snoozed)
        XCTAssertNil(inbox.home.chats[0].inbox.snoozedUntil)
        XCTAssertFalse(inbox.home.chats[0].unread)

        // Done landed but its read marker was refused.
        unread()
        let done = await inbox.home.setTriage(.done(true), chatID: Self.inboxChatID, coordinator: inbox.coordinator)
        XCTAssertTrue(done)
        XCTAssertFalse(inbox.home.chats[0].unread)

        // Unviewed, the same refusal brings the dot back.
        viewsDuringWrite = false
        unread()
        await inbox.home.markRead(chatID: Self.inboxChatID, coordinator: inbox.coordinator)
        XCTAssertTrue(inbox.home.chats[0].unread)
    }

    @MainActor
    func testInboxMarkReadStaysReadWhenARefreshRequestedWhileItWasOutLandsAfterIt() async throws {
        let inbox = try await makeInboxHome(triage: { _, _ in (500, Self.inboxError("internal_error")) })
        defer { try? FileManager.default.removeItem(at: inbox.root) }
        XCTAssertTrue(inbox.home.chats[0].unread)
        let readArrived = expectation(description: "read sent")
        let refreshArrived = expectation(description: "refresh asked")
        let releaseRead = DispatchSemaphore(value: 0)
        let releaseRefresh = DispatchSemaphore(value: 0)
        AidenRemoteMockURLProtocol.hold = { request in
            switch request.url?.path ?? "" {
            case "/api/aiden/v1/chats/\(Self.inboxChatID)/read":
                readArrived.fulfill()
                return releaseRead
            case "/api/aiden/v1/chat-summaries":
                refreshArrived.fulfill()
                return releaseRefresh
            default:
                return nil
            }
        }
        defer { AidenRemoteMockURLProtocol.hold = nil }

        let read = Task { await inbox.home.markRead(chatID: Self.inboxChatID, coordinator: inbox.coordinator) }
        await fulfillment(of: [readArrived], timeout: 5)
        // A refresh asked for while the read is out: the Mac answers it as
        // it stood then, still unread, after the read has landed.
        let refresh = Task { await inbox.home.load(coordinator: inbox.coordinator) }
        await fulfillment(of: [refreshArrived], timeout: 5)
        releaseRead.signal()
        await read.value
        XCTAssertFalse(inbox.home.chats[0].unread)
        releaseRefresh.signal()
        await refresh.value

        XCTAssertFalse(
            inbox.home.chats[0].unread, "A page asked for before the Mac took the read doesn't bring the dot back.")
        XCTAssertNil(inbox.home.inboxNotice)
        // The read is saved in the background once the page is reconciled.
        var saved = await inbox.cache.loadChatSummaries(instanceId: "instance-inbox")?.summaries.first
        for _ in 0..<100 where saved?.unread != false {
            try await Task.sleep(for: .milliseconds(20))
            saved = await inbox.cache.loadChatSummaries(instanceId: "instance-inbox")?.summaries.first
        }
        XCTAssertEqual(saved?.unread, false, "The saved list keeps the read too.")
    }

    @MainActor
    func testInboxMarkReadKeepsAReplyNewerThanTheReadFromARefreshInEitherOrder() async throws {
        try await checkNewerInboxReply(alsoDone: false)
        try await checkNewerInboxReply(alsoDone: true)
    }

    @MainActor
    private func checkNewerInboxReply(alsoDone: Bool) async throws {
        let newerReply = "2026-08-18T19:04:00.000Z"
        let newerPage = """
            {"summaries":[{"id":"\(Self.inboxChatID)","workspaceId":"alpha","title":"Reply","titlePending":false,
            "createdAt":"2026-08-18T18:30:00.000Z","updatedAt":"\(newerReply)",
            "revision":"rev_FFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFF","activity":"idle","rowState":"idle",
            "unread":true,"lastRunFailed":false,"lastAssistantAt":"\(newerReply)",
            "pinnedAt":"2026-08-18T18:45:00.000Z","triageRevision":3,
            "inboxBucket":"pinned","inboxSortAt":"\(newerReply)"}]}
            """
        for readLandsFirst in [true, false] {
            var answerNewer = false
            let inbox = try await makeInboxHome(
                failed: alsoDone,
                triage: { _, _ in (200, Self.triageResult(revision: 4, doneAt: "2026-08-18T19:02:00.000Z")) },
                summaryOverride: { answerNewer ? newerPage : nil }
            )
            defer { try? FileManager.default.removeItem(at: inbox.root) }
            XCTAssertTrue(inbox.home.chats[0].unread)
            let readArrived = expectation(description: "read sent")
            let refreshArrived = expectation(description: "refresh asked")
            let releaseRead = DispatchSemaphore(value: 0)
            let releaseRefresh = DispatchSemaphore(value: 0)
            AidenRemoteMockURLProtocol.hold = { request in
                switch request.url?.path ?? "" {
                case "/api/aiden/v1/chats/\(Self.inboxChatID)/read":
                    readArrived.fulfill()
                    return releaseRead
                case "/api/aiden/v1/chat-summaries":
                    refreshArrived.fulfill()
                    return releaseRefresh
                default:
                    return nil
                }
            }
            defer { AidenRemoteMockURLProtocol.hold = nil }

            let read = Task {
                if alsoDone {
                    await inbox.home.setTriage(.done(true), chatID: Self.inboxChatID, coordinator: inbox.coordinator)
                } else {
                    await inbox.home.markRead(chatID: Self.inboxChatID, coordinator: inbox.coordinator)
                }
            }
            await fulfillment(of: [readArrived], timeout: 5)
            // A reply the person hasn't seen arrives while the read is out,
            // and a refresh asked for then carries it.
            answerNewer = true
            let refresh = Task { await inbox.home.load(coordinator: inbox.coordinator) }
            await fulfillment(of: [refreshArrived], timeout: 5)
            if readLandsFirst {
                releaseRead.signal()
                await read.value
                XCTAssertFalse(inbox.home.chats[0].unread)
                releaseRefresh.signal()
                await refresh.value
            } else {
                releaseRefresh.signal()
                await refresh.value
                releaseRead.signal()
                await read.value
            }

            let order = readLandsFirst ? "read first" : "page first"
            let row = try XCTUnwrap(inbox.home.chats.first)
            XCTAssertTrue(row.unread, "The read didn't cover the newer reply (\(order)).")
            XCTAssertEqual(row.inbox.lastAssistantAt, try Self.remoteDate(newerReply), order)
            if alsoDone { XCTAssertEqual(row.inbox.triageRevision, 4, order) }
            // The row is saved in the background once the page is reconciled.
            var saved = await inbox.cache.loadChatSummaries(instanceId: "instance-inbox")?.summaries.first
            for _ in 0..<100 where saved?.unread != true {
                try await Task.sleep(for: .milliseconds(20))
                saved = await inbox.cache.loadChatSummaries(instanceId: "instance-inbox")?.summaries.first
            }
            XCTAssertEqual(saved?.unread, true, "The saved list keeps the newer reply's dot (\(order)).")
            XCTAssertEqual(saved?.inbox.lastAssistantAt, try Self.remoteDate(newerReply), order)
        }
    }

    @MainActor
    func testInboxPlainTriagePreservesNewReplyFromAnInflightRefresh() async throws {
        try await checkInboxTriageRefresh(.newPage)
    }

    @MainActor
    func testInboxDetailViewedBeforeTriageSurvivesAnInflightStaleRefresh() async throws {
        try await checkInboxTriageRefresh(.stalePageAfterDetail)
    }

    @MainActor
    func testInboxDistinctEqualTimeReplySurvivesDetailAdmissionAndTriage() async throws {
        try await checkInboxTriageRefresh(.equalTimePageAfterDetail)
    }

    @MainActor
    func testInboxNewerPageReplySurvivesDetailAdmissionAndTriage() async throws {
        try await checkInboxTriageRefresh(.newerPageAfterDetail)
    }

    private enum InboxTriageRefreshScenario {
        case newPage, stalePageAfterDetail, equalTimePageAfterDetail, newerPageAfterDetail
    }

    @MainActor
    private func checkInboxTriageRefresh(_ scenario: InboxTriageRefreshScenario) async throws {
        let admitDetail = scenario != .newPage
        let admissionWins = scenario == .stalePageAfterDetail
        let newerReply = "2026-08-18T19:10:00.000Z"
        let detailReply = scenario == .newerPageAfterDetail ? "2026-08-18T19:09:00.000Z" : newerReply
        let expectedID = admissionWins ? "viewed-reply" : "new-reply"
        let expectedTitle = admissionWins ? "Viewed reply" : "New reply"
        let snoozeUntil = try Self.remoteDate("2099-01-01T09:00:00.000Z")
        let page = """
            {"summaries":[{"id":"\(Self.inboxChatID)","workspaceId":"alpha","title":"New reply","titlePending":false,
            "createdAt":"2026-08-18T18:30:00.000Z","updatedAt":"\(newerReply)",
            "revision":"rev_FFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFF","activity":"idle","rowState":"idle",
            "unread":true,"lastAssistantMessageId":"new-reply","lastAssistantAt":"\(newerReply)",
            "triageRevision":3,"pinnedAt":"2026-08-18T18:45:00.000Z"}]}
            """
        for done in [true, false] {
            for writeFirst in [true, false] {
                var answerNewer = false
                let inbox = try await makeInboxHome(
                    failed: false,
                    triage: { _, _ in
                        (
                            200,
                            done
                                ? Self.triageResult(revision: 4, doneAt: "2026-08-18T19:06:00.000Z")
                                : """
                                {"chatId":"\(Self.inboxChatID)","revision":4,"updatedAt":"2026-08-18T19:06:00.000Z","snoozedUntil":"2099-01-01T09:00:00.000Z"}
                                """
                        )
                    },
                    summaryOverride: { answerNewer ? page : nil }
                )
                defer { try? FileManager.default.removeItem(at: inbox.root) }
                let refreshArrived = expectation(description: "refresh")
                let writeArrived = expectation(description: "triage")
                let releaseRefresh = DispatchSemaphore(value: 0)
                let releaseWrite = DispatchSemaphore(value: 0)
                AidenRemoteMockURLProtocol.hold = { request in
                    if request.url?.path.hasSuffix("/chat-summaries") == true {
                        refreshArrived.fulfill()
                        return releaseRefresh
                    }
                    if request.url?.path.hasSuffix("/triage") == true {
                        writeArrived.fulfill()
                        return releaseWrite
                    }
                    return nil
                }
                defer { AidenRemoteMockURLProtocol.hold = nil }
                answerNewer = !admissionWins
                let refresh = Task { await inbox.home.load(coordinator: inbox.coordinator) }
                await fulfillment(of: [refreshArrived], timeout: 5)
                if admitDetail {
                    let date = try Self.remoteDate(detailReply)
                    inbox.home.accept(
                        AidenChat(
                            id: Self.inboxChatID, workspaceId: "alpha", title: "Viewed reply", providerId: "p",
                            modelId: "m",
                            messages: [
                                AidenChatMessage(
                                    id: "viewed-reply", role: .assistant, text: "Finished", createdAt: date)
                            ],
                            createdAt: date.addingTimeInterval(-3600), updatedAt: date,
                            revision: "rev_FFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFF"
                        ))
                    inbox.home.markViewed(chatID: Self.inboxChatID)
                }
                let write = Task {
                    await inbox.home.setTriage(
                        done ? .done(true) : .snooze(until: snoozeUntil),
                        chatID: Self.inboxChatID, coordinator: inbox.coordinator
                    )
                }
                await fulfillment(of: [writeArrived], timeout: 5)
                if writeFirst {
                    releaseWrite.signal()
                    _ = await write.value
                    releaseRefresh.signal()
                    await refresh.value
                } else {
                    releaseRefresh.signal()
                    await refresh.value
                    releaseWrite.signal()
                    _ = await write.value
                }
                let row = try XCTUnwrap(inbox.home.chats.first)
                XCTAssertEqual(row.title, expectedTitle)
                XCTAssertEqual(row.inbox.lastAssistantAt, try Self.remoteDate(newerReply))
                XCTAssertEqual(row.inbox.lastAssistantMessageId, expectedID)
                XCTAssertEqual(row.unread, !admissionWins)
                XCTAssertEqual(row.inbox.triageRevision, 4)
                XCTAssertEqual(row.inbox.doneAt != nil, done)
                XCTAssertEqual(row.inbox.snoozedUntil != nil, !done)
                var saved = await inbox.cache.loadChatSummaries(instanceId: "instance-inbox")?.summaries.first
                for _ in 0..<100
                where saved?.inbox.lastAssistantMessageId != expectedID || saved?.inbox.triageRevision != 4
                    || saved?.unread != !admissionWins || saved?.title != expectedTitle
                {
                    try await Task.sleep(for: .milliseconds(20))
                    saved = await inbox.cache.loadChatSummaries(instanceId: "instance-inbox")?.summaries.first
                }
                XCTAssertEqual(saved?.title, expectedTitle)
                XCTAssertEqual(saved?.inbox.lastAssistantAt, try Self.remoteDate(newerReply))
                XCTAssertEqual(saved?.inbox.lastAssistantMessageId, expectedID)
                XCTAssertEqual(saved?.inbox.triageRevision, 4)
                XCTAssertEqual(saved?.unread, !admissionWins)
            }
        }
    }

    @MainActor
    func testInboxWriteOutDuringASwitchToAnotherMacSettlesOnTheMacItWasSentTo() async throws {
        for (refused, readRefused) in [(true, false), (false, false), (false, true)] {
            let arrived = expectation(description: "triage sent")
            let release = DispatchSemaphore(value: 0)
            var readMarks = 0
            let inbox = try await makeInboxHome(
                failed: true,
                otherMac: true,
                triage: { _, _ in
                    refused
                        ? (500, Self.inboxError("internal_error", retryable: true))
                        : (200, Self.triageResult(revision: 4, doneAt: "2026-08-18T19:06:00.000Z"))
                },
                markRead: {
                    readMarks += 1
                    return readRefused ? 500 : 204
                }
            )
            defer { try? FileManager.default.removeItem(at: inbox.root) }
            XCTAssertEqual(inbox.coordinator.defaultInstanceId, "instance-inbox")
            AidenRemoteMockURLProtocol.hold = { request in
                guard request.url?.path.hasSuffix("/triage") == true else { return nil }
                arrived.fulfill()
                return release
            }
            defer { AidenRemoteMockURLProtocol.hold = nil }

            let write = Task {
                await inbox.home.setTriage(.done(true), chatID: Self.inboxChatID, coordinator: inbox.coordinator)
            }
            await fulfillment(of: [arrived], timeout: 5)
            await inbox.coordinator.switchInstallation(to: Self.otherMacID)
            XCTAssertEqual(inbox.coordinator.defaultInstanceId, Self.otherMacID)
            let saved = await inbox.cache.loadChatSummaries(instanceId: "instance-inbox")?.summaries.first
            XCTAssertNotNil(saved?.inbox.doneAt, "The optimistic Done was saved for the first Mac.")
            release.signal()
            let landed = await write.value

            XCTAssertEqual(landed, !refused)
            XCTAssertNil(inbox.home.inboxNotice, "A late answer shows nothing over the other Mac.")
            let settled = await inbox.cache.loadChatSummaries(instanceId: "instance-inbox")?.summaries.first
            let row = try XCTUnwrap(settled)
            if refused {
                XCTAssertNil(row.inbox.doneAt, "The first Mac's saved row is put back.")
                XCTAssertTrue(row.unread)
                XCTAssertEqual(readMarks, 0)
            } else {
                XCTAssertEqual(readMarks, 1, "The Mac that took Done is still sent the read marker.")
                XCTAssertEqual(row.inbox.triageRevision, 4, "The first Mac's saved row takes its answer.")
                XCTAssertEqual(row.inbox.doneAt, try Self.remoteDate("2026-08-18T19:06:00.000Z"))
                XCTAssertEqual(row.inbox.pinnedAt, try Self.remoteDate("2026-08-18T18:45:00.000Z"))
                XCTAssertEqual(row.unread, readRefused, "A refused read marker brings the saved dot back.")
            }
        }
    }

    // MARK: Contract revision 74 (seamless sync)

    @MainActor
    func testSeamlessSyncCapabilitiesNegotiationAndClientEndpoints() async throws {
        let client = makeClient()
        XCTAssertTrue(AidenHostConnection.capabilitiesAskedForAlone.contains([.inboxEvents]))
        XCTAssertTrue(AidenHostConnection.capabilitiesAskedForAlone.contains([.runsPromptSnapshot]))

        let waitingJSON =
            #"{"protocolVersion":1,"chatId":"chat-1","runId":"run-1","state":"needs_approval","approvals":[{"approvalId":"app-1","toolCallId":"tc-1","toolName":"bash","summary":"Run npm test","canAllow":true,"scopes":["once"]}],"questions":[]}"#
        let idleJSON =
            #"{"protocolVersion":1,"chatId":"chat-1","runId":null,"state":null,"approvals":[],"questions":[]}"#
        let mismatchedJSON =
            #"{"protocolVersion":1,"chatId":"chat-other","runId":null,"state":null,"approvals":[],"questions":[]}"#
        var promptCalls = 0
        var seenBotHeaders: [String?] = []
        var seenBotQueries: [String?] = []

        AidenRemoteMockURLProtocol.handler = { request in
            let path = request.url?.path ?? ""
            let query = URLComponents(url: try XCTUnwrap(request.url), resolvingAgainstBaseURL: false)?.query
            switch (request.httpMethod, path) {
            case ("POST", "/api/aiden/v1/device/capabilities"):
                let body = try Self.jsonBody(request)
                XCTAssertEqual(
                    body["accepts"] as? [String],
                    ["inbox:events", "runs:prompt-snapshot"]
                )
                return Self.response(
                    for: request,
                    status: 200,
                    json: #"{"capabilities":["server:read","inbox:events","runs:prompt-snapshot"]}"#
                )
            case ("GET", "/api/aiden/v1/chats/chat-1/runs/current/prompt"):
                XCTAssertNil(query)
                promptCalls += 1
                let payload =
                    switch promptCalls {
                    case 1: waitingJSON
                    case 2: idleJSON
                    default: mismatchedJSON
                    }
                return Self.response(for: request, status: 200, json: payload)
            case ("GET", "/api/aiden/v1/inbox/events"):
                XCTAssertNil(query)
                XCTAssertNil(request.value(forHTTPHeaderField: "Last-Event-ID"))
                let body =
                    "event: ready\ndata: {\"protocolVersion\":1,\"type\":\"ready\"}\n\n" + ": heartbeat\n\n"
                    + "event: hint\ndata: {\"protocolVersion\":1,\"type\":\"hint\",\"domains\":[\"chats\",\"runs\"]}\n\n"
                let response = HTTPURLResponse(
                    url: try XCTUnwrap(request.url),
                    statusCode: 200,
                    httpVersion: nil,
                    headerFields: ["Content-Type": "text/event-stream"]
                )!
                return (response, Data(body.utf8))
            case ("GET", "/api/aiden/v1/bots/bot_fixture_01/session/events"):
                seenBotHeaders.append(request.value(forHTTPHeaderField: "Last-Event-ID"))
                seenBotQueries.append(query)
                let frame =
                    "id: ep1:4\nevent: state\ndata: {\"protocolVersion\":1,\"botId\":\"bot_fixture_01\",\"epoch\":\"ep1\",\"seq\":4,\"type\":\"state\",\"payload\":{\"state\":\"idle\",\"interrupted\":false}}\n\n"
                let response = HTTPURLResponse(
                    url: try XCTUnwrap(request.url),
                    statusCode: 200,
                    httpVersion: nil,
                    headerFields: ["Content-Type": "text/event-stream"]
                )!
                return (response, Data(frame.utf8))
            default:
                XCTFail("Unexpected Rev 73 request: \(request.httpMethod ?? "?") \(path)")
                return Self.response(for: request, status: 500, json: "{}")
            }
        }

        let granted = try await client.updateDeviceCapabilities(accepts: [.inboxEvents, .runsPromptSnapshot])
        XCTAssertEqual(granted, [.serverRead, .inboxEvents, .runsPromptSnapshot])

        let waiting = try await client.currentRunPendingPrompt(chatId: "chat-1")
        XCTAssertEqual(waiting.runId, "run-1")
        XCTAssertEqual(waiting.state, "needs_approval")
        XCTAssertEqual(waiting.approvals.first?.approvalId, "app-1")

        let idle = try await client.currentRunPendingPrompt(chatId: "chat-1")
        XCTAssertNil(idle.runId)
        XCTAssertNil(idle.state)
        XCTAssertTrue(idle.approvals.isEmpty)

        await assertInvalidResponse {
            try await client.currentRunPendingPrompt(chatId: "chat-1")
        }

        var hints: [AidenInboxHintEvent] = []
        for try await event in client.inboxEvents() { hints.append(event) }
        XCTAssertEqual(hints, [.ready, .hint(domains: [.chats, .runs])])

        var freshEvents: [AidenBotSessionEvent] = []
        for try await event in client.botSessionEvents(botId: "bot_fixture_01") { freshEvents.append(event) }
        XCTAssertEqual(freshEvents.count, 1)

        var resumedEvents: [AidenBotSessionEvent] = []
        for try await event in client.botSessionEvents(botId: "bot_fixture_01", lastEventId: "ep1:4") {
            resumedEvents.append(event)
        }
        XCTAssertEqual(resumedEvents.count, 1)
        XCTAssertEqual(seenBotHeaders, [nil, "ep1:4"])
        XCTAssertEqual(seenBotQueries, [nil, nil], "Bot session resume must NEVER append ?after= query parameters.")
    }

    @MainActor
    func testDerivedNegotiableAllowSetPersistsAll68CapabilitiesAndChunksAbove960Bytes() throws {
        XCTAssertEqual(AidenRemoteCapability.pairingBound.count, 15)
        XCTAssertEqual(AidenRemoteCapability.negotiable.count, 54)
        let allPhone = Set(AidenRemoteCapability.phoneNegotiable)
        XCTAssertEqual(allPhone.count, 69)
        XCTAssertEqual(allPhone, AidenRemoteCapability.pairingBound.union(AidenRemoteCapability.negotiable))
        XCTAssertTrue(AidenRemoteCapability.pairingBound.isDisjoint(with: AidenRemoteCapability.negotiable))
        let progress: [AidenRemoteCapability] = [
            .tasksRead, .agentsRead, .questionsRespond, .skillsInvoke, .appControlsRead, .appControlsRespond,
        ]
        XCTAssertEqual(AidenRemoteCapability.pairingBound, Set(AidenRemoteCapability.v1Known).subtracting(progress))

        // Membership parity with the shared canonical fixture (not just sizes).
        let fixtureURL = try XCTUnwrap(Bundle(for: Self.self).url(forResource: "contract", withExtension: "json"))
        let fixtureRoot = try XCTUnwrap(
            JSONSerialization.jsonObject(with: Data(contentsOf: fixtureURL)) as? [String: Any]
        )
        let canonicalNames = try XCTUnwrap(fixtureRoot["phoneNegotiableCapabilities"] as? [String])
        XCTAssertEqual(Set(canonicalNames).count, canonicalNames.count, "canonical fixture must not repeat names")
        XCTAssertEqual(
            AidenRemoteCapability.negotiable,
            Set(canonicalNames.map { AidenRemoteCapability(rawValue: $0) }),
            "iOS negotiable allow-set must match the canonical fixture membership"
        )

        let negotiableList = AidenRemoteCapability.phoneNegotiable.filter {
            AidenRemoteCapability.negotiable.contains($0)
        }
        let singleBatch = AidenRemoteCapability.chunkForDeviceCapabilitiesRequest(negotiableList)
        // The vocabulary may grow past one batch; chunking keeps every body <= 960 bytes.
        XCTAssertEqual(singleBatch.flatMap { $0 }, negotiableList)
        for chunk in singleBatch {
            let encoded = try JSONEncoder().encode(["accepts": chunk.map(\.rawValue)])
            XCTAssertLessThanOrEqual(encoded.count, AidenRemoteCapability.maxNegotiationBatchBytes)
        }

        let oversized =
            negotiableList + (1...12).map { AidenRemoteCapability(rawValue: "synthetic:extra-capability-\($0)") }
        let splitChunks = AidenRemoteCapability.chunkForDeviceCapabilitiesRequest(oversized)
        XCTAssertGreaterThanOrEqual(splitChunks.count, 2)
        XCTAssertEqual(splitChunks.flatMap { $0 }, oversized)
        for chunk in splitChunks {
            let encoded = try JSONEncoder().encode(["accepts": chunk.map(\.rawValue)])
            XCTAssertLessThanOrEqual(encoded.count, AidenRemoteCapability.maxNegotiationBatchBytes)
        }

        let keychain = AidenRemoteMemoryKeychain()
        let store = AidenInstallationStore(keychain: keychain)
        let pairingExchange = AidenRemotePairing.PairingExchange(
            protocolVersion: 1,
            instanceId: "instance-all-67",
            deviceId: "device-all-67",
            credential: "credential-all-67",
            capabilities: Array(AidenRemoteCapability.pairingBound),
            endpoint: URL(string: "https://aiden.test/api/aiden/v1")!,
            serverSpkiSha256: "sha256/all67",
            displayName: "Full Desktop"
        )
        _ = try store.savePairing(pairingExchange, trust: makeSystemTrust(), name: "Full Desktop")

        let all67 = AidenRemoteCapability.phoneNegotiable
        let confirmedServer = AidenServer(
            protocolVersion: 1,
            instanceId: "instance-all-67",
            name: "Full Desktop",
            appVersion: "0.73.0",
            capabilities: all67,
            serverCapabilities: all67,
            connectionMode: .lan,
            minimumClientVersion: nil,
            serverTime: Date()
        )
        try store.updateNegotiatedDeviceCapabilities(all67, confirmedBy: confirmedServer)

        let reloaded = try XCTUnwrap(AidenInstallationStore(keychain: keychain).activeInstallation)
        XCTAssertEqual(Set(reloaded.deviceCapabilities).count, Set(all67).count)
        XCTAssertEqual(Set(reloaded.deviceCapabilities).count, 69)
        for expected in [
            AidenRemoteCapability.inboxEvents,
            .runsPromptSnapshot,
            .appProposalsRead,
            .pushAlerts,
            .liveVoice,
            .botLastActive,
            .botMemoryText,
            .agentsWorktrees,
            .agentsBackgroundV1,
            .agentsControlV1,
            .agentsQuestionsV1,
            .agentsAcceptanceV1,
            .agentsCustomV1,
            .agentsUsageV1,
            .agentsWatchdogV1,
            .agentsWorkflowsV1,
        ] {
            XCTAssertTrue(reloaded.hasNegotiatedAccess(to: expected), "Expected \(expected.rawValue) to be persisted")
        }
    }

    func testPairingSendsAcceptsProgressCapabilitiesTrueAndRetriesFourFieldShapeOn400() async throws {
        var capturedBodies: [[String: Any]] = []
        let now = Date(timeIntervalSince1970: 1_787_100_000)
        let bootstrap = makeBootstrap(now: now)
        let payload = AidenRemotePairing.PairingPayload(
            bootstrap: bootstrap,
            trust: makeSystemTrust()
        )
        let session = makeSession()

        AidenRemoteMockURLProtocol.handler = { request in
            let bodyData = try Self.bodyData(request)
            let body = try XCTUnwrap(JSONSerialization.jsonObject(with: bodyData) as? [String: Any])
            capturedBodies.append(body)
            if capturedBodies.count == 1 {
                return Self.response(
                    for: request,
                    status: 400,
                    json:
                        #"{"error":{"code":"invalid_request","message":"Unknown field","requestId":"req-1","retryable":false}}"#
                )
            }
            return Self.response(
                for: request,
                status: 200,
                json: """
                    {
                      "protocolVersion": 1,
                      "instanceId": "\(bootstrap.instanceId)",
                      "deviceId": "dev-pair-progress",
                      "endpoint": "\(bootstrap.endpoint.absoluteString)",
                      "serverSpkiSha256": "\(bootstrap.serverSpkiSha256)",
                      "credential": "\(String(repeating: "C", count: 43))",
                      "capabilities": ["server:read", "chat:read"]
                    }
                    """
            )
        }
        defer { AidenRemoteMockURLProtocol.handler = nil }

        _ = try await AidenRemoteClient.pair(
            payload: payload,
            deviceName: "Test iPhone",
            deviceType: .iphone,
            clientVersion: "0.73.0",
            session: session,
            now: now
        )

        XCTAssertEqual(capturedBodies.count, 2)
        XCTAssertEqual(capturedBodies[0]["acceptsProgressCapabilities"] as? Bool, true)
        XCTAssertNil(capturedBodies[1]["acceptsProgressCapabilities"])
        XCTAssertNil(capturedBodies[1]["acceptsDisplayName"])
        XCTAssertNil(capturedBodies[1]["acceptsBotCapabilities"])
    }

    // MARK: Contract revision 77 (workspace files by-path)

    func testWorkspaceLinkedFileUsesSingleByPathRequestOnRevision75Host() async throws {
        let client = makeClient()
        let fileId = "file_" + String(repeating: "a", count: 43)
        let version = String(repeating: "b", count: 64)
        var requests: [URLRequest] = []

        AidenRemoteMockURLProtocol.handler = { request in
            requests.append(request)
            return Self.response(
                for: request,
                status: 200,
                json: """
                    {
                      "id": "\(fileId)",
                      "displayPath": "src/deep/nested/File.swift",
                      "content": "let answer = 42\\n",
                      "version": "\(version)",
                      "truncated": false
                    }
                    """
            )
        }
        defer { AidenRemoteMockURLProtocol.handler = nil }

        let doc = try await client.workspaceLinkedFile(
            workspaceId: "ws-1",
            reference: "./src/deep/nested/File.swift"
        )

        XCTAssertEqual(requests.count, 1, "workspaceLinkedFile must issue exactly 1 request against a by-path host")
        XCTAssertEqual(requests[0].httpMethod, "GET")
        let components = try XCTUnwrap(URLComponents(url: XCTUnwrap(requests[0].url), resolvingAgainstBaseURL: false))
        XCTAssertEqual(components.path, "/api/aiden/v1/workspaces/ws-1/files/by-path")
        XCTAssertEqual(components.queryItems, [URLQueryItem(name: "path", value: "src/deep/nested/File.swift")])
        XCTAssertEqual(doc.id, fileId)
        XCTAssertEqual(doc.displayPath, "src/deep/nested/File.swift")
        XCTAssertEqual(doc.content, "let answer = 42\n")
        XCTAssertEqual(doc.version, version)
        XCTAssertFalse(doc.truncated)
    }

    func testWorkspaceLinkedFileFallsBackToLegacyWalkOn404NotFoundAndCachesUnsupportedHost() async throws {
        let client = makeClient()
        let dirId = "file_" + String(repeating: "d", count: 43)
        let fileId = "file_" + String(repeating: "f", count: 43)
        let version = String(repeating: "c", count: 64)
        var requestedPaths: [String] = []

        AidenRemoteMockURLProtocol.handler = { request in
            let url = try XCTUnwrap(request.url)
            let pathWithQuery = url.path + (url.query.map { "?\($0)" } ?? "")
            requestedPaths.append(pathWithQuery)
            if url.path.hasSuffix("/files/by-path") {
                return Self.response(
                    for: request,
                    status: 404,
                    json:
                        #"{"error":{"code":"not_found","message":"Not found","requestId":"req-404","retryable":false}}"#
                )
            }
            if url.path.hasSuffix("/files"), url.query == "tree=1" {
                return Self.response(
                    for: request,
                    status: 200,
                    json: """
                        {
                          "snapshotId": "files_snap_root",
                          "entries": [{"id":"\(dirId)","displayPath":"src","name":"src","kind":"directory"}],
                          "truncated": false,
                          "maxEntries": 4000,
                          "maxDepth": 20,
                          "directoryPath": ""
                        }
                        """
                )
            }
            if url.path.hasSuffix("/files"), url.query == "tree=1&directory=\(dirId)" {
                return Self.response(
                    for: request,
                    status: 200,
                    json: """
                        {
                          "snapshotId": "files_snap_src",
                          "entries": [{"id":"\(fileId)","displayPath":"src/App.swift","name":"App.swift","kind":"file"}],
                          "truncated": false,
                          "maxEntries": 4000,
                          "maxDepth": 20,
                          "directoryPath": "src"
                        }
                        """
                )
            }
            if url.path.hasSuffix("/files/\(fileId)") {
                return Self.response(
                    for: request,
                    status: 200,
                    json: """
                        {
                          "id": "\(fileId)",
                          "displayPath": "src/App.swift",
                          "content": "struct App {}",
                          "version": "\(version)",
                          "truncated": false
                        }
                        """
                )
            }
            XCTFail("Unexpected request: \(pathWithQuery)")
            return Self.response(for: request, status: 500, json: "{}")
        }
        defer { AidenRemoteMockURLProtocol.handler = nil }

        let first = try await client.workspaceLinkedFile(workspaceId: "ws-1", reference: "./src/App.swift")
        XCTAssertEqual(first.id, fileId)
        XCTAssertEqual(first.displayPath, "src/App.swift")
        XCTAssertEqual(requestedPaths.filter { $0.contains("/files/by-path") }.count, 1)

        // Second call in the same session skips /files/by-path and goes directly to the legacy walk.
        let second = try await client.workspaceLinkedFile(workspaceId: "ws-1", reference: "./src/App.swift")
        XCTAssertEqual(second.id, fileId)
        XCTAssertEqual(requestedPaths.filter { $0.contains("/files/by-path") }.count, 1)
    }

    func testWorkspaceLinkedFileDoesNotFallbackOn409WorkspaceUnavailableOrInvalidDocument() async throws {
        let client = makeClient()
        var requestCount = 0

        AidenRemoteMockURLProtocol.handler = { request in
            requestCount += 1
            return Self.response(
                for: request,
                status: 409,
                json:
                    #"{"error":{"code":"workspace_unavailable","message":"File missing","requestId":"req-409","retryable":false}}"#
            )
        }
        defer { AidenRemoteMockURLProtocol.handler = nil }

        do {
            _ = try await client.workspaceLinkedFile(workspaceId: "ws-1", reference: "./src/Missing.swift")
            XCTFail("Expected HTTP 409 workspace_unavailable error")
        } catch let AidenRemoteClientError.server(statusCode: status, body: body) {
            XCTAssertEqual(status, 409)
            XCTAssertEqual(body.code.rawValue, "workspace_unavailable")
        }
        XCTAssertEqual(requestCount, 1, "HTTP 409 workspace_unavailable must not trigger legacy directory walk")

        // Mismatched displayPath in 200 response fails validation without fallback.
        requestCount = 0
        let fileId = "file_" + String(repeating: "a", count: 43)
        let version = String(repeating: "b", count: 64)
        AidenRemoteMockURLProtocol.handler = { request in
            requestCount += 1
            return Self.response(
                for: request,
                status: 200,
                json: """
                    {
                      "id": "\(fileId)",
                      "displayPath": "src/Other.swift",
                      "content": "wrong",
                      "version": "\(version)",
                      "truncated": false
                    }
                    """
            )
        }
        do {
            _ = try await client.workspaceLinkedFile(workspaceId: "ws-1", reference: "./src/Expected.swift")
            XCTFail("Expected invalidResponse for mismatched displayPath")
        } catch AidenRemoteClientError.invalidResponse {
            // Expected
        }
        XCTAssertEqual(requestCount, 1)
    }
}
