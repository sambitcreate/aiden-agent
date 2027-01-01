import CryptoKit
import ImageIO
import UIKit
import XCTest
@testable import AidenOnTheGo

final class AidenBotGeneratedAvatarTests: XCTestCase {
    func testCanonicalAvatarCacheIdentityChangesOnlyWithScopeOrAssetRevision() {
        let original = AidenBotCanonicalAvatarCacheKey(
            instanceID: "mac-a",
            deviceID: "phone-a",
            botID: "bot-a",
            assetRevision: "avatar-1"
        )
        XCTAssertEqual(
            original,
            AidenBotCanonicalAvatarCacheKey(
                instanceID: "mac-a",
                deviceID: "phone-a",
                botID: "bot-a",
                assetRevision: "avatar-1"
            )
        )
        XCTAssertNotEqual(
            original,
            AidenBotCanonicalAvatarCacheKey(
                instanceID: "mac-a",
                deviceID: "phone-a",
                botID: "bot-a",
                assetRevision: "avatar-2"
            )
        )
    }

    override func setUp() {
        super.setUp()
        AidenAvatarURLProtocol.reset()
    }

    override func tearDown() {
        AidenAvatarURLProtocol.reset()
        super.tearDown()
    }

    func testNormalizerCenterCropsAndEmitsMetadataFreeCanonicalPNG() throws {
        let source = Self.splitImageData(width: 1_024, height: 512)
        let normalized = try AidenBotGeneratedAvatarNormalizer.normalize(source)
        let image = try XCTUnwrap(UIImage(data: normalized)?.cgImage)

        XCTAssertEqual(image.width, 512)
        XCTAssertEqual(image.height, 512)
        XCTAssertLessThanOrEqual(
            normalized.count,
            AidenBotGeneratedAvatarNormalizer.maximumOutputBytes
        )
        let sourceRef = try XCTUnwrap(CGImageSourceCreateWithData(normalized as CFData, nil))
        XCTAssertEqual(CGImageSourceGetCount(sourceRef), 1)
        let properties = try XCTUnwrap(
            CGImageSourceCopyPropertiesAtIndex(sourceRef, 0, nil) as? [CFString: Any]
        )
        XCTAssertEqual(properties[kCGImagePropertyPixelWidth] as? Int, 512)
        XCTAssertEqual(properties[kCGImagePropertyPixelHeight] as? Int, 512)
        XCTAssertNil(properties[kCGImagePropertyGPSDictionary])
        XCTAssertNil(properties[kCGImagePropertyTIFFDictionary])
        let exif = properties[kCGImagePropertyExifDictionary] as? [CFString: Any]
        XCTAssertNil(exif?[kCGImagePropertyExifUserComment])
    }

    func testNormalizerRejectsCorruptAndOversizeInputs() throws {
        XCTAssertThrowsError(try AidenBotGeneratedAvatarNormalizer.normalize(Data([1, 2, 3])))
        XCTAssertThrowsError(try AidenBotGeneratedAvatarNormalizer.normalize(
            Data(count: AidenBotGeneratedAvatarNormalizer.maximumSourceBytes + 1)
        )) { error in
            XCTAssertEqual(error as? AidenBotGeneratedAvatarError, .sourceTooLarge)
        }
    }

    func testNormalizerAcceptsBoundedSystemInputAboveUploadLimitAndShrinksCanonicalOutput() throws {
        let source = try Self.noisyPNGData(edge: 1_536)
        XCTAssertGreaterThan(source.count, AidenBotGeneratedAvatarNormalizer.maximumOutputBytes)
        XCTAssertLessThanOrEqual(source.count, AidenBotGeneratedAvatarNormalizer.maximumSourceBytes)

        let normalized = try AidenBotGeneratedAvatarNormalizer.normalize(source)

        XCTAssertLessThanOrEqual(
            normalized.count,
            AidenBotGeneratedAvatarNormalizer.maximumOutputBytes
        )
        XCTAssertEqual(UIImage(data: normalized)?.size, CGSize(width: 512, height: 512))
    }

    func testExpectedRevisionUsesBotRevisionFirstThenAssetRevisionForReplaceAndDelete() throws {
        let fixture = try Self.fixtureObject()
        let detailObject = try XCTUnwrap(fixture["botDetail"] as? [String: Any])
        let withAsset = try Self.decodeDetail(detailObject)
        var withoutAssetObject = detailObject
        var avatar = try XCTUnwrap(withoutAssetObject["avatar"] as? [String: Any])
        avatar.removeValue(forKey: "asset")
        withoutAssetObject["avatar"] = avatar
        let withoutAsset = try Self.decodeDetail(withoutAssetObject)

        XCTAssertEqual(aidenBotAvatarExpectedRevision(withoutAsset), withoutAsset.revision)
        XCTAssertEqual(
            aidenBotAvatarExpectedRevision(withAsset),
            try XCTUnwrap(withAsset.avatar.asset).assetRevision
        )
    }

    func testExactScopeAvatarWriteDoesNotInvalidateHomeSnapshotActivation() async throws {
        let root = FileManager.default.temporaryDirectory
            .appending(path: "aiden-avatar-exact-cache-\(UUID().uuidString)", directoryHint: .isDirectory)
        defer { try? FileManager.default.removeItem(at: root) }
        let cache = AidenBotCache(root: root)
        let activation = await cache.activate(instanceId: "instance-a", deviceId: "device-a")
        let canonical = try AidenBotGeneratedAvatarNormalizer.normalize(
            Self.solidImageData(width: 512, height: 512)
        )
        let content = AidenBotAvatarContent(
            data: canonical,
            assetRevision: "avatar_revision_\(String(repeating: "a", count: 32))"
        )

        let exactStored = try await cache.storeAvatar(
            content,
            botId: "bot-a",
            instanceId: "instance-a",
            deviceId: "device-a"
        )
        let activationStillCurrent = await cache.isCurrent(activation)
        let snapshotStored = try await cache.store(
            AidenBotCacheSnapshot(savedAt: Date(timeIntervalSince1970: 1_777_777_777)),
            activation: activation
        )
        let loaded = await cache.avatar(
            instanceId: "instance-a",
            deviceId: "device-a",
            botId: "bot-a",
            assetRevision: content.assetRevision
        )

        XCTAssertTrue(exactStored)
        XCTAssertTrue(activationStillCurrent)
        XCTAssertTrue(snapshotStored)
        XCTAssertEqual(loaded, canonical)

        let relaunchedCache = AidenBotCache(root: root)
        let exactRelaunch = await relaunchedCache.avatar(
            instanceId: "instance-a",
            deviceId: "device-a",
            botId: "bot-a",
            assetRevision: content.assetRevision
        )
        let otherPairing = await relaunchedCache.avatar(
            instanceId: "instance-a",
            deviceId: "device-b",
            botId: "bot-a",
            assetRevision: content.assetRevision
        )
        XCTAssertEqual(exactRelaunch, canonical)
        XCTAssertNil(otherPairing)
    }

    @MainActor
    func testCandidateURLIsRemovedAfterNormalizationAndDismissalClearsBytes() async throws {
        let root = FileManager.default.temporaryDirectory
            .appending(path: "aiden-avatar-candidate-\(UUID().uuidString)", directoryHint: .isDirectory)
        defer { try? FileManager.default.removeItem(at: root) }
        try FileManager.default.createDirectory(at: root, withIntermediateDirectories: true)
        let source = root.appending(path: "system-image")
        try Self.solidImageData(width: 700, height: 700).write(to: source)
        let store = AidenBotImagePlaygroundCandidateStore(
            directory: root.appending(path: "owned", directoryHint: .isDirectory)
        )
        let candidate = try store.copyImmediately(fromSystemCompletionURL: source)
        let coordinator = AidenRemoteCoordinator(
            installationStore: AidenInstallationStore(keychain: AidenAvatarMemoryKeychain())
        )
        let model = AidenBotGeneratedAvatarModel(coordinator: coordinator, machine: nil, botID: "bot-a")

        await model.ingestCopiedCandidate(at: candidate, candidateStore: store)

        XCTAssertFalse(FileManager.default.fileExists(atPath: candidate.path))
        XCTAssertTrue(model.hasCandidate)
        XCTAssertNotNil(model.candidateImage)
        model.clearForDismissal()
        XCTAssertFalse(model.hasCandidate)
        XCTAssertNil(model.candidateImage)
        XCTAssertNil(model.currentImage)
    }

    @MainActor
    func testCandidateIngestionRejectsSymlinkAndRemovesOwnedLink() async throws {
        let root = FileManager.default.temporaryDirectory
            .appending(path: "aiden-avatar-link-\(UUID().uuidString)", directoryHint: .isDirectory)
        let owned = root.appending(path: "owned", directoryHint: .isDirectory)
        defer { try? FileManager.default.removeItem(at: root) }
        try FileManager.default.createDirectory(at: owned, withIntermediateDirectories: true)
        let target = root.appending(path: "target")
        try Self.solidImageData(width: 512, height: 512).write(to: target)
        let link = owned.appending(path: "candidate-\(UUID().uuidString).image")
        try FileManager.default.createSymbolicLink(at: link, withDestinationURL: target)
        let store = AidenBotImagePlaygroundCandidateStore(directory: owned)
        let coordinator = AidenRemoteCoordinator(
            installationStore: AidenInstallationStore(keychain: AidenAvatarMemoryKeychain())
        )
        let model = AidenBotGeneratedAvatarModel(coordinator: coordinator, machine: nil, botID: "bot-a")

        await model.ingestCopiedCandidate(at: link, candidateStore: store)

        XCTAssertFalse(model.hasCandidate)
        XCTAssertEqual(model.phase, .failed)
        XCTAssertFalse(FileManager.default.fileExists(atPath: link.path))
        XCTAssertTrue(FileManager.default.fileExists(atPath: target.path))
    }

    func testMutationAmbiguityClassificationClearsDefiniteFailures() throws {
        func refusal(_ status: Int, _ code: String) throws -> AidenRemoteClientError {
            let body = try AidenRemoteJSONDecoder.decode(
                AidenRemoteErrorEnvelope.Body.self,
                from: Data(#"{"code":"\#(code)","message":"Refused.","requestId":"req_test_1","retryable":false}"#.utf8)
            )
            return .server(statusCode: status, body: body)
        }
        XCTAssertTrue(aidenBotAvatarMutationFailureIsAmbiguous(URLError(.networkConnectionLost)))
        XCTAssertTrue(aidenBotAvatarMutationFailureIsAmbiguous(
            AidenRemoteClientError.unexpectedStatus(503)
        ))
        XCTAssertTrue(aidenBotAvatarMutationFailureIsAmbiguous(
            AidenRemoteClientError.unexpectedStatus(400)
        ))
        XCTAssertTrue(aidenBotAvatarMutationFailureIsAmbiguous(
            AidenRemoteClientError.unexpectedStatus(409)
        ))
        XCTAssertTrue(aidenBotAvatarMutationFailureIsAmbiguous(
            try refusal(409, "idempotency_in_flight")
        ))
        XCTAssertTrue(aidenBotAvatarMutationFailureIsAmbiguous(
            try refusal(500, "internal_error")
        ))
        XCTAssertFalse(aidenBotAvatarMutationFailureIsAmbiguous(
            try refusal(409, "internal_error")
        ))
        XCTAssertFalse(aidenBotAvatarMutationFailureIsAmbiguous(
            try refusal(400, "invalid_request")
        ))
        XCTAssertFalse(aidenBotAvatarMutationFailureIsAmbiguous(
            try refusal(409, "revision_conflict")
        ))
        XCTAssertFalse(aidenBotAvatarMutationFailureIsAmbiguous(
            AidenRemoteClientError.installationChanged
        ))
    }

    @MainActor
    func testReplayed409InternalErrorAfterLostAvatarUploadReleasesSettledKeyWhileMalformed409RetainsKey() async throws {
        let fixture = try Self.fixtureObject()
        let typedFixture = try Self.typedFixture()
        let root = FileManager.default.temporaryDirectory
            .appending(path: "aiden-avatar-replay-\(UUID().uuidString)", directoryHint: .isDirectory)
        defer { try? FileManager.default.removeItem(at: root) }
        let cache = AidenBotCache(root: root)
        let candidate = try AidenBotGeneratedAvatarNormalizer.normalize(
            Self.solidImageData(width: 800, height: 800, color: .systemTeal)
        )
        let uploadedRevision = "avatar_revision_\(String(repeating: "9", count: 32))"
        let uploadedAsset = Self.assetObject(revision: uploadedRevision, byteSize: candidate.count)
        var currentDetail = try XCTUnwrap(fixture["botDetail"] as? [String: Any])
        var currentAvatar = try XCTUnwrap(currentDetail["avatar"] as? [String: Any])
        currentAvatar.removeValue(forKey: "asset")
        currentDetail["avatar"] = currentAvatar
        var putKeys: [String] = []
        var putCount = 0

        AidenAvatarURLProtocol.handler = { request in
            let path = try XCTUnwrap(request.url?.path)
            switch (request.httpMethod, path) {
            case ("GET", "/api/aiden/v1/server"):
                return try Self.jsonResponse(request, status: 200, object: try XCTUnwrap(fixture["server"]))
            case ("GET", "/api/aiden/v1/workspaces"):
                return try Self.jsonResponse(request, status: 200, object: ["workspaces": []])
            case ("GET", "/api/aiden/v1/bots/bot_fixture_01"):
                return try Self.jsonResponse(request, status: 200, object: currentDetail)
            case ("PUT", "/api/aiden/v1/bots/bot_fixture_01/avatar"):
                putCount += 1
                putKeys.append(try XCTUnwrap(request.value(forHTTPHeaderField: "Idempotency-Key")))
                switch putCount {
                case 1:
                    // Lost first rejection response: retain key.
                    throw URLError(.networkConnectionLost)
                case 2:
                    // Malformed 409 body cannot masquerade as decoded internal_error: retain key.
                    let response = try XCTUnwrap(HTTPURLResponse(
                        url: try XCTUnwrap(request.url),
                        statusCode: 409,
                        httpVersion: "HTTP/1.1",
                        headerFields: ["Content-Type": "application/json", "Aiden-Protocol-Version": "1"]
                    ))
                    return (response, Data("malformed-409".utf8))
                case 3:
                    // 409 idempotency_in_flight: retain key.
                    return try Self.jsonResponse(request, status: 409, object: [
                        "error": [
                            "code": "idempotency_in_flight",
                            "message": "Still running.",
                            "requestId": "req_avatar_inflight",
                            "retryable": true,
                        ] as [String: Any],
                    ])
                case 4:
                    // Decoded 409 internal_error (replayed settled rejection): release settled key.
                    return try Self.jsonResponse(request, status: 409, object: [
                        "error": [
                            "code": "internal_error",
                            "message": "This Bot request cannot be safely repeated.",
                            "requestId": "req_avatar_replay",
                            "retryable": false,
                        ] as [String: Any],
                    ])
                default:
                    var avatar = try XCTUnwrap(currentDetail["avatar"] as? [String: Any])
                    avatar["asset"] = uploadedAsset
                    currentDetail["avatar"] = avatar
                    return try Self.jsonResponse(request, status: 200, object: uploadedAsset)
                }
            case ("GET", "/api/aiden/v1/bots/bot_fixture_01/avatar/\(uploadedRevision)"):
                return try Self.imageResponse(request, data: candidate)
            default:
                XCTFail("Unexpected avatar replay request: \(request.httpMethod ?? "nil") \(path)")
                return try Self.jsonResponse(request, status: 404, object: ["error": try XCTUnwrap(fixture["error"])])
            }
        }

        let session = Self.mockSession()
        let keychain = AidenAvatarMemoryKeychain()
        let store = AidenInstallationStore(keychain: keychain)
        _ = try store.savePairing(
            typedFixture.pairingExchange,
            trust: .init(mode: .system),
            name: "Avatar Replay Mac",
            validatedServer: typedFixture.server
        )
        let coordinator = AidenRemoteCoordinator(
            installationStore: store,
            clientFactory: { _, credential in
                AidenRemoteClient(
                    endpoint: URL(string: "https://aiden-fixture.example.test/api/aiden/v1")!,
                    credential: credential,
                    session: session
                )
            }
        )
        await coordinator.start()
        let model = AidenBotGeneratedAvatarModel(
            coordinator: coordinator,
            machine: nil,
            botID: "bot_fixture_01",
            cache: cache
        )
        await model.sessionDidChangeAndRefresh()
        await model.ingestCopiedCandidate(data: candidate)

        await model.useCandidate() // 1: lost response -> retains key
        await model.useCandidate() // 2: malformed 409 -> retains key
        await model.useCandidate() // 3: 409 idempotency_in_flight -> retains key
        await model.useCandidate() // 4: decoded 409 internal_error -> releases settled key
        await model.useCandidate() // 5: fresh attempt mints new key and succeeds

        XCTAssertEqual(putCount, 5)
        XCTAssertEqual(putKeys[0], putKeys[1], "Lost response retains key")
        XCTAssertEqual(putKeys[1], putKeys[2], "Malformed 409 retains key")
        XCTAssertEqual(putKeys[2], putKeys[3], "409 idempotency_in_flight retains key")
        XCTAssertNotEqual(putKeys[3], putKeys[4], "Decoded replayed 409 internal_error releases settled key for fresh attempt")
        XCTAssertTrue(model.hasGeneratedAvatar)
    }

    @MainActor
    func testLifecycleReusesAmbiguousUploadKeyReplacesByAssetRevisionAndReconcilesLostDelete() async throws {
        let fixture = try Self.fixtureObject()
        let typedFixture = try Self.typedFixture()
        let root = FileManager.default.temporaryDirectory
            .appending(path: "aiden-avatar-lifecycle-\(UUID().uuidString)", directoryHint: .isDirectory)
        defer { try? FileManager.default.removeItem(at: root) }
        let cache = AidenBotCache(root: root)
        let firstCandidate = try AidenBotGeneratedAvatarNormalizer.normalize(
            Self.solidImageData(width: 900, height: 700, color: .systemIndigo)
        )
        let secondCandidate = try AidenBotGeneratedAvatarNormalizer.normalize(
            Self.solidImageData(width: 700, height: 900, color: .systemOrange)
        )
        let firstRevision = "avatar_revision_\(String(repeating: "1", count: 32))"
        let secondRevision = "avatar_revision_\(String(repeating: "2", count: 32))"
        let firstAsset = Self.assetObject(revision: firstRevision, byteSize: firstCandidate.count)
        let secondAsset = Self.assetObject(revision: secondRevision, byteSize: secondCandidate.count)
        var currentDetail = try XCTUnwrap(fixture["botDetail"] as? [String: Any])
        var currentAvatar = try XCTUnwrap(currentDetail["avatar"] as? [String: Any])
        currentAvatar.removeValue(forKey: "asset")
        currentDetail["avatar"] = currentAvatar
        let initialBotRevision = try XCTUnwrap(currentDetail["revision"] as? String)
        var putKeys: [String] = []
        var putMatches: [String] = []
        var deleteMatches: [String] = []
        var putCount = 0

        AidenAvatarURLProtocol.handler = { request in
            let path = try XCTUnwrap(request.url?.path)
            switch (request.httpMethod, path) {
            case ("GET", "/api/aiden/v1/server"):
                return try Self.jsonResponse(request, status: 200, object: try XCTUnwrap(fixture["server"]))
            case ("GET", "/api/aiden/v1/workspaces"):
                return try Self.jsonResponse(request, status: 200, object: ["workspaces": []])
            case ("GET", "/api/aiden/v1/bots/bot_fixture_01"):
                return try Self.jsonResponse(request, status: 200, object: currentDetail)
            case ("PUT", "/api/aiden/v1/bots/bot_fixture_01/avatar"):
                putCount += 1
                putKeys.append(try XCTUnwrap(request.value(forHTTPHeaderField: "Idempotency-Key")))
                putMatches.append(try XCTUnwrap(request.value(forHTTPHeaderField: "If-Match")))
                if putCount == 1 {
                    // A decoded before-effect refusal is definite, so the key is
                    // discarded. An undecodable 400 would stay ambiguous.
                    return try Self.jsonResponse(request, status: 400, object: [
                        "error": [
                            "code": "invalid_request",
                            "message": "The avatar upload was refused.",
                            "requestId": "req_avatar_refused",
                            "retryable": false,
                        ] as [String: Any],
                    ])
                }
                if putCount == 2 {
                    throw URLError(.networkConnectionLost)
                }
                let nextAsset = putCount == 3 ? firstAsset : secondAsset
                var avatar = try XCTUnwrap(currentDetail["avatar"] as? [String: Any])
                avatar["asset"] = nextAsset
                currentDetail["avatar"] = avatar
                return try Self.jsonResponse(request, status: 200, object: nextAsset)
            case ("GET", "/api/aiden/v1/bots/bot_fixture_01/avatar/\(firstRevision)"):
                return try Self.imageResponse(request, data: firstCandidate)
            case ("GET", "/api/aiden/v1/bots/bot_fixture_01/avatar/\(secondRevision)"):
                return try Self.imageResponse(request, data: secondCandidate)
            case ("DELETE", "/api/aiden/v1/bots/bot_fixture_01/avatar"):
                deleteMatches.append(try XCTUnwrap(request.value(forHTTPHeaderField: "If-Match")))
                var avatar = try XCTUnwrap(currentDetail["avatar"] as? [String: Any])
                avatar.removeValue(forKey: "asset")
                currentDetail["avatar"] = avatar
                throw URLError(.networkConnectionLost)
            default:
                XCTFail("Unexpected avatar lifecycle request: \(request.httpMethod ?? "nil") \(path)")
                return try Self.jsonResponse(
                    request,
                    status: 404,
                    object: ["error": try XCTUnwrap(fixture["error"])]
                )
            }
        }

        let session = Self.mockSession()
        let keychain = AidenAvatarMemoryKeychain()
        let store = AidenInstallationStore(keychain: keychain)
        _ = try store.savePairing(
            typedFixture.pairingExchange,
            trust: .init(mode: .system),
            name: "Avatar Mac",
            validatedServer: typedFixture.server
        )
        let coordinator = AidenRemoteCoordinator(
            installationStore: store,
            clientFactory: { _, credential in
                AidenRemoteClient(
                    endpoint: URL(string: "https://aiden-fixture.example.test/api/aiden/v1")!,
                    credential: credential,
                    session: session
                )
            }
        )
        await coordinator.start()
        XCTAssertEqual(coordinator.connectionState, .connected)
        let model = AidenBotGeneratedAvatarModel(
            coordinator: coordinator,
            machine: nil,
            botID: "bot_fixture_01",
            cache: cache
        )
        await model.sessionDidChangeAndRefresh()
        XCTAssertFalse(model.hasGeneratedAvatar)

        await model.ingestCopiedCandidate(data: firstCandidate)
        await model.useCandidate() // definite 400; key must be discarded
        XCTAssertTrue(model.hasCandidate)
        await model.useCandidate() // lost response with no commit; key retained
        XCTAssertTrue(model.hasCandidate)
        await model.useCandidate() // same key succeeds

        XCTAssertEqual(putCount, 3)
        XCTAssertNotEqual(putKeys[0], putKeys[1])
        XCTAssertEqual(putKeys[1], putKeys[2])
        XCTAssertEqual(putMatches, [initialBotRevision, initialBotRevision, initialBotRevision])
        XCTAssertFalse(model.hasCandidate)
        XCTAssertEqual(model.authoritativeBot?.avatar.asset?.assetRevision, firstRevision)
        XCTAssertNotNil(model.currentImage)
        let cachedFirst = await cache.avatar(
            instanceId: typedFixture.pairingExchange.instanceId,
            deviceId: typedFixture.pairingExchange.deviceId,
            botId: "bot_fixture_01",
            assetRevision: firstRevision
        )
        XCTAssertEqual(cachedFirst, firstCandidate)

        await model.ingestCopiedCandidate(data: secondCandidate)
        await model.useCandidate()
        XCTAssertEqual(putCount, 4)
        XCTAssertEqual(putMatches.last, firstRevision)
        XCTAssertEqual(model.authoritativeBot?.avatar.asset?.assetRevision, secondRevision)

        await model.revertToSemanticAvatar()
        XCTAssertEqual(deleteMatches, [secondRevision])
        XCTAssertFalse(model.hasGeneratedAvatar)
        XCTAssertNil(model.currentImage)
        let cachedSecond = await cache.avatar(
            instanceId: typedFixture.pairingExchange.instanceId,
            deviceId: typedFixture.pairingExchange.deviceId,
            botId: "bot_fixture_01",
            assetRevision: secondRevision
        )
        XCTAssertNil(cachedSecond)
    }

    @MainActor
    func testLostUploadResponseThatCommittedReconcilesWithoutReplay() async throws {
        let fixture = try Self.fixtureObject()
        let typedFixture = try Self.typedFixture()
        let candidate = try AidenBotGeneratedAvatarNormalizer.normalize(
            Self.solidImageData(width: 760, height: 820, color: .systemTeal)
        )
        let revision = "avatar_revision_\(String(repeating: "d", count: 32))"
        let asset = Self.assetObject(revision: revision, byteSize: candidate.count)
        var currentDetail = try XCTUnwrap(fixture["botDetail"] as? [String: Any])
        currentDetail = try Self.detailObject(base: currentDetail, asset: nil)
        var putCount = 0
        var putKeys: [String] = []

        AidenAvatarURLProtocol.handler = { request in
            let path = try XCTUnwrap(request.url?.path)
            switch (request.httpMethod, path) {
            case ("GET", "/api/aiden/v1/server"):
                return try Self.jsonResponse(request, status: 200, object: try XCTUnwrap(fixture["server"]))
            case ("GET", "/api/aiden/v1/workspaces"):
                return try Self.jsonResponse(request, status: 200, object: ["workspaces": []])
            case ("GET", "/api/aiden/v1/bots/bot_fixture_01"):
                return try Self.jsonResponse(request, status: 200, object: currentDetail)
            case ("PUT", "/api/aiden/v1/bots/bot_fixture_01/avatar"):
                putCount += 1
                putKeys.append(try XCTUnwrap(request.value(forHTTPHeaderField: "Idempotency-Key")))
                currentDetail = try Self.detailObject(base: currentDetail, asset: asset)
                throw URLError(.networkConnectionLost)
            case ("GET", "/api/aiden/v1/bots/bot_fixture_01/avatar/\(revision)"):
                return try Self.imageResponse(request, data: candidate)
            default:
                XCTFail("Unexpected committed-upload request \(request.httpMethod ?? "nil") \(path)")
                return try Self.jsonResponse(
                    request,
                    status: 404,
                    object: ["error": try XCTUnwrap(fixture["error"])]
                )
            }
        }

        let keychain = AidenAvatarMemoryKeychain()
        let store = AidenInstallationStore(keychain: keychain)
        _ = try store.savePairing(
            typedFixture.pairingExchange,
            trust: .init(mode: .system),
            name: "Avatar Mac",
            validatedServer: typedFixture.server
        )
        let coordinator = AidenRemoteCoordinator(
            installationStore: store,
            clientFactory: { _, credential in
                AidenRemoteClient(
                    endpoint: typedFixture.pairingExchange.endpoint,
                    credential: credential,
                    session: Self.mockSession()
                )
            }
        )
        await coordinator.start()
        let model = AidenBotGeneratedAvatarModel(coordinator: coordinator, machine: nil, botID: "bot_fixture_01")
        await model.sessionDidChangeAndRefresh()
        await model.ingestCopiedCandidate(data: candidate)

        await model.useCandidate()

        XCTAssertEqual(putCount, 1)
        XCTAssertEqual(putKeys.count, 1)
        XCTAssertFalse(model.hasCandidate)
        XCTAssertFalse(model.isBusy)
        XCTAssertEqual(model.phase, .idle)
        XCTAssertEqual(model.authoritativeBot?.avatar.asset?.assetRevision, revision)
        XCTAssertNotNil(model.currentImage)
    }

    @MainActor
    func testRetainedAmbiguousUploadRetryStaysSingleFlightThroughReconciliation() async throws {
        let fixture = try Self.fixtureObject()
        let typedFixture = try Self.typedFixture()
        let candidate = try AidenBotGeneratedAvatarNormalizer.normalize(
            Self.solidImageData(width: 810, height: 790, color: .systemMint)
        )
        let revision = "avatar_revision_\(String(repeating: "e", count: 32))"
        let asset = Self.assetObject(revision: revision, byteSize: candidate.count)
        var currentDetail = try XCTUnwrap(fixture["botDetail"] as? [String: Any])
        currentDetail = try Self.detailObject(base: currentDetail, asset: nil)
        var putCount = 0
        var putKeys: [String] = []
        let reconciliationEntered = expectation(description: "retained upload reconciliation entered")

        AidenAvatarURLProtocol.handler = { request in
            let path = try XCTUnwrap(request.url?.path)
            switch (request.httpMethod, path) {
            case ("GET", "/api/aiden/v1/server"):
                return try Self.jsonResponse(request, status: 200, object: try XCTUnwrap(fixture["server"]))
            case ("GET", "/api/aiden/v1/workspaces"):
                return try Self.jsonResponse(request, status: 200, object: ["workspaces": []])
            case ("GET", "/api/aiden/v1/bots/bot_fixture_01"):
                return try Self.jsonResponse(request, status: 200, object: currentDetail)
            case ("PUT", "/api/aiden/v1/bots/bot_fixture_01/avatar"):
                putCount += 1
                putKeys.append(try XCTUnwrap(request.value(forHTTPHeaderField: "Idempotency-Key")))
                if putCount == 1 {
                    throw URLError(.networkConnectionLost)
                }
                currentDetail = try Self.detailObject(base: currentDetail, asset: asset)
                return try Self.jsonResponse(request, status: 200, object: asset)
            case ("GET", "/api/aiden/v1/bots/bot_fixture_01/avatar/\(revision)"):
                return try Self.imageResponse(request, data: candidate)
            default:
                XCTFail("Unexpected single-flight request \(request.httpMethod ?? "nil") \(path)")
                return try Self.jsonResponse(
                    request,
                    status: 404,
                    object: ["error": try XCTUnwrap(fixture["error"])]
                )
            }
        }

        let keychain = AidenAvatarMemoryKeychain()
        let store = AidenInstallationStore(keychain: keychain)
        _ = try store.savePairing(
            typedFixture.pairingExchange,
            trust: .init(mode: .system),
            name: "Avatar Mac",
            validatedServer: typedFixture.server
        )
        let coordinator = AidenRemoteCoordinator(
            installationStore: store,
            clientFactory: { _, credential in
                AidenRemoteClient(
                    endpoint: typedFixture.pairingExchange.endpoint,
                    credential: credential,
                    session: Self.mockSession()
                )
            }
        )
        await coordinator.start()
        let model = AidenBotGeneratedAvatarModel(coordinator: coordinator, machine: nil, botID: "bot_fixture_01")
        await model.sessionDidChangeAndRefresh()
        await model.ingestCopiedCandidate(data: candidate)
        await model.useCandidate()
        XCTAssertEqual(putCount, 1)
        XCTAssertTrue(model.hasCandidate)

        AidenAvatarURLProtocol.deferNextResponse(
            path: "/api/aiden/v1/bots/bot_fixture_01",
            onDeferred: { reconciliationEntered.fulfill() }
        )
        let retry = Task { await model.useCandidate() }
        await fulfillment(of: [reconciliationEntered], timeout: 2)
        XCTAssertTrue(model.isBusy)
        let duplicate = Task { await model.useCandidate() }
        await duplicate.value
        XCTAssertEqual(putCount, 1)
        XCTAssertTrue(model.isBusy)

        AidenAvatarURLProtocol.completeDeferredResponse()
        await retry.value

        XCTAssertEqual(putCount, 2)
        XCTAssertEqual(putKeys.count, 2)
        XCTAssertEqual(putKeys[0], putKeys[1])
        XCTAssertFalse(model.isBusy)
        XCTAssertFalse(model.hasCandidate)
        XCTAssertEqual(model.authoritativeBot?.avatar.asset?.assetRevision, revision)
    }

    @MainActor
    func testOverlappingSameContextLoadsPublishOnlyNewestAttempt() async throws {
        let fixture = try Self.fixtureObject()
        let typedFixture = try Self.typedFixture()
        let oldBytes = try AidenBotGeneratedAvatarNormalizer.normalize(
            Self.solidImageData(width: 700, height: 700, color: .systemRed)
        )
        let newBytes = try AidenBotGeneratedAvatarNormalizer.normalize(
            Self.solidImageData(width: 700, height: 700, color: .systemGreen)
        )
        let oldRevision = "avatar_revision_\(String(repeating: "a", count: 32))"
        let newRevision = "avatar_revision_\(String(repeating: "b", count: 32))"
        let base = try XCTUnwrap(fixture["botDetail"] as? [String: Any])
        let oldDetail = try Self.detailObject(
            base: base,
            asset: Self.assetObject(revision: oldRevision, byteSize: oldBytes.count)
        )
        let newDetail = try Self.detailObject(
            base: base,
            asset: Self.assetObject(revision: newRevision, byteSize: newBytes.count)
        )
        let firstEntered = expectation(description: "first Bot detail load entered")
        let countLock = NSLock()
        var botLoadCount = 0

        AidenAvatarURLProtocol.handler = { request in
            let path = try XCTUnwrap(request.url?.path)
            switch (request.httpMethod, path) {
            case ("GET", "/api/aiden/v1/server"):
                return try Self.jsonResponse(request, status: 200, object: try XCTUnwrap(fixture["server"]))
            case ("GET", "/api/aiden/v1/workspaces"):
                return try Self.jsonResponse(request, status: 200, object: ["workspaces": []])
            case ("GET", "/api/aiden/v1/bots/bot_fixture_01"):
                countLock.lock()
                botLoadCount += 1
                let load = botLoadCount
                countLock.unlock()
                if load == 1 {
                    return try Self.jsonResponse(request, status: 200, object: oldDetail)
                }
                return try Self.jsonResponse(request, status: 200, object: newDetail)
            case ("GET", "/api/aiden/v1/bots/bot_fixture_01/avatar/\(oldRevision)"):
                return try Self.imageResponse(request, data: oldBytes)
            case ("GET", "/api/aiden/v1/bots/bot_fixture_01/avatar/\(newRevision)"):
                return try Self.imageResponse(request, data: newBytes)
            default:
                XCTFail("Unexpected overlapping-load request \(request.httpMethod ?? "nil") \(path)")
                return try Self.jsonResponse(
                    request,
                    status: 404,
                    object: ["error": try XCTUnwrap(fixture["error"])]
                )
            }
        }

        let keychain = AidenAvatarMemoryKeychain()
        let store = AidenInstallationStore(keychain: keychain)
        _ = try store.savePairing(
            typedFixture.pairingExchange,
            trust: .init(mode: .system),
            name: "Avatar Mac",
            validatedServer: typedFixture.server
        )
        let coordinator = AidenRemoteCoordinator(
            installationStore: store,
            clientFactory: { _, credential in
                AidenRemoteClient(
                    endpoint: typedFixture.pairingExchange.endpoint,
                    credential: credential,
                    session: Self.mockSession()
                )
            }
        )
        await coordinator.start()
        let cacheRoot = FileManager.default.temporaryDirectory
            .appending(path: "aiden-avatar-load-token-\(UUID().uuidString)", directoryHint: .isDirectory)
        defer { try? FileManager.default.removeItem(at: cacheRoot) }
        let cache = AidenBotCache(root: cacheRoot)
        let model = AidenBotGeneratedAvatarModel(
            coordinator: coordinator,
            machine: nil,
            botID: "bot_fixture_01",
            cache: cache
        )

        AidenAvatarURLProtocol.deferNextResponse(
            path: "/api/aiden/v1/bots/bot_fixture_01",
            onDeferred: { firstEntered.fulfill() }
        )
        let oldTask = Task { await model.sessionDidChangeAndRefresh() }
        await fulfillment(of: [firstEntered], timeout: 2)
        let newTask = Task { await model.sessionDidChangeAndRefresh() }
        await newTask.value
        AidenAvatarURLProtocol.completeDeferredResponse()
        await oldTask.value

        XCTAssertEqual(model.authoritativeBot?.avatar.asset?.assetRevision, newRevision)
        XCTAssertNotNil(model.currentImage)
        let staleCached = await cache.avatar(
            instanceId: typedFixture.pairingExchange.instanceId,
            deviceId: typedFixture.pairingExchange.deviceId,
            botId: "bot_fixture_01",
            assetRevision: oldRevision
        )
        let currentCached = await cache.avatar(
            instanceId: typedFixture.pairingExchange.instanceId,
            deviceId: typedFixture.pairingExchange.deviceId,
            botId: "bot_fixture_01",
            assetRevision: newRevision
        )
        XCTAssertNil(staleCached)
        XCTAssertEqual(currentCached, newBytes)
    }

    @MainActor
    func testConcurrentMacReplacementClearsUnconfirmedCandidateAndShowsAuthoritativePhoto() async throws {
        let fixture = try Self.fixtureObject()
        let typedFixture = try Self.typedFixture()
        let candidate = try AidenBotGeneratedAvatarNormalizer.normalize(
            Self.solidImageData(width: 800, height: 800, color: .systemRed)
        )
        let macPhoto = try AidenBotGeneratedAvatarNormalizer.normalize(
            Self.solidImageData(width: 800, height: 800, color: .systemGreen)
        )
        let macRevision = "avatar_revision_\(String(repeating: "c", count: 32))"
        let macAsset = Self.assetObject(revision: macRevision, byteSize: macPhoto.count)
        var currentDetail = try XCTUnwrap(fixture["botDetail"] as? [String: Any])
        currentDetail = try Self.detailObject(base: currentDetail, asset: nil)
        var putCount = 0

        AidenAvatarURLProtocol.handler = { request in
            let path = try XCTUnwrap(request.url?.path)
            switch (request.httpMethod, path) {
            case ("GET", "/api/aiden/v1/server"):
                return try Self.jsonResponse(request, status: 200, object: try XCTUnwrap(fixture["server"]))
            case ("GET", "/api/aiden/v1/workspaces"):
                return try Self.jsonResponse(request, status: 200, object: ["workspaces": []])
            case ("GET", "/api/aiden/v1/bots/bot_fixture_01"):
                return try Self.jsonResponse(request, status: 200, object: currentDetail)
            case ("PUT", "/api/aiden/v1/bots/bot_fixture_01/avatar"):
                putCount += 1
                XCTFail("Preflight avatar drift must stop before PUT")
                return try Self.jsonResponse(request, status: 200, object: macAsset)
            case ("GET", "/api/aiden/v1/bots/bot_fixture_01/avatar/\(macRevision)"):
                return try Self.imageResponse(request, data: macPhoto)
            default:
                return try Self.jsonResponse(
                    request,
                    status: 404,
                    object: ["error": try XCTUnwrap(fixture["error"])]
                )
            }
        }

        let keychain = AidenAvatarMemoryKeychain()
        let store = AidenInstallationStore(keychain: keychain)
        _ = try store.savePairing(
            typedFixture.pairingExchange,
            trust: .init(mode: .system),
            name: "Avatar Mac",
            validatedServer: typedFixture.server
        )
        let session = Self.mockSession()
        let coordinator = AidenRemoteCoordinator(
            installationStore: store,
            clientFactory: { _, credential in
                AidenRemoteClient(
                    endpoint: typedFixture.pairingExchange.endpoint,
                    credential: credential,
                    session: session
                )
            }
        )
        await coordinator.start()
        let model = AidenBotGeneratedAvatarModel(coordinator: coordinator, machine: nil, botID: "bot_fixture_01")
        await model.sessionDidChangeAndRefresh()
        await model.ingestCopiedCandidate(data: candidate)
        currentDetail = try Self.detailObject(base: currentDetail, asset: macAsset)

        await model.useCandidate()

        XCTAssertEqual(putCount, 0)
        XCTAssertFalse(model.hasCandidate)
        XCTAssertEqual(model.authoritativeBot?.avatar.asset?.assetRevision, macRevision)
        XCTAssertNotNil(model.currentImage)
        XCTAssertEqual(model.phase, .idle)
        XCTAssertTrue(model.errorMessage?.contains("changed on your paired computer") == true)
    }

    @MainActor
    func testConcurrentMacReplacementBlocksDeleteUntilPhotoIsReconfirmed() async throws {
        let fixture = try Self.fixtureObject()
        let typedFixture = try Self.typedFixture()
        let observedPhoto = try AidenBotGeneratedAvatarNormalizer.normalize(
            Self.solidImageData(width: 800, height: 800, color: .systemBlue)
        )
        let replacementPhoto = try AidenBotGeneratedAvatarNormalizer.normalize(
            Self.solidImageData(width: 800, height: 800, color: .systemYellow)
        )
        let observedRevision = "avatar_revision_\(String(repeating: "f", count: 32))"
        let replacementRevision = "avatar_revision_\(String(repeating: "9", count: 32))"
        let observedAsset = Self.assetObject(revision: observedRevision, byteSize: observedPhoto.count)
        let replacementAsset = Self.assetObject(revision: replacementRevision, byteSize: replacementPhoto.count)
        var currentDetail = try Self.detailObject(
            base: try XCTUnwrap(fixture["botDetail"] as? [String: Any]),
            asset: observedAsset
        )
        var deleteCount = 0

        AidenAvatarURLProtocol.handler = { request in
            let path = try XCTUnwrap(request.url?.path)
            switch (request.httpMethod, path) {
            case ("GET", "/api/aiden/v1/server"):
                return try Self.jsonResponse(request, status: 200, object: try XCTUnwrap(fixture["server"]))
            case ("GET", "/api/aiden/v1/workspaces"):
                return try Self.jsonResponse(request, status: 200, object: ["workspaces": []])
            case ("GET", "/api/aiden/v1/bots/bot_fixture_01"):
                return try Self.jsonResponse(request, status: 200, object: currentDetail)
            case ("GET", "/api/aiden/v1/bots/bot_fixture_01/avatar/\(observedRevision)"):
                return try Self.imageResponse(request, data: observedPhoto)
            case ("GET", "/api/aiden/v1/bots/bot_fixture_01/avatar/\(replacementRevision)"):
                return try Self.imageResponse(request, data: replacementPhoto)
            case ("DELETE", "/api/aiden/v1/bots/bot_fixture_01/avatar"):
                deleteCount += 1
                XCTFail("Preflight avatar drift must stop before DELETE")
                return try Self.jsonResponse(request, status: 200, object: currentDetail)
            default:
                XCTFail("Unexpected delete-drift request \(request.httpMethod ?? "nil") \(path)")
                return try Self.jsonResponse(
                    request,
                    status: 404,
                    object: ["error": try XCTUnwrap(fixture["error"])]
                )
            }
        }

        let keychain = AidenAvatarMemoryKeychain()
        let store = AidenInstallationStore(keychain: keychain)
        _ = try store.savePairing(
            typedFixture.pairingExchange,
            trust: .init(mode: .system),
            name: "Avatar Mac",
            validatedServer: typedFixture.server
        )
        let coordinator = AidenRemoteCoordinator(
            installationStore: store,
            clientFactory: { _, credential in
                AidenRemoteClient(
                    endpoint: typedFixture.pairingExchange.endpoint,
                    credential: credential,
                    session: Self.mockSession()
                )
            }
        )
        await coordinator.start()
        let model = AidenBotGeneratedAvatarModel(coordinator: coordinator, machine: nil, botID: "bot_fixture_01")
        await model.sessionDidChangeAndRefresh()
        XCTAssertEqual(model.authoritativeBot?.avatar.asset?.assetRevision, observedRevision)
        currentDetail = try Self.detailObject(base: currentDetail, asset: replacementAsset)

        await model.revertToSemanticAvatar()

        XCTAssertEqual(deleteCount, 0)
        XCTAssertFalse(model.isBusy)
        XCTAssertEqual(model.phase, .idle)
        XCTAssertEqual(model.authoritativeBot?.avatar.asset?.assetRevision, replacementRevision)
        XCTAssertNotNil(model.currentImage)
        XCTAssertTrue(model.errorMessage?.contains("changed on your paired computer") == true)
    }

    @MainActor
    func testCredentialRevocationDuringNestedUploadReconciliationPurgesRasterAuthority() async throws {
        let fixture = try Self.fixtureObject()
        let typedFixture = try Self.typedFixture()
        var detail = try XCTUnwrap(fixture["botDetail"] as? [String: Any])
        detail = try Self.detailObject(base: detail, asset: nil)
        var revoked = false

        AidenAvatarURLProtocol.handler = { request in
            let path = try XCTUnwrap(request.url?.path)
            switch (request.httpMethod, path) {
            case ("GET", "/api/aiden/v1/server"):
                return try Self.jsonResponse(request, status: 200, object: try XCTUnwrap(fixture["server"]))
            case ("GET", "/api/aiden/v1/workspaces"):
                return try Self.jsonResponse(request, status: 200, object: ["workspaces": []])
            case ("GET", "/api/aiden/v1/bots/bot_fixture_01"):
                if revoked {
                    return try Self.jsonResponse(
                        request,
                        status: 403,
                        object: ["error": [
                            "code": "credential_revoked",
                            "message": "This device credential was revoked.",
                            "requestId": "request_avatar_revoked",
                            "retryable": false,
                        ]]
                    )
                }
                return try Self.jsonResponse(request, status: 200, object: detail)
            case ("PUT", "/api/aiden/v1/bots/bot_fixture_01/avatar"):
                revoked = true
                throw URLError(.networkConnectionLost)
            default:
                return try Self.jsonResponse(
                    request,
                    status: 404,
                    object: ["error": try XCTUnwrap(fixture["error"])]
                )
            }
        }

        let keychain = AidenAvatarMemoryKeychain()
        let store = AidenInstallationStore(keychain: keychain)
        _ = try store.savePairing(
            typedFixture.pairingExchange,
            trust: .init(mode: .system),
            name: "Avatar Mac",
            validatedServer: typedFixture.server
        )
        let session = Self.mockSession()
        let coordinator = AidenRemoteCoordinator(
            installationStore: store,
            clientFactory: { _, credential in
                AidenRemoteClient(
                    endpoint: typedFixture.pairingExchange.endpoint,
                    credential: credential,
                    session: session
                )
            }
        )
        await coordinator.start()
        let model = AidenBotGeneratedAvatarModel(coordinator: coordinator, machine: nil, botID: "bot_fixture_01")
        await model.sessionDidChangeAndRefresh()
        await model.ingestCopiedCandidate(
            data: Self.solidImageData(width: 700, height: 700, color: .systemPurple)
        )

        await model.useCandidate()

        XCTAssertNil(store.activeInstallation)
        XCTAssertEqual(coordinator.connectionState, .needsPairing)
        XCTAssertFalse(model.hasCandidate)
        XCTAssertNil(model.currentImage)
        XCTAssertNil(model.authoritativeBot)
    }
    /// A paired Mac with one Bot whose photo the test can hold, lose or refuse.
    @MainActor
    private final class PhotoMac {
        static let botPath = "/api/aiden/v1/bots/bot_fixture_01"
        static let avatarPath = botPath + "/avatar"
        enum Reply { case accept, loseAfterSaving, loseBeforeSaving, refuse }
        nonisolated(unsafe) var detail: [String: Any]
        nonisolated(unsafe) var photos: [String: Data] = [:]
        nonisolated(unsafe) var reply = Reply.accept
        nonisolated(unsafe) var readFails = false
        nonisolated(unsafe) var putKeys: [String] = []
        nonisolated(unsafe) var deletes = 0
        nonisolated(unsafe) var sent: (bytes: Data, asset: [String: Any])
        nonisolated(unsafe) var changes: [String?] = []
        let coordinator: AidenRemoteCoordinator
        let store: AidenInstallationStore
        let candidate: Data
        private let cacheRoot = FileManager.default.temporaryDirectory.appending(path: "aiden-avatar-machine-\(UUID().uuidString)", directoryHint: .isDirectory)
        private(set) var model: AidenBotGeneratedAvatarModel!

        init(current: UIColor? = nil) async throws {
            let fixture = try AidenBotGeneratedAvatarTests.fixtureObject()
            let typed = try AidenBotGeneratedAvatarTests.typedFixture()
            candidate = try Self.photo(.systemTeal)
            sent = (candidate, AidenBotGeneratedAvatarTests.assetObject(revision: Self.revision("b"), byteSize: candidate.count))
            detail = try AidenBotGeneratedAvatarTests.detailObject(base: XCTUnwrap(fixture["botDetail"] as? [String: Any]), asset: nil)
            store = AidenInstallationStore(keychain: AidenAvatarMemoryKeychain())
            _ = try store.savePairing(typed.pairingExchange, trust: .init(mode: .system), name: "Avatar Mac", validatedServer: typed.server)
            coordinator = AidenRemoteCoordinator(installationStore: store, clientFactory: { _, credential in
                AidenRemoteClient(endpoint: typed.pairingExchange.endpoint, credential: credential, session: AidenBotGeneratedAvatarTests.mockSession())
            })
            photos[Self.revision("b")] = candidate
            if let current { try show(current, revision: "a") }
            AidenAvatarURLProtocol.handler = { [unowned self] request in
                let path = request.url?.path ?? ""
                func json(_ status: Int, _ object: Any) throws -> (HTTPURLResponse, Data) { try AidenBotGeneratedAvatarTests.jsonResponse(request, status: status, object: object) }
                switch (request.httpMethod, path) {
                case ("GET", "/api/aiden/v1/server"): return try json(200, XCTUnwrap(fixture["server"]))
                case ("GET", "/api/aiden/v1/workspaces"): return try json(200, ["workspaces": []])
                case ("GET", Self.botPath):
                    if readFails { throw URLError(.timedOut) }
                    return try json(200, detail)
                case ("PUT", Self.avatarPath), ("DELETE", Self.avatarPath):
                    let isUpload = request.httpMethod == "PUT"
                    if isUpload { putKeys.append(request.value(forHTTPHeaderField: "Idempotency-Key") ?? "") } else { deletes += 1 }
                    if reply == .accept || reply == .loseAfterSaving {
                        detail = try AidenBotGeneratedAvatarTests.detailObject(base: detail, asset: isUpload ? sent.asset : nil)
                    }
                    switch reply {
                    case .accept: return try json(200, isUpload ? sent.asset : detail)
                    case .loseAfterSaving, .loseBeforeSaving: throw URLError(.networkConnectionLost)
                    case .refuse: return try json(403, ["error": ["code": "capability_denied", "message": "Refused.", "requestId": "r1", "retryable": false]])
                    }
                default:
                    if let data = photos[String(path.dropFirst(Self.avatarPath.count + 1))] { return try AidenBotGeneratedAvatarTests.imageResponse(request, data: data) }
                    return try json(404, ["error": XCTUnwrap(fixture["error"])])
                }
            }
            await coordinator.start()
            model = AidenBotGeneratedAvatarModel(coordinator: coordinator, machine: nil, botID: "bot_fixture_01", cache: AidenBotCache(root: cacheRoot)) { [unowned self] in
                changes.append($0.avatar.asset?.assetRevision)
            }
        }

        deinit { try? FileManager.default.removeItem(at: cacheRoot) }

        static func revision(_ letter: String) -> String { "avatar_revision_\(String(repeating: letter, count: 32))" }
        static func photo(_ color: UIColor) throws -> Data {
            try AidenBotGeneratedAvatarNormalizer.normalize(AidenBotGeneratedAvatarTests.solidImageData(width: 600, height: 600, color: color))
        }
        func show(_ color: UIColor, revision letter: String) throws {
            let data = try Self.photo(color); photos[Self.revision(letter)] = data
            detail = try AidenBotGeneratedAvatarTests.detailObject(base: detail, asset: AidenBotGeneratedAvatarTests.assetObject(revision: Self.revision(letter), byteSize: data.count))
        }
        var shown: String? { model.authoritativeBot?.avatar.asset?.assetRevision }
    }

    /// Runs `work` up to the response for `path`, then `meanwhile`, then the rest.
    @MainActor
    private func holding(_ path: String, _ work: @escaping @MainActor () async -> Void, meanwhile: @MainActor () async throws -> Void) async rethrows {
        let held = expectation(description: "held \(path)")
        AidenAvatarURLProtocol.deferNextResponse(path: path) { held.fulfill() }
        let task = Task { await work() }
        await fulfillment(of: [held], timeout: 5)
        try await meanwhile()
        AidenAvatarURLProtocol.completeDeferredResponse()
        await task.value
    }

    @MainActor
    func testACandidateSurvivesAReloadWhetherOrNotItLoads() async throws {
        let mac = try await PhotoMac(current: .systemRed); let model = mac.model!
        await model.sessionDidChangeAndRefresh(); XCTAssertEqual(model.phase, .idle)
        await model.ingestCopiedCandidate(data: mac.candidate); XCTAssertEqual(model.phase, .ready); XCTAssertTrue(model.canUseCandidate)
        await holding(PhotoMac.botPath, { await model.sessionDidChangeAndRefresh() }) {
            XCTAssertTrue(model.isBusy); XCTAssertTrue(model.hasCandidate); XCTAssertFalse(model.canUseCandidate)
        }
        XCTAssertFalse(model.isBusy); XCTAssertNotNil(model.candidateImage); XCTAssertTrue(model.canUseCandidate)
        mac.readFails = true; await model.sessionDidChangeAndRefresh()
        XCTAssertFalse(model.isBusy); XCTAssertEqual(model.phase, .failed); XCTAssertNotNil(model.errorMessage)
        XCTAssertTrue(model.hasCandidate); XCTAssertFalse(model.canUseCandidate, "There is no Bot to save it to until it loads")
        mac.readFails = false; await model.sessionDidChangeAndRefresh(); XCTAssertTrue(model.canUseCandidate); XCTAssertNotEqual(model.phase, .failed)
    }

    @MainActor
    func testARefusedUploadKeepsTheCandidateAndTheNextTryIsANewRequest() async throws {
        let mac = try await PhotoMac(); let model = mac.model!
        await model.sessionDidChangeAndRefresh(); await model.ingestCopiedCandidate(data: mac.candidate)
        mac.reply = .refuse; await model.useCandidate()
        XCTAssertTrue(model.hasCandidate); XCTAssertFalse(model.isBusy); XCTAssertNotNil(model.errorMessage); XCTAssertEqual(mac.changes.count, 0)
        mac.reply = .loseBeforeSaving; await model.useCandidate(); await model.useCandidate()
        mac.reply = .accept; await model.useCandidate()
        XCTAssertEqual(mac.putKeys.count, 4); XCTAssertNotEqual(mac.putKeys[0], mac.putKeys[1]); XCTAssertEqual(Set(mac.putKeys[1...]).count, 1, "An unanswered request is only ever sent again as itself")
        XCTAssertFalse(model.hasCandidate); XCTAssertNil(model.errorMessage); XCTAssertEqual(mac.changes, [PhotoMac.revision("b")])
    }

    @MainActor
    func testAnUnansweredUploadIsSettledByTheNextRefreshWithoutSendingAgain() async throws {
        let mac = try await PhotoMac(); let model = mac.model!
        await model.sessionDidChangeAndRefresh(); await model.ingestCopiedCandidate(data: mac.candidate)
        mac.reply = .loseAfterSaving; let before = mac.detail
        await holding(PhotoMac.botPath, { await model.useCandidate() }) { mac.readFails = true }
        XCTAssertNotEqual(before["avatar"] as? NSDictionary, mac.detail["avatar"] as? NSDictionary)
        XCTAssertTrue(model.hasCandidate); XCTAssertFalse(model.isBusy); XCTAssertNotNil(model.errorMessage); XCTAssertEqual(mac.changes.count, 0)
        mac.readFails = false; await model.sessionDidChangeAndRefresh()
        XCTAssertEqual(mac.putKeys.count, 1); XCTAssertFalse(model.hasCandidate); XCTAssertNil(model.errorMessage)
        XCTAssertEqual(mac.changes, [PhotoMac.revision("b")]); XCTAssertEqual(mac.shown, PhotoMac.revision("b"))
    }

    @MainActor
    func testOnlyTheNewestPickIsPreparedAndCancelDropsIt() async throws {
        let mac = try await PhotoMac(); let model = mac.model!; await model.sessionDidChangeAndRefresh()
        let bad = Task { await model.ingestCopiedCandidate(data: Data("not a photo".utf8)) }
        while !model.isBusy { await Task.yield() }; XCTAssertEqual(model.phase, .normalizing)
        await model.ingestCopiedCandidate(data: mac.candidate); await bad.value
        XCTAssertTrue(model.hasCandidate); XCTAssertNil(model.errorMessage); XCTAssertEqual(model.phase, .ready)
        let late = Task { await model.ingestCopiedCandidate(data: mac.candidate) }
        while !model.isBusy { await Task.yield() }; XCTAssertFalse(model.hasCandidate)
        model.cancelCandidate(); XCTAssertFalse(model.isBusy); await late.value
        XCTAssertFalse(model.hasCandidate); XCTAssertEqual(model.phase, .idle); XCTAssertNil(model.errorMessage)
    }

    @MainActor
    func testCancelDuringAnUploadStaysBusyUntilTheRequestEnds() async throws {
        let mac = try await PhotoMac(); let model = mac.model!
        await model.sessionDidChangeAndRefresh(); await model.ingestCopiedCandidate(data: mac.candidate)
        mac.reply = .loseBeforeSaving
        // Lost requests can't be held, so this one is held where it reads the Bot again.
        await holding(PhotoMac.botPath, { await model.useCandidate() }) {
            XCTAssertTrue(model.isBusy); XCTAssertEqual(model.phase, .uploading)
            model.cancelCandidate()
            XCTAssertTrue(model.isBusy, "Another photo waits for this request"); XCTAssertFalse(model.hasCandidate); XCTAssertNil(model.candidateImage)
        }
        XCTAssertFalse(model.isBusy); XCTAssertNil(model.errorMessage); XCTAssertEqual(mac.putKeys.count, 0, "Cancelled before it was sent"); XCTAssertEqual(mac.changes.count, 0)
        mac.reply = .accept; await model.ingestCopiedCandidate(data: mac.candidate); await model.useCandidate(); XCTAssertEqual(mac.changes.count, 1)
    }

    @MainActor
    func testRemovingAPhotoClearsACandidateAndAnUnansweredRemovalIsSentAgain() async throws {
        let mac = try await PhotoMac(current: .systemRed); let model = mac.model!; await model.sessionDidChangeAndRefresh()
        await model.ingestCopiedCandidate(data: mac.candidate); XCTAssertTrue(model.canRevert)
        mac.reply = .loseBeforeSaving; await model.revertToSemanticAvatar()
        XCTAssertFalse(model.isBusy); XCTAssertTrue(model.hasCandidate); XCTAssertNotNil(model.errorMessage); XCTAssertEqual(mac.deletes, 1); XCTAssertEqual(mac.shown, PhotoMac.revision("a"))
        mac.reply = .accept; await model.revertToSemanticAvatar()
        XCTAssertEqual(mac.deletes, 2); XCTAssertFalse(model.hasCandidate); XCTAssertNil(model.errorMessage); XCTAssertNil(mac.shown); XCTAssertNil(model.currentImage); XCTAssertEqual(mac.changes, [nil])
    }

    @MainActor
    func testClosingThePageDuringAnUploadDropsEverything() async throws {
        let mac = try await PhotoMac(); let model = mac.model!
        await model.sessionDidChangeAndRefresh(); await model.ingestCopiedCandidate(data: mac.candidate)
        await holding(PhotoMac.avatarPath, { await model.useCandidate() }) { model.clearForDismissal(); XCTAssertFalse(model.isBusy) }
        XCTAssertFalse(model.isBusy); XCTAssertFalse(model.hasCandidate); XCTAssertNil(model.authoritativeBot); XCTAssertNil(model.errorMessage); XCTAssertEqual(mac.changes.count, 0)
    }
    @MainActor
    func testAnUploadSettledByReadingTheBotForgetsAnEarlierRemoval() async throws {
        let mac = try await PhotoMac(current: .systemRed); let model = mac.model!; await model.sessionDidChangeAndRefresh()
        mac.reply = .loseBeforeSaving; await model.revertToSemanticAvatar(); XCTAssertEqual(mac.deletes, 1)
        await model.ingestCopiedCandidate(data: mac.candidate); mac.reply = .loseAfterSaving; await model.useCandidate(); XCTAssertEqual(mac.shown, PhotoMac.revision("b"))
        mac.reply = .accept; await model.revertToSemanticAvatar()
        XCTAssertNil(model.errorMessage, "This phone's own photo was called a change made on the computer"); XCTAssertEqual(mac.deletes, 2); XCTAssertNil(mac.shown)
    }
    @MainActor
    func testCancellingACandidateDuringAReloadLetsTheReloadFinish() async throws {
        let mac = try await PhotoMac(current: .systemRed); let model = mac.model!
        await model.sessionDidChangeAndRefresh(); await model.ingestCopiedCandidate(data: mac.candidate)
        try mac.show(.systemGreen, revision: "c")
        await holding(PhotoMac.avatarPath + "/" + PhotoMac.revision("c"), { await model.sessionDidChangeAndRefresh() }) { model.cancelCandidate() }
        XCTAssertNil(model.errorMessage, "Nothing failed"); XCTAssertEqual(mac.shown, PhotoMac.revision("c")); XCTAssertFalse(model.isBusy)
        await model.ingestCopiedCandidate(data: mac.candidate); XCTAssertTrue(model.canUseCandidate, "The next photo can't be used")
    }
    @MainActor
    func testCancelDuringAnUploadThatLandsStillShowsTheMacsPhoto() async throws {
        for reply in [PhotoMac.Reply.accept, .loseAfterSaving] {
            let mac = try await PhotoMac(current: .systemRed); let model = mac.model!
            await model.sessionDidChangeAndRefresh(); await model.ingestCopiedCandidate(data: mac.candidate); mac.reply = reply
            if reply == .accept {
                await holding(PhotoMac.avatarPath, { await model.useCandidate() }) { model.cancelCandidate(); XCTAssertFalse(model.hasCandidate); XCTAssertTrue(model.isBusy) }
            } else {
                await holding(PhotoMac.avatarPath + "/" + PhotoMac.revision("b"), { await model.useCandidate() }) { model.cancelCandidate() }
            }
            XCTAssertEqual(mac.shown, PhotoMac.revision("b"), "The Mac has the new photo and the phone still shows the old one")
            XCTAssertEqual(mac.changes, [PhotoMac.revision("b")]); XCTAssertFalse(model.hasCandidate); XCTAssertFalse(model.isBusy); XCTAssertNil(model.errorMessage)
        }
    }
    @MainActor
    func testCancellingACandidateDuringARemovalStillRemovesThePhoto() async throws {
        let mac = try await PhotoMac(current: .systemRed); let model = mac.model!
        await model.sessionDidChangeAndRefresh(); await model.ingestCopiedCandidate(data: mac.candidate)
        await holding(PhotoMac.avatarPath, { await model.revertToSemanticAvatar() }) { model.cancelCandidate() }
        XCTAssertEqual(mac.deletes, 1); XCTAssertNil(mac.shown, "The photo is gone from the Mac and still shown here"); XCTAssertEqual(mac.changes, [nil]); XCTAssertFalse(model.isBusy)
    }
    @MainActor
    func testALoadThatCannotStartDoesNotStayBusy() async throws {
        let mac = try await PhotoMac(current: .systemRed); let model = mac.model!; await model.sessionDidChangeAndRefresh()
        try mac.store.remove(XCTUnwrap(mac.store.activeInstallation).id)
        XCTAssertEqual(model.sessionIdentity.connection, "connected", "The connection hasn't caught up with the pairing that is gone")
        await model.sessionDidChangeAndRefresh()
        XCTAssertFalse(model.isBusy, "The photo menu is off and the page can't be swiped away"); XCTAssertEqual(model.phase, .failed); XCTAssertNotNil(model.errorMessage)
    }
    @MainActor
    func testALoadThatWorksTakesTheLastLoadsFailureAway() async throws {
        let mac = try await PhotoMac(current: .systemRed); let model = mac.model!
        mac.readFails = true; await model.sessionDidChangeAndRefresh(); XCTAssertNotNil(model.errorMessage)
        mac.readFails = false; await model.sessionDidChangeAndRefresh()
        XCTAssertEqual(mac.shown, PhotoMac.revision("a")); XCTAssertNil(model.errorMessage, "The photo loaded and the page still says it couldn't")
    }
    @MainActor
    func testAnUploadIsNotUndoneByAReadSentBeforeIt() async throws {
        let mac = try await PhotoMac(current: .systemRed); let model = mac.model!; await model.sessionDidChangeAndRefresh()
        await holding(PhotoMac.botPath, { await model.sessionDidChangeAndRefresh() }) {
            await model.ingestCopiedCandidate(data: mac.candidate); XCTAssertTrue(model.canUseCandidate); await model.useCandidate()
            XCTAssertEqual(mac.shown, PhotoMac.revision("b"))
        }
        XCTAssertEqual(mac.shown, PhotoMac.revision("b"), "The older answer brought the old photo back"); XCTAssertNil(model.errorMessage); XCTAssertEqual(mac.changes, [PhotoMac.revision("b")])
    }

    private static func fixtureURL() throws -> URL {
        try XCTUnwrap(
            Bundle(for: AidenBotGeneratedAvatarTests.self)
                .url(forResource: "contract", withExtension: "json")
        )
    }

    private static func fixtureObject() throws -> [String: Any] {
        return try XCTUnwrap(
            JSONSerialization.jsonObject(with: Data(contentsOf: fixtureURL())) as? [String: Any]
        )
    }

    private static func typedFixture() throws -> AidenRemoteContractFixture {
        try AidenRemoteJSONDecoder.decode(
            AidenRemoteContractFixture.self,
            from: Data(contentsOf: fixtureURL())
        )
    }

    private static func decodeDetail(_ object: [String: Any]) throws -> AidenBotDetail {
        try AidenRemoteJSONDecoder.decode(
            AidenBotDetail.self,
            from: JSONSerialization.data(withJSONObject: object, options: [.sortedKeys])
        )
    }

    private static func solidImageData(
        width: Int,
        height: Int,
        color: UIColor = .systemIndigo
    ) -> Data {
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

    private static func splitImageData(width: Int, height: Int) -> Data {
        let format = UIGraphicsImageRendererFormat()
        format.scale = 1
        return UIGraphicsImageRenderer(
            size: CGSize(width: width, height: height),
            format: format
        ).pngData { context in
            UIColor.systemRed.setFill()
            context.fill(CGRect(x: 0, y: 0, width: width / 2, height: height))
            UIColor.systemBlue.setFill()
            context.fill(CGRect(x: width / 2, y: 0, width: width / 2, height: height))
        }
    }

    private static func assetObject(revision: String, byteSize: Int) -> [String: Any] {
        [
            "assetRevision": revision,
            "mimeType": "image/png",
            "width": 512,
            "height": 512,
            "byteSize": byteSize,
        ]
    }

    private static func detailObject(
        base: [String: Any],
        asset: [String: Any]?
    ) throws -> [String: Any] {
        var result = base
        var avatar = try XCTUnwrap(result["avatar"] as? [String: Any])
        avatar["asset"] = asset
        if asset == nil { avatar.removeValue(forKey: "asset") }
        result["avatar"] = avatar
        return result
    }

    private static func mockSession() -> URLSession {
        let configuration = URLSessionConfiguration.ephemeral
        configuration.protocolClasses = [AidenAvatarURLProtocol.self]
        return URLSession(configuration: configuration)
    }

    private static func jsonResponse(
        _ request: URLRequest,
        status: Int,
        object: Any
    ) throws -> (HTTPURLResponse, Data) {
        let data = try JSONSerialization.data(withJSONObject: object, options: [.sortedKeys])
        let response = try XCTUnwrap(HTTPURLResponse(
            url: try XCTUnwrap(request.url),
            statusCode: status,
            httpVersion: "HTTP/1.1",
            headerFields: [
                "Content-Type": "application/json",
                "Aiden-Protocol-Version": "1",
            ]
        ))
        return (response, data)
    }

    private static func imageResponse(
        _ request: URLRequest,
        data: Data
    ) throws -> (HTTPURLResponse, Data) {
        let response = try XCTUnwrap(HTTPURLResponse(
            url: try XCTUnwrap(request.url),
            statusCode: 200,
            httpVersion: "HTTP/1.1",
            headerFields: [
                "Content-Type": "image/png",
                "Cache-Control": "no-store",
                "X-Content-Type-Options": "nosniff",
                "Aiden-Protocol-Version": "1",
            ]
        ))
        return (response, data)
    }

    private static func noisyPNGData(edge: Int) throws -> Data {
        var pixels = Data(count: edge * edge * 4)
        pixels.withUnsafeMutableBytes { rawBuffer in
            guard let bytes = rawBuffer.bindMemory(to: UInt8.self).baseAddress else { return }
            var value: UInt32 = 0xA1D3_5EED
            for index in 0..<(edge * edge * 4) {
                value = value &* 1_664_525 &+ 1_013_904_223
                bytes[index] = UInt8(truncatingIfNeeded: value >> 16)
            }
        }
        let provider = try XCTUnwrap(CGDataProvider(data: pixels as CFData))
        let image = try XCTUnwrap(CGImage(
            width: edge,
            height: edge,
            bitsPerComponent: 8,
            bitsPerPixel: 32,
            bytesPerRow: edge * 4,
            space: CGColorSpace(name: CGColorSpace.sRGB)!,
            bitmapInfo: CGBitmapInfo(rawValue: CGImageAlphaInfo.premultipliedLast.rawValue),
            provider: provider,
            decode: nil,
            shouldInterpolate: false,
            intent: .defaultIntent
        ))
        let output = NSMutableData()
        let destination = try XCTUnwrap(
            CGImageDestinationCreateWithData(output, "public.png" as CFString, 1, nil)
        )
        CGImageDestinationAddImage(destination, image, nil)
        XCTAssertTrue(CGImageDestinationFinalize(destination))
        return output as Data
    }
}

final class AidenBotGeneratedAvatarMachineTests: XCTestCase {
    private typealias Machine = AidenBotGeneratedAvatarMachine
    private let image = UIImage()
    private let context = AidenRemoteRequestContext(instanceId: "mac", deviceId: "phone", generation: 1)

    override func setUp() {
        super.setUp()
        _ = AidenMachineTrace.take(from: Machine.self)
    }

    private func upload(_ revision: String) -> AidenBotGeneratedAvatarUploadAttempt {
        .init(context: context, botID: "b", expectedRevision: revision, candidateDigest: SHA256.hash(data: Data()), idempotencyKey: UUID(uuidString: "11111111-1111-4111-8111-111111111111")!)
    }

    private func removal(_ revision: String) -> AidenBotGeneratedAvatarDeleteAttempt {
        .init(context: context, botID: "b", expectedRevision: revision)
    }

    private func machine(after events: Machine.Event...) -> Machine {
        var machine = Machine()
        events.forEach { machine.handle($0) }
        return machine
    }

    private var withCandidate: [Machine.Event] { [.picked, .prepared(1, Data(), image)] }

    private func machineWithCandidate(after events: Machine.Event...) -> Machine {
        var machine = Machine()
        (withCandidate + events).forEach { machine.handle($0) }
        return machine
    }

    /// Every load, pick and change state, and the ones that overlap.
    private var states: [(name: String, machine: Machine)] {
        [
            ("idle", machine()),
            ("loading", machine(after: .loadBegan)),
            ("loading behind", machine(after: .loadBegan, .connectionLost)),
            ("loading after Cancel", machine(after: .loadBegan, .cancelled)),
            ("load failed", machine(after: .loadBegan, .loadFailed(1, "m"))),
            ("preparing", machine(after: .picked)),
            ("unusable", machine(after: .picked, .prepareFailed(1, "m"))),
            ("ready", machineWithCandidate(after: .connectionLost)),
            ("ready and loading", machineWithCandidate(after: .loadBegan)),
            ("ready and load failed", machineWithCandidate(after: .loadBegan, .loadFailed(2, "m"))),
            ("uploading", machineWithCandidate(after: .uploadBegan)),
            ("upload sent", machineWithCandidate(after: .uploadBegan, .uploadSent(2, upload("r")))),
            ("upload cancelled", machineWithCandidate(after: .uploadBegan, .uploadSent(2, upload("r")), .cancelled)),
            ("upload unanswered", machineWithCandidate(after: .uploadBegan, .uploadSent(2, upload("r")), .changeEnded(2))),
            ("removing", machine(after: .removalBegan)),
            ("removal sent", machine(after: .removalBegan, .removalSent(1, removal("r")))),
            ("removal unanswered", machine(after: .removalBegan, .removalSent(1, removal("r")), .changeEnded(1))),
        ]
    }

    func testAnythingFromAnotherReadPickOrChangeChangesNothingInAnyState() {
        let stale: [Machine.Event] = [
            .loadFailed(99, "x"), .loadEnded(99), .prepared(99, Data(), image), .prepareFailed(99, "x"), .prepareCancelled(99),
            .notSent(99, "x"), .changeEnded(99), .candidateOutdated(99, "x"), .uploadSent(99, upload("x")), .removalSent(99, removal("x")),
            .uploadLanded(upload("x")), .uploadUnconfirmed(upload("x"), "x"), .uploadSuperseded(upload("x"), "x"), .uploadRefused(upload("x")),
            .removed(99, removal("r")), .removalUnconfirmed(99, removal("r"), "x"), .removalSuperseded(99, removal("r"), "x"), .removalRefused(removal("x")),
        ]
        for (name, start) in states {
            for event in stale {
                var machine = start
                machine.handle(event)
                XCTAssertEqual(machine, start, "\(event) in \(name)")
            }
        }
        XCTAssertEqual(AidenMachineTrace.take(from: Machine.self), [])
    }

    func testOneChangeAtATimeAndOnlyACandidateIsUploaded() {
        for (name, start) in states {
            for (event, value) in [("loadBegan", Machine.Event.loadBegan), ("uploadBegan", .uploadBegan), ("removalBegan", .removalBegan)] {
                var machine = start
                machine.handle(value)
                if start.change == .none, event != "uploadBegan" || start.candidate != nil {
                    XCTAssertNotEqual(machine, start, "\(event) in \(name)"); XCTAssertTrue(machine.isBusy)
                    XCTAssertEqual(AidenMachineTrace.take(from: Machine.self), [], name)
                } else {
                    XCTAssertEqual(machine, start, "\(event) in \(name)")
                    XCTAssertEqual(AidenMachineTrace.take(from: Machine.self).map(\.event), [event], name)
                }
            }
        }
    }

    func testAnAttemptForTheOtherKindOfChangeIsRefused() {
        var uploading = machineWithCandidate(after: .uploadBegan); let before = uploading
        uploading.handle(.removalSent(2, removal("r"))); XCTAssertEqual(uploading, before)
        var removing = self.machine(after: .removalBegan); let start = removing
        removing.handle(.uploadSent(1, upload("r"))); XCTAssertEqual(removing, start)
        XCTAssertEqual(AidenMachineTrace.take(from: Machine.self).map(\.event), ["removalSent", "uploadSent"])
    }

    func testResetAndCancelLeaveNoCandidateAndNoNoticeInAnyState() {
        for (name, start) in states {
            var cancelled = start; cancelled.handle(.cancelled)
            XCTAssertNil(cancelled.candidate, name); XCTAssertNil(cancelled.notice, name); XCTAssertEqual(cancelled.unansweredUpload, name.hasPrefix("upload") && start.change != .none ? start.unansweredUpload : nil, name)
            XCTAssertEqual(cancelled.unansweredRemoval, start.unansweredRemoval, name); XCTAssertEqual(cancelled.isBusy, start.change != .none, name)
            var reset = start; reset.handle(.reset)
            XCTAssertEqual(reset.phase, .idle, name); XCTAssertNil(reset.candidate); XCTAssertNil(reset.notice); XCTAssertNil(reset.unansweredUpload); XCTAssertNil(reset.unansweredRemoval)
            let held = [start.readToken, start.changeToken, start.preparingToken].compactMap { $0 }
            reset.handle(.picked); XCTAssertFalse(held.contains(reset.preparingToken ?? 0), "\(name): a token is never used twice")
        }
        XCTAssertEqual(AidenMachineTrace.take(from: Machine.self), [])
    }

    func testAPickDoesNotDropAReadButAChangeDoes() {
        for event in [Machine.Event.picked, .cancelled] {
            var machine = machineWithCandidate(after: .loadBegan, event)
            XCTAssertEqual(machine.readToken, 2); XCTAssertEqual(machine.load, .reading(2, .behind))
            machine.handle(.loadEnded(2)); XCTAssertEqual(machine.load, .idle)
        }
        for event in [Machine.Event.uploadBegan, .removalBegan] {
            var machine = machineWithCandidate(after: .loadBegan, .connectionLost, event); XCTAssertNil(machine.readToken)
            let started = machine; machine.handle(.loadFailed(2, "m")); XCTAssertEqual(machine, started)
        }
    }

    func testACandidateStaysThroughAReadHoweverItEnds() {
        for end in [Machine.Event.loadEnded(2), .loadFailed(2, "m")] {
            var machine = machineWithCandidate(after: .loadBegan); XCTAssertEqual(machine.phase, .loading)
            machine.handle(end); XCTAssertNotNil(machine.candidate); XCTAssertFalse(machine.isBusy)
        }
    }

    func testALoadClearsOnlyAnEarlierLoadsFailure() {
        var failed = machine(after: .loadBegan, .loadFailed(1, "m"), .loadBegan); XCTAssertNil(failed.notice)
        failed.handle(.loadFailed(2, "n")); XCTAssertEqual(failed.notice, "n")
        XCTAssertEqual(machine(after: .picked, .prepareFailed(1, "m"), .loadBegan).notice, "m")
    }

    func testARetryOfAnUnansweredUploadEndsTheWayTheMacSays() {
        let sent = upload("r"); let start = machineWithCandidate(after: .uploadBegan, .uploadSent(2, sent), .uploadUnconfirmed(sent, "m"), .changeEnded(2))
        XCTAssertEqual(start.unansweredUpload, sent); XCTAssertEqual(start.phase, .ready); XCTAssertEqual(start.notice, "m")
        var landed = start; landed.handle(.uploadLanded(sent)); XCTAssertNil(landed.candidate); XCTAssertNil(landed.unansweredUpload); XCTAssertNil(landed.notice); XCTAssertEqual(landed.phase, .idle)
        var superseded = start; superseded.handle(.uploadSuperseded(sent, "n")); XCTAssertNil(superseded.candidate); XCTAssertNil(superseded.unansweredUpload); XCTAssertEqual(superseded.notice, "n")
        var refused = start; refused.handle(.uploadRefused(sent)); XCTAssertNotNil(refused.candidate); XCTAssertNil(refused.unansweredUpload)
        var repicked = start; repicked.handle(.picked); XCTAssertNil(repicked.unansweredUpload, "Another photo is another request")
    }

    func testACancelledUploadStillTellsWhatTheMacDidAndNothingElse() {
        let sent = upload("r")
        for event in [Machine.Event.cancelled, .picked] {
            let start = machineWithCandidate(after: .uploadBegan, .uploadSent(2, sent), event)
            XCTAssertEqual(start.unansweredUpload, sent); XCTAssertFalse(start.takesChange(2)); XCTAssertTrue(start.isBusy)
            for outcome in [Machine.Event.uploadLanded(sent), .uploadSuperseded(sent, "n"), .uploadUnconfirmed(sent, "n"), .uploadRefused(sent)] {
                var machine = start; machine.handle(outcome); machine.handle(.changeEnded(2))
                XCTAssertEqual(machine.pick, start.pick, "Whatever was picked since stays"); XCTAssertNil(machine.notice); XCTAssertNil(machine.unansweredUpload); XCTAssertEqual(machine.change, .none)
            }
        }
        var unsent = machineWithCandidate(after: .uploadBegan, .cancelled); let cancelled = unsent
        unsent.handle(.uploadSent(2, sent)); unsent.handle(.notSent(2, "n")); XCTAssertEqual(unsent, cancelled)
    }

    func testCancellingACandidateLeavesARemovalGoing() {
        let sent = removal("r")
        var machine = machineWithCandidate(after: .removalBegan, .cancelled); XCTAssertTrue(machine.takesChange(2))
        machine.handle(.removalSent(2, sent)); machine.handle(.picked); let picked = machine.pick
        machine.handle(.removed(2, sent)); XCTAssertNil(machine.unansweredRemoval); XCTAssertEqual(machine.pick, picked)
    }

    func testARemovalKeepsItsAttemptUntilTheMacAnswers() {
        let sent = removal("r"); var machine = machineWithCandidate(after: .removalBegan, .removalSent(2, sent))
        XCTAssertEqual(machine.phase, .reverting)
        machine.handle(.removalUnconfirmed(2, sent, "m")); XCTAssertEqual(machine.unansweredRemoval, sent); XCTAssertEqual(machine.notice, "m"); XCTAssertNotNil(machine.candidate)
        var superseded = machine; superseded.handle(.removalSuperseded(2, sent, "n")); XCTAssertNil(superseded.unansweredRemoval); XCTAssertNotNil(superseded.candidate)
        machine.handle(.removed(2, sent)); XCTAssertNil(machine.unansweredRemoval); XCTAssertNil(machine.candidate); XCTAssertNil(machine.notice)
        machine.handle(.changeEnded(2)); XCTAssertEqual(machine.phase, .idle)
    }
}

private final class AidenAvatarURLProtocol: URLProtocol, @unchecked Sendable {
    static var handler: ((URLRequest) throws -> (HTTPURLResponse, Data))?
    private static let lock = NSLock()
    private static var deferredPath: String?
    private static var deferredResponse: (AidenAvatarURLProtocol, HTTPURLResponse, Data)?
    private static var onDeferred: (() -> Void)?

    static func reset() {
        lock.lock()
        handler = nil
        deferredPath = nil
        deferredResponse = nil
        onDeferred = nil
        lock.unlock()
    }

    static func deferNextResponse(path: String, onDeferred: @escaping () -> Void) {
        lock.lock()
        deferredPath = path
        self.onDeferred = onDeferred
        lock.unlock()
    }

    static func completeDeferredResponse() {
        lock.lock()
        let deferred = deferredResponse
        deferredResponse = nil
        lock.unlock()
        if let deferred {
            deferred.0.deliver(response: deferred.1, data: deferred.2)
        }
    }

    override class func canInit(with request: URLRequest) -> Bool { true }
    override class func canonicalRequest(for request: URLRequest) -> URLRequest { request }

    override func startLoading() {
        do {
            guard let handler = Self.handler else { throw URLError(.badServerResponse) }
            let (response, data) = try handler(request)
            Self.lock.lock()
            if Self.deferredPath == request.url?.path, Self.deferredResponse == nil {
                Self.deferredPath = nil
                Self.deferredResponse = (self, response, data)
                let callback = Self.onDeferred
                Self.onDeferred = nil
                Self.lock.unlock()
                callback?()
                return
            }
            Self.lock.unlock()
            deliver(response: response, data: data)
        } catch {
            client?.urlProtocol(self, didFailWithError: error)
        }
    }

    override func stopLoading() { }

    private func deliver(response: HTTPURLResponse, data: Data) {
        client?.urlProtocol(self, didReceive: response, cacheStoragePolicy: .notAllowed)
        client?.urlProtocol(self, didLoad: data)
        client?.urlProtocolDidFinishLoading(self)
    }
}

private final class AidenAvatarMemoryKeychain: KeychainStoring {
    private var values: [String: String] = [:]

    func save(_ value: String, forKey key: KeychainStore.Key) throws {
        values[key.rawValue] = value
    }

    func load(_ key: KeychainStore.Key) throws -> String? { values[key.rawValue] }

    func delete(_ key: KeychainStore.Key) throws { values[key.rawValue] = nil }

    func save(_ value: String, forKey key: KeychainStore.Key, scope: String) throws {
        values[KeychainStore.scopedKey(key, scope: scope)] = value
    }

    func load(_ key: KeychainStore.Key, scope: String) throws -> String? {
        values[KeychainStore.scopedKey(key, scope: scope)]
    }

    func delete(_ key: KeychainStore.Key, scope: String) throws {
        values[KeychainStore.scopedKey(key, scope: scope)] = nil
    }
}
