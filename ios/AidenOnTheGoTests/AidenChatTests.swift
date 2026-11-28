import ActivityKit
import AVFoundation
import Foundation
import MarkdownUI
import Photos
import SwiftUI
import UIKit
import UserNotifications
import Synchronization
import XCTest
@testable import AidenOnTheGo

final class AidenChatTests: XCTestCase {
    /// Per-test stores for models that do not bring their own, so one test's
    /// cached transcript, active stream, draft or model choice for the shared
    /// fixture chat never reaches the next test.
    private var storageRoot: URL!
    private var preferenceSuite: String!
    private var testCache: AidenChatCache!
    private var testDraftStore: AidenChatDraftStore!
    private var testModelPreferences: AidenModelPreferenceStore!

    override func setUp() {
        super.setUp()
        AidenChatProgressLifecycleURLProtocol.beginTestEpoch()
        // A test that ended early can leave an armed hold, override, or open
        // event stream behind; the next test starts without them.
        AidenChatProgressLifecycleURLProtocol.reset()
        storageRoot = FileManager.default.temporaryDirectory.appending(path: "aiden-chat-tests-\(UUID())")
        preferenceSuite = "AidenChatTests.\(UUID().uuidString)"
        testCache = AidenChatCache(root: storageRoot.appending(path: "cache"))
        testDraftStore = AidenChatDraftStore(root: storageRoot.appending(path: "drafts"))
        testModelPreferences = AidenModelPreferenceStore(defaults: UserDefaults(suiteName: preferenceSuite)!)
    }

    override func tearDown() {
        try? FileManager.default.removeItem(at: storageRoot)
        UserDefaults(suiteName: preferenceSuite)?.removePersistentDomain(forName: preferenceSuite)
        super.tearDown()
    }

    /// Contract revision 60: a user message Aiden Live sent on the Mac reads as
    /// "By voice"; the key on an assistant message, or a value this version does
    /// not know, is ignored without rejecting the message.
    func testVoiceInputMarksOnlyUserMessagesAidenLiveSent() throws {
        let fixtureURL = try XCTUnwrap(Bundle(for: Self.self).url(forResource: "contract", withExtension: "json"))
        let root = try XCTUnwrap(
            try JSONSerialization.jsonObject(with: Data(contentsOf: fixtureURL)) as? [String: Any]
        )
        let voiceInput = try XCTUnwrap(root["voiceInput"] as? [String: Any])
        let chatData = try JSONSerialization.data(withJSONObject: try XCTUnwrap(voiceInput["chat"]))
        let chat = try AidenRemoteJSONDecoder.decode(AidenChat.self, from: chatData)
        let expected = try XCTUnwrap(voiceInput["voiceMessageIds"] as? [String])

        XCTAssertEqual(chat.messages.count, 3)
        XCTAssertEqual(chat.messages.filter(\.isByVoice).map(\.id), expected)
        XCTAssertNil(chat.messages[1].inputSource, "an assistant message never reads as By voice")
        XCTAssertNil(chat.messages[2].inputSource, "an unknown value is dropped")

        let typed = AidenChatMessage(id: "typed", role: .user, text: "Hi", createdAt: Date())
        XCTAssertFalse(typed.isByVoice)
        XCTAssertEqual(AidenChatMessage.voiceInputLabel, "By voice")
    }

    @MainActor
    func testRestoredRunInputRetryKeepsOriginalStreamAndLaterDraft() async throws {
        let root = FileManager.default.temporaryDirectory.appending(path: UUID().uuidString)
        defer { try? FileManager.default.removeItem(at: root); AidenChatProgressLifecycleURLProtocol.reset() }
        let drafts = AidenChatDraftStore(root: root.appending(path: "drafts"))
        let session = await drafts.beginSession(instanceId: "instance-progress-lifecycle", chatId: "chat-progress-lifecycle")
        let key = UUID()
        try await drafts.savePendingSend(.init(deviceId: "device-progress-lifecycle", request: AidenTurnStart(text: "Original guidance"), key: key,
            createdAt: Date(), attachments: [], streamId: "stream-original", inputMode: .queue), session: session)
        let model = try await makeProgressLifecycleModel(mode: .denied, cache: AidenChatCache(root: root.appending(path: "cache")), draftStore: drafts)
        let fixture = AidenStreamRecoveryFixture(chat: model.chat)
        let submitted = expectation(description: "Original stream receives retry")
        AidenChatProgressLifecycleURLProtocol.setResponseOverride { request in
            if request.httpMethod == "POST" {
                XCTAssertEqual(request.url?.path, "/api/aiden/v1/streams/stream-original/inputs")
                XCTAssertEqual(request.value(forHTTPHeaderField: "Idempotency-Key"), key.uuidString.lowercased())
                submitted.fulfill()
                return (200, "application/json", Data(#"{"streamId":"stream-original","chatId":"chat-progress-lifecycle","turnId":"turn-original","mode":"queue","status":"rejected","reason":"run_not_active","committed":false}"#.utf8))
            }
            return fixture.response(request)
        }
        await model.load(observeProgress: false)
        model.draft = "Later draft"
        XCTAssertFalse(model.canSend)
        XCTAssertTrue(model.canRetrySend)
        await model.send(retry: true)
        await fulfillment(of: [submitted], timeout: 1)
        XCTAssertEqual(model.draft, "Later draft")
        XCTAssertNil(model.pendingSend)
        let next = await drafts.beginSession(instanceId: "instance-progress-lifecycle", chatId: model.chat.id)
        let saved = try await drafts.loadPendingSend(session: next, deviceId: "device-progress-lifecycle")
        XCTAssertNil(saved)
    }

    @MainActor
    func testHeldReceiptsSettleOriginalAttemptAfterInstallationSwitchWithoutClearingAnotherRequest() async throws {
        for input in [false, true] {
            for replacement in [false, true] {
                let root = FileManager.default.temporaryDirectory.appending(path: UUID().uuidString)
                defer { try? FileManager.default.removeItem(at: root); AidenChatProgressLifecycleURLProtocol.reset() }
                let drafts = AidenChatDraftStore(root: root.appending(path: "drafts"))
                var coordinator: AidenRemoteCoordinator!
                let model = try await makeProgressLifecycleModel(mode: .denied, cache: AidenChatCache(root: root.appending(path: "cache")), draftStore: drafts, onCoordinator: { coordinator = $0 })
                let originalContext = try coordinator.requestContext()
                let session = await drafts.beginSession(instanceId: originalContext.instanceId, chatId: model.chat.id)
                if input {
                    try await drafts.savePendingSend(.init(deviceId: originalContext.deviceId, request: AidenTurnStart(text: "Original"), key: UUID(), createdAt: Date(), attachments: [], streamId: "stream-original", inputMode: .queue), session: session)
                }
                let fixture = AidenStreamRecoveryFixture(chat: model.chat)
                AidenChatProgressLifecycleURLProtocol.setResponseOverride { request in
                    if request.httpMethod == "POST" {
                        if input { return (200, "application/json", Data(#"{"streamId":"stream-original","chatId":"chat-progress-lifecycle","turnId":"turn-original","mode":"queue","status":"rejected","reason":"run_not_active","committed":false}"#.utf8)) }
                        return (202, "application/json", Data(#"{"turnId":"turn-recovery","streamId":"stream-recovery","status":"queued","message":{"id":"accepted-message","role":"user","text":"Original","createdAt":"2026-09-22T00:00:00Z"}}"#.utf8))
                    }
                    return fixture.response(request)
                }
                await model.load(observeProgress: false)
                model.draft = "Original"
                let arrived = expectation(description: "Receipt held")
                AidenChatProgressLifecycleURLProtocol.holdNextRequest(endingIn: input ? "/inputs" : "/turns", onRequest: { arrived.fulfill() })
                let sending = Task { await model.send(retry: input) }
                await fulfillment(of: [arrived], timeout: 3)
                let next = await drafts.beginSession(instanceId: originalContext.instanceId, chatId: model.chat.id)
                let other = AidenChatDraftStore.PendingSend(deviceId: originalContext.deviceId, request: AidenTurnStart(text: "Other request"), key: UUID(), createdAt: Date(), attachments: [])
                if replacement { try await drafts.savePendingSend(nil, session: next); try await drafts.savePendingSend(other, session: next) }
                _ = try coordinator.installationStore.savePairing(.init(protocolVersion: 1, instanceId: "other-instance", deviceId: "other-device", credential: "other", capabilities: [.serverRead], endpoint: URL(string: "https://other.test/api/aiden/v1")!, serverSpkiSha256: "sha256/AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA="), trust: .init(mode: .system), name: "Other desktop")
                XCTAssertFalse(coordinator.isCurrent(originalContext))
                XCTAssertTrue(coordinator.isRetained(originalContext))
                AidenChatProgressLifecycleURLProtocol.releaseHeldRequest()
                await sending.value
                let reopened = AidenChatDraftStore(root: root.appending(path: "drafts"))
                let reopenedSession = await reopened.beginSession(instanceId: originalContext.instanceId, chatId: model.chat.id)
                let pending = try await reopened.loadPendingSend(session: reopenedSession, deviceId: originalContext.deviceId)
                XCTAssertEqual(pending?.key, replacement ? other.key : nil)
            }
        }
    }

    func testCorruptPendingSendFailsClosedUntilExplicitRemoval() async throws {
        let root = FileManager.default.temporaryDirectory.appending(path: UUID().uuidString)
        defer { try? FileManager.default.removeItem(at: root) }
        let store = AidenChatDraftStore(root: root)
        let session = await store.beginSession(instanceId: "mac", chatId: "chat")
        let pending = AidenChatDraftStore.PendingSend(deviceId: "device", request: AidenTurnStart(text: "Once"), key: UUID(), createdAt: Date(), attachments: [])
        try await store.savePendingSend(pending, session: session)
        let files = FileManager.default.enumerator(at: root, includingPropertiesForKeys: nil)!
        let url = try XCTUnwrap(files.allObjects.compactMap { $0 as? URL }.first { $0.lastPathComponent.hasSuffix(".attempt.json") })
        try Data("broken".utf8).write(to: url)
        do { _ = try await store.loadPendingSend(session: session, deviceId: "device"); XCTFail("Corruption must not look like no pending send") } catch { }
        try await store.savePendingSend(nil, session: session)
        let cleared = try await store.loadPendingSend(session: session, deviceId: "device")
        XCTAssertNil(cleared)
    }

    @MainActor
    func testAmbiguousSendReopensWithOriginalKeyAndPreservesNewerDraft() async throws {
        let root = FileManager.default.temporaryDirectory.appending(path: UUID().uuidString)
        defer { try? FileManager.default.removeItem(at: root); AidenChatProgressLifecycleURLProtocol.reset() }
        let drafts = AidenChatDraftStore(root: root.appending(path: "drafts"))
        let cache = AidenChatCache(root: root.appending(path: "cache"))
        var coordinator: AidenRemoteCoordinator!
        let model = try await makeProgressLifecycleModel(mode: .denied, cache: cache, draftStore: drafts, onCoordinator: { coordinator = $0 })
        let fixture = AidenStreamRecoveryFixture(chat: model.chat)
        final class Requests: @unchecked Sendable {
            let lock = NSLock()
            var values: [(String?, Data?)] = []
            func record(_ request: URLRequest) {
                var body = request.httpBody
                if body == nil, let stream = request.httpBodyStream {
                    stream.open(); defer { stream.close() }
                    var bytes = [UInt8](repeating: 0, count: 4096)
                    var data = Data()
                    while stream.hasBytesAvailable {
                        let count = stream.read(&bytes, maxLength: bytes.count)
                        if count <= 0 { break }
                        data.append(contentsOf: bytes.prefix(count))
                    }
                    body = data
                }
                lock.withLock { values.append((request.value(forHTTPHeaderField: "Idempotency-Key"), body)) }
            }
        }
        let requests = Requests()
        AidenChatProgressLifecycleURLProtocol.setResponseOverride { request in
            if request.httpMethod == "POST", request.url?.path.hasSuffix("/turns") == true {
                requests.record(request)
                return (503, "application/json", Data(#"{"error":{"code":"internal_error","message":"Try again","requestId":"send-unknown","retryable":true}}"#.utf8))
            }
            return fixture.response(request)
        }
        await model.load(observeProgress: false)
        model.draft = "Run once"
        XCTAssertTrue(model.canSend)
        await model.send()
        XCTAssertNotNil(model.pendingSend)
        XCTAssertFalse(model.canSend)
        let restored = AidenChatViewModel(coordinator: coordinator, chat: model.chat, owner: model.owner, cache: cache,
            draftStore: AidenChatDraftStore(root: root.appending(path: "drafts")), onChatUpdated: { _ in })
        await restored.load(observeProgress: false)
        restored.draft = "Later edit"
        await restored.send()
        XCTAssertEqual(requests.values.count, 1, "An unresolved attempt blocks a fresh send")
        await restored.send(retry: true)
        XCTAssertEqual(requests.values.count, 2)
        XCTAssertEqual(requests.values[0].0, requests.values[1].0)
        XCTAssertNotNil(requests.values[0].1)
        XCTAssertEqual(
            try JSONDecoder().decode(AidenTurnStart.self, from: XCTUnwrap(requests.values[0].1)),
            try JSONDecoder().decode(AidenTurnStart.self, from: XCTUnwrap(requests.values[1].1))
        )
        XCTAssertTrue(restored.draft.contains("Later edit"))
    }

    @MainActor
    func testBusyMacSendIsResentAfterTheServerDelayUnderAFreshKey() async throws {
        let root = FileManager.default.temporaryDirectory.appending(path: UUID().uuidString)
        defer { try? FileManager.default.removeItem(at: root); AidenChatProgressLifecycleURLProtocol.reset() }
        let model = try await makeProgressLifecycleModel(
            mode: .denied,
            cache: AidenChatCache(root: root.appending(path: "cache")),
            draftStore: AidenChatDraftStore(root: root.appending(path: "drafts"))
        )
        let fixture = AidenStreamRecoveryFixture(chat: model.chat)
        let turns = AidenRecordedTurnStarts()
        AidenChatProgressLifecycleURLProtocol.setResponseOverride { request in
            if request.httpMethod == "POST", request.url?.path.hasSuffix("/turns") == true {
                if turns.record(request) == 1 {
                    return (429, "application/json", Data(#"{"error":{"code":"rate_limited","message":"A turn is already starting","requestId":"busy","retryable":true,"details":{"retryAfterSeconds":4}}}"#.utf8))
                }
                return (202, "application/json", Data(#"{"turnId":"turn-recovery","streamId":"stream-recovery","status":"queued","message":{"id":"accepted-message","role":"user","text":"Hello","createdAt":"2026-09-22T00:00:00Z"}}"#.utf8))
            }
            return fixture.response(request)
        }
        let sleeper = AidenGatedSleep()
        model.rateLimitedSendRetrySleep = { try await sleeper.sleep($0) }
        await model.load(observeProgress: false)
        model.draft = "Hello"
        await model.send()

        // Busy is not a failure: no error, the request is kept, and its resend
        // waits the server's delay.
        XCTAssertNil(model.presentedError)
        XCTAssertNotNil(model.pendingSend)
        XCTAssertTrue(model.isWaitingToRetryRateLimitedSend)
        XCTAssertFalse(model.canSend, "The kept request blocks a second, different send")
        try await waitUntil { sleeper.requested == [.seconds(4)] }
        XCTAssertEqual(turns.count, 1)

        sleeper.release()
        try await waitUntil { turns.count == 2 && model.pendingSend == nil && !model.isStarting }
        XCTAssertNil(model.presentedError)
        XCTAssertFalse(model.isWaitingToRetryRateLimitedSend)
        XCTAssertTrue(model.chat.messages.contains { $0.id == "accepted-message" })
        let sent = turns.values
        XCTAssertNotEqual(sent[0].key, sent[1].key, "The Mac refuses a replay of a key it rejected, so the resend uses a new one")
        XCTAssertEqual(
            try JSONDecoder().decode(AidenTurnStart.self, from: XCTUnwrap(sent[0].body)),
            try JSONDecoder().decode(AidenTurnStart.self, from: XCTUnwrap(sent[1].body))
        )
        model.stopProgressObservation()
    }

    @MainActor
    func testBusyMacResendNeverCrossesToAReplacementPairingOfTheSameMac() async throws {
        let root = FileManager.default.temporaryDirectory.appending(path: UUID().uuidString)
        defer { try? FileManager.default.removeItem(at: root); AidenChatProgressLifecycleURLProtocol.reset() }
        var coordinator: AidenRemoteCoordinator!
        let model = try await makeProgressLifecycleModel(
            mode: .denied,
            cache: AidenChatCache(root: root.appending(path: "cache")),
            draftStore: AidenChatDraftStore(root: root.appending(path: "drafts")),
            onCoordinator: { coordinator = $0 }
        )
        let fixture = AidenStreamRecoveryFixture(chat: model.chat)
        let turns = AidenRecordedTurnStarts()
        let credentials = AidenRecordedAuthorizations()
        AidenChatProgressLifecycleURLProtocol.setResponseOverride { request in
            if request.httpMethod == "POST", request.url?.path.hasSuffix("/turns") == true {
                credentials.record(request.value(forHTTPHeaderField: "Authorization"))
                if turns.record(request) == 1 {
                    return (429, "application/json", Data(#"{"error":{"code":"rate_limited","message":"A turn is already starting","requestId":"busy","retryable":true,"details":{"retryAfterSeconds":4}}}"#.utf8))
                }
                return (202, "application/json", Data(#"{"turnId":"turn-recovery","streamId":"stream-recovery","status":"queued","message":{"id":"accepted-message","role":"user","text":"Hello","createdAt":"2026-09-22T00:00:00Z"}}"#.utf8))
            }
            return fixture.response(request)
        }
        let sleeper = AidenGatedSleep()
        model.rateLimitedSendRetrySleep = { try await sleeper.sleep($0) }
        await model.load(observeProgress: false)
        model.draft = "Hello"
        await model.send()
        try await waitUntil { sleeper.requested == [.seconds(4)] }
        XCTAssertTrue(model.isWaitingToRetryRateLimitedSend)

        // An earlier retained-data write holds the installation data gate, so
        // the re-pair below publishes its new device but cannot purge the old
        // pairing's saved send yet.
        let originalContext = try coordinator.requestContext()
        let (gateEntered, enteredSignal) = AsyncStream<Void>.makeStream()
        let (gateRelease, releaseSignal) = AsyncStream<Void>.makeStream()
        let heldGate = Task { @MainActor in
            await coordinator.withRetainedInstallationData(for: originalContext) {
                enteredSignal.yield()
                for await _ in gateRelease { break }
            }
        }
        for await _ in gateEntered { break }
        let endpoint = URL(string: "https://aiden.test/api/aiden/v1")!
        let repair = Task { @MainActor in
            try await coordinator.activatePairing(
                payload: AidenRemotePairing.PairingPayload(
                    bootstrap: AidenRemotePairing.PairingBootstrap(
                        protocolVersion: 1,
                        instanceId: "instance-progress-lifecycle",
                        endpoint: endpoint,
                        serverSpkiSha256: "sha256/AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA=",
                        secret: String(repeating: "B", count: 43),
                        expiresAt: Date().addingTimeInterval(120)
                    ),
                    trust: AidenRemoteContractFixture.PairingTrust(mode: .system)
                ),
                exchange: AidenRemoteContractFixture.PairingExchange(
                    protocolVersion: 1,
                    instanceId: "instance-progress-lifecycle",
                    deviceId: "device-replacement",
                    credential: "credential-replacement",
                    capabilities: [.serverRead, .workspaceRead, .chatRead, .chatWrite, .tasksRead, .agentsRead, .approvalRespond],
                    endpoint: endpoint,
                    serverSpkiSha256: "sha256/AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA="
                )
            )
        }
        try await waitUntil { coordinator.installationStore.activeInstallation?.deviceId == "device-replacement" }
        XCTAssertEqual(coordinator.defaultInstanceId, "instance-progress-lifecycle", "The same Mac stays active")

        // The server's delay passes while the old pairing's data is still on disk.
        sleeper.release()
        try await waitUntil { !model.isWaitingToRetryRateLimitedSend && !model.isStarting }
        try await Task.sleep(for: .milliseconds(100))
        XCTAssertEqual(turns.count, 1, "The resend of a message made under the old pairing is never sent with the new one")
        XCTAssertFalse(credentials.values.contains { $0?.contains("credential-replacement") == true })

        releaseSignal.yield()
        _ = await heldGate.value
        try await repair.value
        XCTAssertEqual(turns.count, 1)
        model.stopProgressObservation()
    }

    @MainActor
    func testBusyMacResendsStopAfterTheirLimitAndLeaveRetryToThePerson() async throws {
        let root = FileManager.default.temporaryDirectory.appending(path: UUID().uuidString)
        defer { try? FileManager.default.removeItem(at: root); AidenChatProgressLifecycleURLProtocol.reset() }
        let model = try await makeProgressLifecycleModel(
            mode: .denied,
            cache: AidenChatCache(root: root.appending(path: "cache")),
            draftStore: AidenChatDraftStore(root: root.appending(path: "drafts"))
        )
        let fixture = AidenStreamRecoveryFixture(chat: model.chat)
        let turns = AidenRecordedTurnStarts()
        let automaticSends = 1 + AidenChatViewModel.maxRateLimitedSendRetries
        AidenChatProgressLifecycleURLProtocol.setResponseOverride { request in
            if request.httpMethod == "POST", request.url?.path.hasSuffix("/turns") == true {
                let n = turns.record(request)
                if n <= automaticSends {
                    return (429, "application/json", Data(#"{"error":{"code":"rate_limited","message":"Busy","requestId":"busy","retryable":true}}"#.utf8))
                }
                if n == automaticSends + 1 {
                    return (AidenChatProgressLifecycleURLProtocol.connectionLostStatus, "", Data())
                }
                return (202, "application/json", Data(#"{"turnId":"turn-recovery","streamId":"stream-recovery","status":"queued","message":{"id":"accepted-message","role":"user","text":"Hello","createdAt":"2026-09-22T00:00:00Z"}}"#.utf8))
            }
            return fixture.response(request)
        }
        model.rateLimitedSendRetrySleep = { _ in }
        await model.load(observeProgress: false)
        model.draft = "Hello"
        await model.send()
        try await waitUntil { turns.count == automaticSends && !model.isStarting && !model.isWaitingToRetryRateLimitedSend }
        try await Task.sleep(for: .milliseconds(100))
        XCTAssertEqual(turns.count, automaticSends, "Resends stop at their limit")
        XCTAssertNil(model.presentedError)
        XCTAssertNotNil(model.pendingSend)
        XCTAssertTrue(model.canRetrySend)
        XCTAssertEqual(model.draft, "Hello")
        XCTAssertEqual(
            model.sendRecoveryMessage,
            "Aiden Agent is still busy. Your message wasn’t sent; try again in a moment.",
            "The Mac refused every attempt, so the notice says it is busy rather than that delivery is unknown"
        )

        // The person's Retry clears the busy notice; this time the answer is lost.
        await model.send(retry: true)
        try await waitUntil { turns.count == automaticSends + 1 && !model.isStarting }
        XCTAssertFalse(model.isPendingSendRefusedBecauseBusy)
        XCTAssertNotNil(model.pendingSend, "An unconfirmed send stays saved")
        XCTAssertEqual(
            model.sendRecoveryMessage,
            "Couldn’t confirm delivery. Retry uses the same saved request within its safe retry window."
        )

        await model.send(retry: true)
        try await waitUntil { model.pendingSend == nil && !model.isStarting }
        XCTAssertNil(model.sendRecoveryMessage)
        XCTAssertTrue(model.chat.messages.contains { $0.id == "accepted-message" })
        let keys = turns.values.map(\.key)
        XCTAssertEqual(keys.count, automaticSends + 2)
        XCTAssertEqual(Set(keys.dropLast()).count, automaticSends + 1, "Every resend after a refusal carries a fresh key")
        XCTAssertEqual(keys[automaticSends], keys[automaticSends + 1], "A send whose answer was lost replays its key")
        model.stopProgressObservation()
    }

    @MainActor
    func testRateLimitTheMacMarksFinalStillFailsTheSend() async throws {
        let root = FileManager.default.temporaryDirectory.appending(path: UUID().uuidString)
        defer { try? FileManager.default.removeItem(at: root); AidenChatProgressLifecycleURLProtocol.reset() }
        let model = try await makeProgressLifecycleModel(
            mode: .denied,
            cache: AidenChatCache(root: root.appending(path: "cache")),
            draftStore: AidenChatDraftStore(root: root.appending(path: "drafts"))
        )
        let fixture = AidenStreamRecoveryFixture(chat: model.chat)
        let turns = AidenRecordedTurnStarts()
        AidenChatProgressLifecycleURLProtocol.setResponseOverride { request in
            if request.httpMethod == "POST", request.url?.path.hasSuffix("/turns") == true {
                turns.record(request)
                return (429, "application/json", Data(#"{"error":{"code":"rate_limited","message":"Daily limit reached","requestId":"limit","retryable":false,"details":{"retryAfterSeconds":5}}}"#.utf8))
            }
            return fixture.response(request)
        }
        model.rateLimitedSendRetrySleep = { _ in XCTFail("A final refusal is never resent") }
        await model.load(observeProgress: false)
        model.draft = "Hello"
        await model.send()
        XCTAssertEqual(model.presentedError, "Daily limit reached")
        XCTAssertNil(model.pendingSend)
        XCTAssertFalse(model.isWaitingToRetryRateLimitedSend)
        XCTAssertEqual(model.draft, "Hello")
        XCTAssertEqual(turns.count, 1)
        model.stopProgressObservation()
    }

    @MainActor
    func testMissingFolderRefusalShowsTheMacsReasonAndTheSameMessageSendsOnceItIsBack() async throws {
        let root = FileManager.default.temporaryDirectory.appending(path: UUID().uuidString)
        defer { try? FileManager.default.removeItem(at: root); AidenChatProgressLifecycleURLProtocol.reset() }
        let model = try await makeProgressLifecycleModel(
            mode: .denied,
            cache: AidenChatCache(root: root.appending(path: "cache")),
            draftStore: AidenChatDraftStore(root: root.appending(path: "drafts"))
        )
        let fixture = AidenStreamRecoveryFixture(chat: model.chat)
        let refusal = "The folder for this workspace was moved or deleted. Restore it on your Mac, then send again."
        final class Turns: @unchecked Sendable {
            let lock = NSLock()
            var count = 0
            var folderBack = false
        }
        let turns = Turns()
        AidenChatProgressLifecycleURLProtocol.setResponseOverride { request in
            if request.httpMethod == "POST", request.url?.path.hasSuffix("/turns") == true {
                let folderBack = turns.lock.withLock { turns.count += 1; return turns.folderBack }
                if folderBack {
                    return (503, "application/json", Data(#"{"error":{"code":"internal_error","message":"Try again","requestId":"folder-2","retryable":true}}"#.utf8))
                }
                return (409, "application/json", Data(#"{"error":{"code":"workspace_unavailable","message":"\#(refusal)","requestId":"folder-1","retryable":false}}"#.utf8))
            }
            return fixture.response(request)
        }
        await model.load(observeProgress: false)
        model.draft = "Fix the header"
        await model.send()
        // Nothing ran on the Mac, so this is a refusal, not an unknown delivery.
        XCTAssertEqual(model.presentedError, refusal)
        XCTAssertNil(model.pendingSend)
        XCTAssertEqual(model.draft, "Fix the header")
        XCTAssertTrue(model.canSend)
        turns.lock.withLock { turns.folderBack = true }
        await model.send()
        XCTAssertEqual(turns.lock.withLock { turns.count }, 2)
    }

    @MainActor
    func testAMissingFolderRefusalThatOffersItContinuesTheWholeChatInAnotherWorkspace() async throws {
        let root = FileManager.default.temporaryDirectory.appending(path: UUID().uuidString)
        defer { try? FileManager.default.removeItem(at: root); AidenChatProgressLifecycleURLProtocol.reset() }
        let cache = AidenChatCache(root: root.appending(path: "cache"))
        let mac = AidenContinueInNewChatMacFixture(refusal: .offers)
        var coordinator: AidenRemoteCoordinator!
        let model = try await makeProgressLifecycleModel(
            mode: .denied,
            cache: cache,
            draftStore: AidenChatDraftStore(root: root.appending(path: "drafts")),
            onCoordinator: { coordinator = $0 },
            responseOverride: { mac.response($0) },
            extraCapabilities: [.chatContinueInNewChat]
        )
        await coordinator.refreshWorkspaces()
        await model.load(observeProgress: false)
        XCTAssertFalse(model.offersContinueInNewChat, "nothing is offered before the Mac refuses")

        model.draft = "Fix the header"
        await model.send()
        XCTAssertEqual(model.presentedError, AidenContinueInNewChatMacFixture.refusal)
        XCTAssertTrue(model.offersContinueInNewChat)
        // Neither the chat's own workspace nor a hidden No workspace record is a choice.
        XCTAssertEqual(model.continueInNewChatWorkspaces.map(\.id), ["workspace-2"])

        // The Mac refuses first: its sentence reaches the picker and nothing opens.
        mac.forkReply = .refuses
        let refused = await model.continueInNewChat(workspaceId: "workspace-2")
        XCTAssertNil(refused)
        XCTAssertEqual(model.continueInNewChatError, AidenContinueInNewChatMacFixture.forkRefusal)

        mac.forkReply = .creates
        let continued = await model.continueInNewChat(workspaceId: "workspace-2")
        XCTAssertEqual(continued?.id, "chat-continued")
        XCTAssertEqual(continued?.workspaceId, "workspace-2")
        XCTAssertNil(model.continueInNewChatError)
        XCTAssertFalse(model.offersContinueInNewChat, "the offer ends once the chat continued")
        XCTAssertEqual(model.chat.id, "chat-progress-lifecycle")
        XCTAssertEqual(model.chat.workspaceId, "workspace-1", "this chat stays as it is")
        XCTAssertEqual(model.draft, "Fix the header")

        let forks = mac.forkRequests
        XCTAssertEqual(forks.count, 2)
        for fork in forks {
            XCTAssertEqual(fork.body as NSDictionary, ["continueIn": ["workspaceId": "workspace-2"]])
            XCTAssertEqual(fork.revision, "revision-1")
            XCTAssertNotNil(fork.key)
        }
        XCTAssertNotEqual(forks.first?.key, forks.last?.key, "a definitive refusal is never replayed")
        let cached = await cache.admittedChat(instanceId: "instance-progress-lifecycle", chatId: "chat-continued")
        XCTAssertEqual(cached?.workspaceId, "workspace-2", "the new chat is ready to open")
        model.stopProgressObservation()
    }

    @MainActor
    func testAMissingFolderRefusalWithoutTheOfferShowsOnlyTheMacsSentence() async throws {
        for kind in [AidenContinueInNewChatMacFixture.Refusal.plain, .declines] {
            let root = FileManager.default.temporaryDirectory.appending(path: UUID().uuidString)
            defer { try? FileManager.default.removeItem(at: root); AidenChatProgressLifecycleURLProtocol.reset() }
            let mac = AidenContinueInNewChatMacFixture(refusal: kind)
            var coordinator: AidenRemoteCoordinator!
            let model = try await makeProgressLifecycleModel(
                mode: .denied,
                cache: AidenChatCache(root: root.appending(path: "cache")),
                draftStore: AidenChatDraftStore(root: root.appending(path: "drafts")),
                onCoordinator: { coordinator = $0 },
                responseOverride: { mac.response($0) },
                extraCapabilities: [.chatContinueInNewChat]
            )
            await coordinator.refreshWorkspaces()
            await model.load(observeProgress: false)
            model.draft = "Fix the header"
            await model.send()
            XCTAssertEqual(model.presentedError, AidenContinueInNewChatMacFixture.refusal, "\(kind)")
            XCTAssertFalse(model.offersContinueInNewChat, "\(kind)")
            let continued = await model.continueInNewChat(workspaceId: "workspace-2")
            XCTAssertNil(continued, "\(kind)")
            XCTAssertTrue(mac.forkRequests.isEmpty, "\(kind)")
            model.stopProgressObservation()
        }
    }

    @MainActor
    func testTheFirstMessageMovesTheChatIntoItsNewWorktreeThenSendsThere() async throws {
        let root = FileManager.default.temporaryDirectory.appending(path: UUID().uuidString)
        defer { try? FileManager.default.removeItem(at: root); AidenChatProgressLifecycleURLProtocol.reset() }
        let cache = AidenChatCache(root: root.appending(path: "cache"))
        let mac = AidenNewWorktreeMacFixture()
        var coordinator: AidenRemoteCoordinator!
        let model = try await makeProgressLifecycleModel(
            mode: .denied,
            cache: cache,
            draftStore: AidenChatDraftStore(root: root.appending(path: "drafts")),
            onCoordinator: { coordinator = $0 },
            responseOverride: { mac.response($0) },
            extraCapabilities: [.gitWrite, .chatNewWorktree]
        )
        await coordinator.refreshWorkspaces()
        await model.load(observeProgress: false)
        XCTAssertTrue(model.offersNewWorktree)

        model.draft = "Fix the header"
        model.startsInNewWorktree = true
        await model.send()

        XCTAssertNil(model.presentedError)
        XCTAssertEqual(
            AidenChatProgressLifecycleURLProtocol.postPaths.filter { $0.contains("/chats/") },
            ["/api/aiden/v1/chats/chat-progress-lifecycle/worktree", "/api/aiden/v1/chats/chat-progress-lifecycle/turns"],
            "the worktree first, then the turn"
        )
        XCTAssertEqual(model.chat.workspaceId, AidenNewWorktreeMacFixture.worktreeWorkspaceId)
        let saved = await cache.loadChat(instanceId: "instance-progress-lifecycle", chatId: model.chat.id)
        XCTAssertEqual(saved?.workspaceId, AidenNewWorktreeMacFixture.worktreeWorkspaceId, "the saved chat stays in the worktree too")
        XCTAssertFalse(model.startsInNewWorktree, "the next message is an ordinary one")
        XCTAssertEqual(model.draft, "")
        model.stopProgressObservation()
    }

    @MainActor
    func testAChatThatStoppedQualifyingForNewWorktreeKeepsItsMessageInsteadOfSendingToTheMainCheckout() async throws {
        let root = FileManager.default.temporaryDirectory.appending(path: UUID().uuidString)
        defer { try? FileManager.default.removeItem(at: root); AidenChatProgressLifecycleURLProtocol.reset() }
        let mac = AidenNewWorktreeMacFixture()
        var coordinator: AidenRemoteCoordinator!
        let model = try await makeProgressLifecycleModel(
            mode: .denied,
            cache: AidenChatCache(root: root.appending(path: "cache")),
            draftStore: AidenChatDraftStore(root: root.appending(path: "drafts")),
            onCoordinator: { coordinator = $0 },
            responseOverride: { mac.response($0) },
            extraCapabilities: [.gitWrite, .chatNewWorktree]
        )
        await coordinator.refreshWorkspaces()
        await model.load(observeProgress: false)
        XCTAssertTrue(model.offersNewWorktree)
        model.draft = "Fix the header"
        model.startsInNewWorktree = true

        // Another device moves the still-empty chat into a worktree while the chip is on.
        mac.moveElsewhere()
        await model.load(observeProgress: false)
        XCTAssertEqual(model.chat.workspaceId, AidenNewWorktreeMacFixture.worktreeWorkspaceId)
        XCTAssertFalse(model.offersNewWorktree)

        await model.send()
        XCTAssertEqual(model.presentedError, AidenNewWorktreeCopy.noLongerOffered)
        XCTAssertEqual(model.draft, "Fix the header", "the message stays in the composer")
        XCTAssertFalse(model.startsInNewWorktree, "the chip is off, so sending again uses the chat's own folder")
        XCTAssertTrue(model.chat.messages.isEmpty)
        XCTAssertFalse(
            AidenChatProgressLifecycleURLProtocol.postPaths.contains { $0.contains("/chats/") },
            "nothing was sent to the Mac"
        )
        model.stopProgressObservation()
    }

    @MainActor
    func testANewWorktreeRefusalShowsTheMacsSentenceAndCancelPutsTheMessageBackUnsent() async throws {
        let root = FileManager.default.temporaryDirectory.appending(path: UUID().uuidString)
        defer { try? FileManager.default.removeItem(at: root); AidenChatProgressLifecycleURLProtocol.reset() }
        let mac = AidenNewWorktreeMacFixture()
        mac.setup = .refuses
        var coordinator: AidenRemoteCoordinator!
        let model = try await makeProgressLifecycleModel(
            mode: .denied,
            cache: AidenChatCache(root: root.appending(path: "cache")),
            draftStore: AidenChatDraftStore(root: root.appending(path: "drafts")),
            onCoordinator: { coordinator = $0 },
            responseOverride: { mac.response($0) },
            extraCapabilities: [.gitWrite, .chatNewWorktree]
        )
        await coordinator.refreshWorkspaces()
        await model.load(observeProgress: false)

        model.draft = "Fix the header"
        model.startsInNewWorktree = true
        await model.send()
        XCTAssertEqual(model.presentedError, AidenNewWorktreeMacFixture.refusal)
        XCTAssertEqual(model.draft, "Fix the header", "the message is back in the composer")
        XCTAssertTrue(model.chat.messages.isEmpty)
        XCTAssertEqual(model.chat.workspaceId, "workspace-1")
        XCTAssertTrue(model.startsInNewWorktree, "sending again tries the worktree again")

        // Twice: the Mac never answers, and the person cancels the wait.
        mac.setup = .neverAnswers
        for attempt in 2...3 {
            let held = expectation(description: "worktree request \(attempt) held")
            AidenChatProgressLifecycleURLProtocol.holdNextRequest(endingIn: "/worktree") { held.fulfill() }
            let sending = Task { await model.send() }
            await fulfillment(of: [held], timeout: 3)
            XCTAssertTrue(model.isSettingUpWorktree)
            // The second time, the person types more while the Mac works.
            if attempt == 3 { model.draft = "And the footer" }
            model.cancelWorktreeSetup()
            await sending.value
            _ = AidenChatProgressLifecycleURLProtocol.takeHeldRequest()
            XCTAssertFalse(model.isSettingUpWorktree)
            XCTAssertNil(model.presentedError, "Cancel is not an error")
            XCTAssertEqual(
                model.draft,
                attempt == 3 ? "Fix the header\n\nAnd the footer" : "Fix the header",
                "the canceled message comes back, ahead of anything typed meanwhile"
            )
            XCTAssertTrue(model.chat.messages.isEmpty)
        }

        let keys = mac.worktreeKeys
        XCTAssertEqual(keys.count, 3)
        XCTAssertNotEqual(keys[0], keys[1], "the Mac answered the refusal, so the next request has a new key")
        XCTAssertEqual(keys[1], keys[2], "a canceled wait got no answer, so the retry keeps its key")
        XCTAssertFalse(AidenChatProgressLifecycleURLProtocol.postPaths.contains { $0.hasSuffix("/turns") }, "no message was sent")
        model.stopProgressObservation()
    }

    func testOnlyAMissingFolderConflictCountsAsARefusedSend() {
        let missing = AidenRemoteErrorCode(rawValue: "workspace_unavailable")
        let conflict = AidenRemoteErrorCode(rawValue: "revision_conflict")
        XCTAssertTrue(AidenDraftSendReconciliation.refusalSettlesSend(status: 409, code: missing))
        XCTAssertFalse(AidenDraftSendReconciliation.refusalSettlesSend(status: 409, code: conflict))
        XCTAssertFalse(AidenDraftSendReconciliation.refusalSettlesSend(status: 503, code: missing))
        XCTAssertTrue(AidenDraftSendReconciliation.refusalSettlesSend(status: 422, code: conflict))
    }

    func testPendingSendSurvivesRelaunchExpiresAndIsPurgedWithPairing() async throws {
        let root = FileManager.default.temporaryDirectory.appending(path: UUID().uuidString)
        defer { try? FileManager.default.removeItem(at: root) }
        let store = AidenChatDraftStore(root: root)
        let session = await store.beginSession(instanceId: "mac", chatId: "chat")
        let started = Date(timeIntervalSince1970: 1_000)
        let attempt = AidenChatDraftStore.PendingSend(deviceId: "device", request: AidenTurnStart(text: "Run once", providerId: "provider", modelId: "model"), key: UUID(), createdAt: started, attachments: [])
        try await store.savePendingSend(attempt, session: session)
        let reopened = AidenChatDraftStore(root: root)
        let restoredSession = await reopened.beginSession(instanceId: "mac", chatId: "chat")
        let restored = try await reopened.loadPendingSend(session: restoredSession, deviceId: "device")
        let other = AidenChatDraftStore.PendingSend(deviceId: "device", request: AidenTurnStart(text: "Different"), key: UUID(), createdAt: started, attachments: [])
        do { try await reopened.savePendingSend(other, session: restoredSession); XCTFail("An unresolved key cannot be overwritten") } catch { }
        XCTAssertEqual(restored?.key, attempt.key)
        XCTAssertEqual(restored?.request.text, "Run once")
        XCTAssertTrue(try XCTUnwrap(restored).canRetry(at: started.addingTimeInterval(86_399)))
        XCTAssertFalse(try XCTUnwrap(restored).canRetry(at: started.addingTimeInterval(86_400)))
        XCTAssertFalse(try XCTUnwrap(restored).canRetry(at: started.addingTimeInterval(-1)))
        let wrongDevice = try await reopened.loadPendingSend(session: restoredSession, deviceId: "replacement")
        XCTAssertNil(wrongDevice)
        await reopened.purge(instanceId: "mac")
        do { try await reopened.savePendingSend(attempt, session: restoredSession); XCTFail("Retired pairing must not recreate an attempt") } catch { }
        let next = await reopened.beginSession(instanceId: "mac", chatId: "chat")
        let afterPurge = try await reopened.loadPendingSend(session: next, deviceId: "device")
        XCTAssertNil(afterPurge)
    }

    private var agentNavigationScope: AidenAgentNavigationScope {
        .init(instanceId: "mac-a", deviceId: "device-a", chatId: "chat-a", epoch: "epoch-a", turnId: "turn-a")
    }

    private func navigationAgent(_ id: String, parent: String? = nil) throws -> AidenRemoteChatAgent {
        var value: [String: Any] = [
            "agentId": id, "depth": parent == nil ? 1 : 2, "revision": 1,
            "role": "scout", "label": id, "taskPreview": "Inspect workspace",
            "state": "running", "startedAt": "2026-10-05T12:00:00Z",
            "updatedAt": "2026-10-05T12:00:00Z", "modelId": "model-a",
            "turns": 1, "tools": 0, "tokens": 10,
        ]
        if let parent { value["parentAgentId"] = parent }
        return try JSONDecoder().decode(AidenRemoteChatAgent.self, from: JSONSerialization.data(withJSONObject: value))
    }

    func testAgentInspectionKeepsHistoricalPathButClearsDisplayedTurnChanges() throws {
        func roster(turn: String, revision: Int) throws -> AidenRemoteChatAgentRoster {
            let json = """
            {"version":1,"chatId":"chat-a","turnId":"\(turn)","previousTurns":[],
             "availability":"ready","epoch":"epoch-a","revision":\(revision),
             "updatedAt":"2026-10-05T12:00:00Z","agents":[
             {"agentId":"root","depth":1,"revision":1,"role":"scout","label":"Root",
              "taskPreview":"Inspect","state":"running","startedAt":"2026-10-05T12:00:00Z",
              "updatedAt":"2026-10-05T12:00:00Z","modelId":"model-a","turns":1,"tools":0,"tokens":10}]}
            """
            return try JSONDecoder().decode(AidenRemoteChatAgentRoster.self, from: Data(json.utf8))
        }
        let historical = try roster(turn: "earlier", revision: 1)
        let refreshedHistory = try roster(turn: "earlier", revision: 2)
        XCTAssertEqual(AidenAgentNavigation.reconciledPath(["root"], from: historical, to: refreshedHistory), ["root"])
        // IDs can be reused: changing the displayed turn must still clear inspection.
        let nextTurn = try roster(turn: "latest", revision: 3)
        XCTAssertEqual(AidenAgentNavigation.reconciledPath(["root"], from: historical, to: nextTurn), [])
        XCTAssertEqual(AidenAgentNavigation.reconciledPath(["root"], from: historical, to: nil), [])
    }

    func testAgentNavigationDirectChildEntryBackAndParentLink() throws {
        let agents = try [navigationAgent("root"), navigationAgent("child", parent: "root"),
                          navigationAgent("leaf", parent: "child"), navigationAgent("sibling", parent: "root")]
        var navigation = AidenAgentNavigation(scope: agentNavigationScope)
        navigation.open("leaf", in: agents)
        XCTAssertEqual(navigation.path, ["root", "child", "leaf"])
        XCTAssertTrue(navigation.back())
        XCTAssertEqual(navigation.path, ["root", "child"])
        navigation.open("root", in: agents)
        XCTAssertEqual(navigation.path, ["root"])
        XCTAssertTrue(navigation.back())
        XCTAssertEqual(navigation.path, [])
        XCTAssertFalse(navigation.back())
        XCTAssertEqual(AidenAgentNavigation.children(of: "root", in: agents).map(\.agentId), ["child", "sibling"])
        XCTAssertEqual(AidenAgentNavigation.children(of: "missing", in: agents), [])
    }

    func testAgentNavigationHandlesMissingParentsCyclesAndExcessiveDepth() throws {
        let orphan = try navigationAgent("orphan", parent: "missing")
        XCTAssertEqual(AidenAgentNavigation.ancestorPath(for: "orphan", in: [orphan]), ["orphan"])
        XCTAssertEqual(AidenAgentNavigation.ancestorPath(for: "missing", in: [orphan]), [])
        let cycle = try [navigationAgent("a", parent: "b"), navigationAgent("b", parent: "a")]
        XCTAssertEqual(AidenAgentNavigation.ancestorPath(for: "a", in: cycle), ["a"])
        let chain = try (0..<20).map { try navigationAgent("node-\($0)", parent: $0 == 0 ? nil : "node-\($0 - 1)") }
        let path = AidenAgentNavigation.ancestorPath(for: "node-19", in: chain)
        XCTAssertEqual(path.count, 16)
        XCTAssertEqual(path.first, "node-4")
        XCTAssertEqual(path.last, "node-19")
    }

    func testAgentNavigationPopsToSurvivingAncestorAndIgnoresStaleClick() throws {
        let root = try navigationAgent("root")
        let child = try navigationAgent("child", parent: "root")
        let leaf = try navigationAgent("leaf", parent: "child")
        var navigation = AidenAgentNavigation(scope: agentNavigationScope)
        navigation.open("leaf", in: [root, child, leaf])
        navigation.open("gone", in: [root, child, leaf])
        XCTAssertEqual(navigation.path, ["root", "child", "leaf"])
        navigation.reconcile(scope: agentNavigationScope, agents: [root, leaf])
        XCTAssertEqual(navigation.path, ["root"])
        navigation.reconcile(scope: agentNavigationScope, agents: [])
        XCTAssertEqual(navigation.path, [])
    }

    func testAgentNavigationRestorationIsFencedByEveryScopeComponent() throws {
        let agents = try [navigationAgent("root"), navigationAgent("child", parent: "root")]
        var navigation = AidenAgentNavigation(scope: agentNavigationScope)
        navigation.open("child", in: agents)
        let data = try JSONEncoder().encode(navigation)
        var restored = try JSONDecoder().decode(AidenAgentNavigation.self, from: data)
        restored.reconcile(scope: agentNavigationScope, agents: agents)
        XCTAssertEqual(restored.path, ["root", "child"])
        let differentScopes: [AidenAgentNavigationScope] = [
            .init(instanceId: "mac-b", deviceId: "device-a", chatId: "chat-a", epoch: "epoch-a", turnId: "turn-a"),
            .init(instanceId: "mac-a", deviceId: "device-b", chatId: "chat-a", epoch: "epoch-a", turnId: "turn-a"),
            .init(instanceId: "mac-a", deviceId: "device-a", chatId: "chat-b", epoch: "epoch-a", turnId: "turn-a"),
            .init(instanceId: "mac-a", deviceId: "device-a", chatId: "chat-a", epoch: "epoch-b", turnId: "turn-a"),
            .init(instanceId: "mac-a", deviceId: "device-a", chatId: "chat-a", epoch: "epoch-a", turnId: "turn-b"),
            .init(instanceId: "mac-a", deviceId: "device-a", chatId: "chat-a", epoch: "epoch-a", turnId: nil),
        ]
        for scope in differentScopes {
            var candidate = restored
            candidate.reconcile(scope: scope, agents: agents)
            XCTAssertEqual(candidate.path, [])
            XCTAssertEqual(candidate.scope, scope)
        }
    }

    func testAgentNavigationReparentingRebuildsAncestryWithoutStaleDetails() throws {
        var navigation = AidenAgentNavigation(scope: agentNavigationScope)
        let roots = try [navigationAgent("old-root"), navigationAgent("new-root")]
        navigation.open("child", in: roots + [try navigationAgent("child", parent: "old-root")])
        navigation.reconcile(scope: agentNavigationScope, agents: roots + [try navigationAgent("child", parent: "new-root")])
        XCTAssertEqual(navigation.path, ["new-root", "child"])
    }

    func testWorkspaceCodemodeActivityKeepsParentAndNestedToolIdentitiesDistinct() throws {
        let data = Data(#"{"version":3,"generationId":"generation-codemode","status":"completed","startedAt":1000,"finishedAt":2000,"steps":[{"id":"tool-1","order":0,"kind":"tool","toolCallId":"call-1","toolName":"codemode","label":"Codemode","status":"completed","startedAt":1000,"updatedAt":2000,"finishedAt":2000,"contentOffset":0},{"id":"tool-2","order":1,"kind":"tool","toolCallId":"call-2","toolName":"read_file","label":"Read file","status":"completed","startedAt":1100,"updatedAt":1200,"finishedAt":1200,"contentOffset":0}]}"#.utf8)
        let timeline = try JSONDecoder().decode(AidenGenerationTimeline.self, from: data)
        XCTAssertTrue(timeline.isRendererSafe)
        XCTAssertEqual(timeline.steps.map(\.toolCallId), ["call-1", "call-2"])
        XCTAssertEqual(timeline.steps.map(\.toolName), ["codemode", "read_file"])
        XCTAssertEqual(Set(timeline.steps.map(\.id)).count, 2)
    }

    @MainActor func testObsoleteControlLoadsCannotEraseOrOverwriteReappearedCards() async throws {
        let panel = AidenAppControlPanel(version: 1, id: "same-card", topic: "memory", fallback: "Memory", workspaceId: "work")
        let oldValue = AidenAppControlSnapshot(version: 1, title: "Memory", target: "Host", policy: "safe", rows: [AidenAppControlRow(id: "memory.enabled", label: "Memory", description: "Facts remain", scope: "Host", value: .boolean(true), revision: "old", options: nil, disabledReason: nil)])
        let freshValue = AidenAppControlSnapshot(version: 1, title: "Memory", target: "Host", policy: "safe", rows: [AidenAppControlRow(id: "memory.enabled", label: "Memory", description: "Facts remain", scope: "Host", value: .boolean(false), revision: "fresh", options: nil, disabledReason: nil)])
        for (cancelOld, failOld) in [(true, false), (false, true), (false, false)] {
            let cache = AidenAppControlCache()
            let started = expectation(description: "Old card load held")
            var held: CheckedContinuation<AidenAppControlSnapshot, Error>?
            let old = Task { try await cache.load(panel, read: { _ in
                try await withCheckedThrowingContinuation { continuation in
                    held = continuation
                    started.fulfill()
                }
            }) }
            await fulfillment(of: [started], timeout: 2)
            if cancelOld { old.cancel() }
            cache.remove(panel)
            _ = try await cache.load(panel, read: { _ in freshValue })
            if failOld { held?.resume(throwing: AidenRemoteClientError.invalidResponse) }
            else { held?.resume(returning: oldValue) }
            _ = await old.result
            XCTAssertEqual(cache.snapshots[panel.id]?.rows.first?.value, .boolean(false))
            XCTAssertEqual(cache.snapshots[panel.id]?.rows.first?.revision, "fresh")
        }
    }

    @MainActor func testVisibleControlCardsShareOwnAndExternalHostInvalidations() async throws {
        let cache = AidenAppControlCache()
        let first = AidenAppControlPanel(version: 1, id: "first", topic: "memory", fallback: "Memory", workspaceId: "work")
        let second = AidenAppControlPanel(version: 1, id: "second", topic: "memory", fallback: "Memory", workspaceId: "work")
        var enabled = true, denied = false
        var reads: [String] = []
        let read: (AidenAppControlPanel) async throws -> AidenAppControlSnapshot = { panel in
            reads.append(panel.id)
            return AidenAppControlSnapshot(version: 1, title: "Memory", target: "Paired computer", policy: denied ? "disabled" : "safe", rows: [AidenAppControlRow(id: "memory.enabled", label: "Memory", description: "Saved facts remain", scope: "Paired computer", value: .boolean(enabled), revision: enabled ? "on" : "off", options: nil, disabledReason: denied ? "Access disabled" : nil)])
        }
        _ = try await cache.load(first, read: read)
        _ = try await cache.load(second, read: read)
        enabled = false // confirmed change from either foreground card
        await cache.refresh(read: read)
        XCTAssertEqual(cache.snapshots[first.id]?.rows.first?.value, .boolean(false))
        XCTAssertEqual(cache.snapshots[second.id]?.rows.first?.value, .boolean(false))
        enabled = true; denied = true // external desktop/another client invalidation
        await cache.refresh(read: read)
        XCTAssertEqual(cache.snapshots[first.id]?.policy, "disabled")
        XCTAssertEqual(cache.snapshots[second.id]?.rows.first?.value, .boolean(true))
        XCTAssertEqual(cache.snapshots[second.id]?.rows.first?.disabledReason, "Access disabled")
        cache.remove(first); reads.removeAll()
        await cache.refresh(read: read)
        XCTAssertEqual(reads, [second.id])
        cache.clearSnapshots() // disconnected/revoked subscriptions cannot present live controls
        XCTAssertTrue(cache.snapshots.isEmpty)
        await cache.refresh(read: { _ in throw AidenRemoteClientError.invalidResponse })
        XCTAssertTrue(cache.snapshots.isEmpty)
        await cache.refresh(read: read) // foreground reconnect hydrates existing registrations
        XCTAssertEqual(cache.snapshots[second.id]?.policy, "disabled")
    }

    func testChatControlsSharedFixtureAndMalformedAdditiveFallback() throws {
        struct Controls: Decodable { let panel: AidenAppControlPanel; let snapshot: AidenAppControlSnapshot; let operation: AidenAppControlOperation; let receipt: AidenAppControlReceipt }
        struct Fixture: Decodable { let appControls: Controls }
        let url = try XCTUnwrap(Bundle(for: Self.self).url(forResource: "contract", withExtension: "json"))
        let fixture = try JSONDecoder().decode(Fixture.self, from: Data(contentsOf: url)).appControls
        XCTAssertEqual(fixture.panel.topic, "memory")
        XCTAssertTrue(fixture.panel.isWireSafe)
        XCTAssertTrue(fixture.snapshot.isWireSafe)
        XCTAssertEqual(fixture.snapshot.rows.first?.value, .boolean(true))
        XCTAssertTrue(fixture.operation.isWireSafe)
        XCTAssertEqual(fixture.receipt.value, .boolean(false))
        XCTAssertTrue(fixture.receipt.isWireSafe)
        let message = #"{"id":"m","role":"assistant","text":"Readable answer","createdAt":"2026-10-03T00:00:00Z","appPanels":[{"version":999,"id":"bad","topic":"arbitrary","fallback":"ignored"}]}"#
        let decoded = try JSONDecoder.aidenRemote().decode(AidenChatMessage.self, from: Data(message.utf8))
        XCTAssertEqual(decoded.text, "Readable answer")
        XCTAssertNil(decoded.appPanels)
        let forged = #"{"control":"shell","value":true,"expectedRevision":"rev","operationId":"op"}"#
        XCTAssertFalse(try JSONDecoder().decode(AidenAppControlOperation.self, from: Data(forged.utf8)).isWireSafe)
    }

    func testReadAloudEligibilityRejectsProjectedFailuresAndCancellation() {
        for status in [AidenMessageOutcomeStatus.failed, .cancelled] {
            let message = AidenChatMessage(id: "a", role: .assistant, text: "partial answer",
                outcome: .init(status: status, category: nil, attempts: nil, retryExhausted: nil), createdAt: Date())
            XCTAssertFalse(message.isReadAloudEligible)
        }
        XCTAssertTrue(AidenChatMessage(id: "a", role: .assistant, text: "answer", createdAt: Date()).isReadAloudEligible)
        XCTAssertFalse(AidenChatMessage(id: "u", role: .user, text: "question", createdAt: Date()).isReadAloudEligible)
    }
    func testReadAloudProgressWatchdogAllowsLongJobsButBoundsStalls() {
        var stalled = 0
        for poll in 1...3_000 {
            stalled = AidenReadAloudJob.nextStalledPollCount(previousReady: (poll - 1) / 100, currentReady: poll / 100, stalled: stalled)
            XCTAssertLessThan(stalled, AidenReadAloudJob.maximumStalledPolls)
        }
        for _ in 0..<AidenReadAloudJob.maximumStalledPolls {
            stalled = AidenReadAloudJob.nextStalledPollCount(previousReady: 30, currentReady: 30, stalled: stalled)
        }
        XCTAssertEqual(stalled, AidenReadAloudJob.maximumStalledPolls)
    }
    func testUnpricedSpeechDoesNotDisplayFreeHostedCost() {
        func totals(costed: Int) -> AidenUsageTotals {
            .init(requests: 2, completedRequests: 1, failedRequests: 1, cancelledRequests: 0,
                reportedTokenRequests: 1, unmeteredRequests: 1, localRequests: 0, costedRequests: costed,
                unpricedHostedRequests: 1, hostedCostUsd: costed == 0 ? 0 : 0.2, activeDays: 1,
                currentStreak: 1, longestStreak: 1,
                tokens: .init(input: 0, output: 0, cacheRead: 0, cacheWrite: 0, cacheWrite1h: 0, reasoning: 0, total: 0))
        }
        XCTAssertEqual(totals(costed: 0).hostedCostSummary, "Cost unavailable")
        XCTAssertTrue(totals(costed: 1).hostedCostSummary.contains("1 requests unpriced"))
    }
    func testReadAloudSharedFixtureAndBoundedAudio() throws {
        let url = try XCTUnwrap(Bundle(for: Self.self).url(forResource: "contract", withExtension: "json"))
        struct Fixture: Decodable { let readAloudStatus: AidenReadAloudStatus; let readAloudAudio: AidenReadAloudAudio }
        let fixture = try JSONDecoder().decode(Fixture.self, from: Data(contentsOf: url))
        XCTAssertTrue(fixture.readAloudStatus.enabled)
        XCTAssertTrue(fixture.readAloudStatus.ready)
        XCTAssertEqual(fixture.readAloudStatus.source?.chatId, "chat-1")
        XCTAssertEqual(try fixture.readAloudAudio.validatedBytes(offset: 0, expectedTotal: nil), Data([1, 2]))
        XCTAssertThrowsError(try fixture.readAloudAudio.validatedBytes(offset: 1, expectedTotal: nil))
        XCTAssertThrowsError(try fixture.readAloudAudio.validatedBytes(offset: 0, expectedTotal: 99))
        XCTAssertTrue(AidenReadAloudStatus.setupGuidance.contains("Aiden Agent on your computer"))
    }
    func testReadAloudRejectsInvalidAudioAndUnknownJobPhases() throws {
        let invalid = AidenReadAloudAudio(bytesBase64: "AQI=", mimeType: "audio/wav", sampleRate: 24000, channels: 1,
            segmentBytes: 2, nextOffset: 2, complete: false)
        XCTAssertThrowsError(try invalid.validatedBytes(offset: 0, expectedTotal: nil))
        XCTAssertFalse(AidenReadAloudJob(jobId: "job", chatId: "chat", phase: "unknown", totalSegments: 1, readySegments: 1, error: nil).isValid)
        XCTAssertFalse(AidenReadAloudJob(jobId: "job", chatId: "chat", phase: "completed", totalSegments: 257, readySegments: 257, error: nil).isValid)
    }
    @MainActor func testReadAloudStopIsIdempotent() {
        let player = AidenReadAloudPlayback()
        player.stop(); player.stop()
        XCTAssertNil(player.activeMessageID)
    }

    func testProducedFileProvenanceRejectsForeignPathsAndUnrelatedTools() throws {
        let file = AidenProducedFile(relativePath: "out/report.txt", operation: "written", bytes: 12)
        XCTAssertTrue(file.isValid(toolName: "write_file"))
        XCTAssertTrue(AidenProducedFile(relativePath: "foo:bar.txt", operation: "written", bytes: 12).isValid(toolName: "write_file"))
        XCTAssertTrue(AidenProducedFile(relativePath: String(repeating: "😀", count: 121), operation: "written", bytes: 12).isValid(toolName: "write_file"))
        XCTAssertFalse(AidenProducedFile(relativePath: String(repeating: "😀", count: 241), operation: "written", bytes: 12).isValid(toolName: "write_file"))
        XCTAssertFalse(file.isValid(toolName: "mcp_write"))
        XCTAssertFalse(file.isValid(toolName: "edit_file"))
        for path in ["C:/private", "/Users/private", "../secret", "a/../b", "a//b", "a\\b", "bad\nname"] {
            XCTAssertFalse(AidenProducedFile(relativePath: path, operation: "written", bytes: 12).isValid(toolName: "write_file"))
        }
        let data = try JSONEncoder().encode(file)
        XCTAssertEqual(try JSONDecoder().decode(AidenProducedFile.self, from: data), file)
    }

    func testProducedFileLinksRoundTripThroughWorkspaceLinkRouting() throws {
        for path in ["reports/q3 summary.html", "naïve/ä.html", "a/b/c.txt", "100% done.html"] {
            let file = AidenProducedFile(relativePath: path, operation: "written", bytes: 12)
            let link = try XCTUnwrap(file.workspaceLink, path)
            XCTAssertEqual(AidenWorkspaceFileLink.path(link.relativeString), path)
        }
        let deep = (1...22).map { "d\($0)" }.joined(separator: "/")
        for path in ["notes:v2.html", "a?b.html", "a#b.html", deep] {
            XCTAssertNil(AidenProducedFile(relativePath: path, operation: "edited", bytes: 12).workspaceLink, path)
        }
    }

    func testHistoryReasoningRejectsBotChatAndAcceptsRegularChat() throws {
        let regular = """
        {"id":"chat-1","workspaceId":"workspace-1","title":"Chat","messages":[{"id":"message-1","role":"assistant","text":"Done","reasoning":"Visible","createdAt":"2026-08-20T12:00:00Z"}],"createdAt":"2026-08-20T12:00:00Z","updatedAt":"2026-08-20T12:00:00Z","revision":"rev-1"}
        """
        let decoder = JSONDecoder.aidenRemote()
        XCTAssertEqual(try decoder.decodeAidenRemote(AidenChat.self, from: Data(regular.utf8)).messages[0].reasoning, "Visible")
        let bot = regular.replacingOccurrences(of: "\"workspaceId\"", with: "\"botId\":\"bot-1\",\"workspaceId\"")
        XCTAssertThrowsError(try decoder.decodeAidenRemote(AidenChat.self, from: Data(bot.utf8)))
    }

    func testChronologicalReasoningSurvivesRemoteDecodeAndKeepsToolOrder() throws {
        let decoder = JSONDecoder()
        decoder.dateDecodingStrategy = .iso8601
        let message = try decoder.decode(AidenChatMessage.self, from: Data(
            #"{"id":"message-1","role":"assistant","text":"Before.After.","reasoning":"First\n\nSecond","createdAt":"2026-08-20T12:00:00Z","timeline":{"version":3,"generationId":"stream-1","status":"completed","startedAt":1000,"finishedAt":3000,"steps":[{"id":"think-1","order":0,"kind":"thinking","startedAt":1000,"updatedAt":1200,"finishedAt":1200,"contentOffset":0,"reasoningStartOffset":0,"reasoningEndOffset":5},{"id":"tool-1","order":1,"kind":"tool","toolCallId":"call-1","toolName":"read_file","label":"Read file","status":"completed","startedAt":1200,"updatedAt":1400,"finishedAt":1400,"contentOffset":0},{"id":"think-2","order":2,"kind":"thinking","startedAt":1400,"updatedAt":1600,"finishedAt":1600,"contentOffset":7,"reasoningStartOffset":7,"reasoningEndOffset":13}]}}"#.utf8
        ))
        XCTAssertTrue(message.isWireSafe)
        XCTAssertEqual(
            AidenChronologicalProjection.rows(text: message.text, reasoning: message.reasoning ?? "", timeline: message.timeline)?
                .map { ($0.kind, $0.text) }
                .map { "\($0.0):\($0.1)" },
            ["reasoning:First", "tool:", "text:Before.", "reasoning:Second", "text:After."]
        )
        XCTAssertNil(AidenChronologicalProjection.rows(text: message.text, reasoning: "First", timeline: message.timeline))
        let noReasoningTimeline = try decoder.decode(AidenGenerationTimeline.self, from: Data(
            #"{"version":3,"generationId":"stream-2","status":"completed","startedAt":1000,"finishedAt":2000,"steps":[{"id":"think-1","order":0,"kind":"thinking","startedAt":1000,"updatedAt":1100,"finishedAt":1100,"contentOffset":7},{"id":"tool-1","order":1,"kind":"tool","toolCallId":"call-1","toolName":"read_file","label":"Read file","status":"completed","startedAt":1100,"updatedAt":1200,"finishedAt":1200,"contentOffset":7}]}"#.utf8
        ))
        XCTAssertEqual(
            AidenChronologicalProjection.rows(text: "Before.After.", reasoning: "", timeline: noReasoningTimeline)?
                .map(\.kind),
            [.text, .reasoning, .tool, .text]
        )
        let legacyTimeline = try decoder.decode(AidenGenerationTimeline.self, from: Data(
            #"{"version":2,"generationId":"stream-old","status":"completed","startedAt":1000,"finishedAt":2000,"steps":[{"id":"tool-1","order":0,"kind":"tool","toolCallId":"call-1","toolName":"read_file","label":"Read file","status":"completed","startedAt":1000,"updatedAt":2000,"finishedAt":2000}]}"#.utf8
        ))
        XCTAssertNil(AidenChronologicalProjection.rows(text: "Before.After.", reasoning: "", timeline: legacyTimeline))
    }

    private func questionnaireStepJSON(
        id: Int,
        toolName: String = "ask_user_question",
        status: String = "completed",
        contentOffset: Int = 0,
        questionnaire: String?
    ) -> String {
        let recap = questionnaire.map { #","questionnaire":\#($0)"# } ?? ""
        return #"{"id":"tool-\#(id)","order":\#(id - 1),"kind":"tool","toolCallId":"call-\#(id)","toolName":"\#(toolName)","label":"Tool","status":"\#(status)","startedAt":1000,"updatedAt":1100,"finishedAt":1100,"contentOffset":\#(contentOffset)\#(recap)}"#
    }

    private func decodeQuestionnaireStep(_ json: String) throws -> AidenAgentStep {
        try JSONDecoder().decode(AidenAgentStep.self, from: Data(json.utf8))
    }

    func testQuestionnaireRecapDecodesOnCompletedAskStepAndReadsAsAnswers() throws {
        let answered = #"{"version":1,"outcome":"answered","items":[{"question":"Which database?","header":"Database","kind":"option","answers":["Postgres"]},{"question":"Which regions?","header":"Regions","kind":"multi","answers":["US","EU"]},{"question":"Anything else?","header":"Notes","kind":"custom","answers":["Keep it cheap"]},{"question":"Budget?","header":"Budget","kind":"skipped","answers":[]}]}"#
        let step = try decodeQuestionnaireStep(questionnaireStepJSON(id: 1, questionnaire: answered))
        let recap = try XCTUnwrap(step.questionnaire)
        XCTAssertTrue(step.isQuestionnaire)
        XCTAssertEqual(recap.outcome, .answered)
        XCTAssertEqual(recap.items.map(\.question), ["Which database?", "Which regions?", "Anything else?", "Budget?"])
        XCTAssertEqual(
            recap.items.map { $0.answer(for: recap.outcome) },
            [.chosen("Postgres"), .chosen("US, EU"), .custom("\u{201C}Keep it cheap\u{201D}"), .unanswered("Skipped")]
        )

        for (outcome, label) in [("dismissed", "Dismissed"), ("expired", "No answer")] {
            let unanswered = #"{"version":1,"outcome":"\#(outcome)","items":[{"question":"Which database?","header":"Database","kind":"skipped","answers":[]}]}"#
            let recap = try XCTUnwrap(try decodeQuestionnaireStep(questionnaireStepJSON(id: 1, questionnaire: unanswered)).questionnaire)
            XCTAssertEqual(recap.items.map { $0.answer(for: recap.outcome) }, [.unanswered(label)])
        }

        // The recap survives the chat cache's encode/decode round trip.
        let roundTripped = try JSONDecoder().decode(AidenAgentStep.self, from: JSONEncoder().encode(step))
        XCTAssertEqual(roundTripped.questionnaire, recap)
    }

    func testMalformedOrMisplacedQuestionnaireRecapIsDroppedButTheStepStillDecodes() throws {
        func item(_ kind: String, _ answers: String, question: String = "Which database?", header: String = "Database") -> String {
            #"{"question":"\#(question)","header":"\#(header)","kind":"\#(kind)","answers":\#(answers)}"#
        }
        func recap(_ items: [String], outcome: String = "answered", version: Int = 1) -> String {
            #"{"version":\#(version),"outcome":"\#(outcome)","items":[\#(items.joined(separator: ","))]}"#
        }
        let invalidRecaps: [(String, String)] = [
            ("no items", recap([])),
            ("five items", recap(Array(repeating: item("skipped", "[]"), count: 5))),
            ("unknown version", recap([item("option", #"["Postgres"]"#)], version: 2)),
            ("unknown outcome", recap([item("skipped", "[]")], outcome: "cancelled")),
            ("unknown kind", recap([item("ranked", #"["Postgres"]"#)])),
            ("option with two answers", recap([item("option", #"["Postgres","MySQL"]"#)])),
            ("multi with no answers", recap([item("multi", "[]")])),
            ("multi with six answers", recap([item("multi", #"["a","b","c","d","e","f"]"#)])),
            ("multi with duplicates", recap([item("multi", #"["US","US"]"#)])),
            ("custom over 1000 characters", recap([item("custom", #"["\#(String(repeating: "a", count: 1_001))"]"#)])),
            ("option label over 60 characters", recap([item("option", #"["\#(String(repeating: "b", count: 61))"]"#)])),
            ("skipped with an answer", recap([item("skipped", #"["Postgres"]"#)])),
            ("answer on a dismissed card", recap([item("option", #"["Postgres"]"#)], outcome: "dismissed")),
            ("answer on an expired card", recap([item("custom", #"["Later"]"#)], outcome: "expired")),
            ("blank question", recap([item("skipped", "[]", question: "  ")])),
            ("header over 16 characters", recap([item("skipped", "[]", header: String(repeating: "h", count: 17))])),
            ("control character in question", recap([item("skipped", "[]", question: #"Which\u0007database?"#)])),
            ("not an object", #""answered""#),
        ]
        for (name, invalid) in invalidRecaps {
            let step = try decodeQuestionnaireStep(questionnaireStepJSON(id: 3, questionnaire: invalid))
            XCTAssertNil(step.questionnaire, name)
            XCTAssertFalse(step.isQuestionnaire, name)
            XCTAssertEqual(step.id, "tool-3", name)
            XCTAssertEqual(step.toolName, "ask_user_question", name)
        }

        // Boundary values the host accepts still decode.
        let boundary = recap([
            item("custom", #"["\#(String(repeating: "😀", count: 1_000))"]"#, header: String(repeating: "h", count: 16)),
            item("multi", #"["a","b","c","d","e"]"#),
            item("option", #"["\#(String(repeating: "b", count: 60))"]"#, question: #"Line one\nline two"#),
            item("skipped", "[]"),
        ])
        XCTAssertEqual(try decodeQuestionnaireStep(questionnaireStepJSON(id: 1, questionnaire: boundary)).questionnaire?.items.count, 4)

        let valid = recap([item("option", #"["Postgres"]"#)])
        XCTAssertNil(try decodeQuestionnaireStep(questionnaireStepJSON(id: 1, toolName: "read_file", questionnaire: valid)).questionnaire)
        XCTAssertNil(try decodeQuestionnaireStep(questionnaireStepJSON(id: 1, status: "running", questionnaire: valid)).questionnaire)
        XCTAssertNil(try decodeQuestionnaireStep(questionnaireStepJSON(id: 1, status: "cancelled", questionnaire: valid)).questionnaire)
        XCTAssertNil(try decodeQuestionnaireStep(questionnaireStepJSON(id: 1, questionnaire: nil)).questionnaire)
    }

    func testChronologicalProjectionGivesQuestionnaireItsOwnRowOutsideActivity() throws {
        let recap = #"{"version":1,"outcome":"answered","items":[{"question":"Which database?","header":"Database","kind":"option","answers":["Postgres"]}]}"#
        let steps = [
            questionnaireStepJSON(id: 1, toolName: "read_file", contentOffset: 7, questionnaire: nil),
            questionnaireStepJSON(id: 2, contentOffset: 7, questionnaire: recap),
            questionnaireStepJSON(id: 3, toolName: "grep", contentOffset: 7, questionnaire: nil),
        ]
        let timeline = try JSONDecoder().decode(AidenGenerationTimeline.self, from: Data(
            #"{"version":3,"generationId":"stream-1","status":"completed","startedAt":1000,"finishedAt":2000,"steps":[\#(steps.joined(separator: ","))]}"#.utf8
        ))
        let rows = try XCTUnwrap(AidenChronologicalProjection.rows(text: "Before.After.", reasoning: "", timeline: timeline))
        XCTAssertEqual(rows.map(\.kind), [.text, .tool, .questionnaire, .tool, .text])
        XCTAssertEqual(rows.map { $0.steps.map(\.id) }, [[], ["tool-1"], ["tool-2"], ["tool-3"], []])
        XCTAssertEqual(rows.map(\.text), ["Before.", "", "", "", "After."])
        XCTAssertEqual(rows[2].steps.first?.questionnaire?.items.first?.answers, ["Postgres"])

        // Fallback transcripts list the recap separately and leave it out of the activity feed and its tally.
        XCTAssertEqual(AidenAgentActivityPresentation.activitySteps(timeline, reasoningVisible: false).map(\.id), ["tool-1", "tool-3"])
        XCTAssertEqual(AidenAgentActivityPresentation.questionnaireSteps(timeline).map(\.id), ["tool-2"])
        XCTAssertEqual(AidenAgentActivityPresentation.summary(timeline), "Explored 1 file, 1 search")

        // A stopped questionnaire carries no recap and stays an ordinary activity line.
        let stopped = try JSONDecoder().decode(AidenGenerationTimeline.self, from: Data(
            #"{"version":3,"generationId":"stream-2","status":"cancelled","startedAt":1000,"finishedAt":2000,"steps":[\#(questionnaireStepJSON(id: 1, status: "cancelled", contentOffset: 7, questionnaire: nil))]}"#.utf8
        ))
        XCTAssertEqual(
            AidenChronologicalProjection.rows(text: "Before.After.", reasoning: "", timeline: stopped)?.map(\.kind),
            [.text, .tool, .text]
        )
        XCTAssertTrue(AidenAgentActivityPresentation.questionnaireSteps(stopped).isEmpty)
        XCTAssertEqual(AidenAgentActivityPresentation.summary(stopped), "1 tool call")

        // Live tool rows show only until the timeline accounts for a call; a
        // recap card stands in for its question, so the row is not repeated.
        let liveTools = [AidenLiveTool(id: "tool_1", name: "ask_user_question", status: "succeeded")]
        let recapOnly = try JSONDecoder().decode(AidenGenerationTimeline.self, from: Data(
            #"{"version":3,"generationId":"stream-3","status":"running","startedAt":1000,"steps":[\#(questionnaireStepJSON(id: 1, contentOffset: 7, questionnaire: recap))]}"#.utf8
        ))
        XCTAssertFalse(AidenAgentActivityPresentation.showsLiveToolRows(liveTools, timeline: recapOnly, reasoningVisible: true))
        XCTAssertFalse(AidenAgentActivityPresentation.showsLiveToolRows(liveTools, timeline: stopped, reasoningVisible: false))
        XCTAssertTrue(AidenAgentActivityPresentation.showsLiveToolRows(liveTools, timeline: nil, reasoningVisible: true))
        XCTAssertFalse(AidenAgentActivityPresentation.showsLiveToolRows([], timeline: nil, reasoningVisible: true))
    }

    func testLiveReasoningLineIsTheLatestFinishedSentenceNeverTheUnfinishedTail() {
        let line = AidenAgentActivityPresentation.latestReasoningLine
        XCTAssertEqual(line(""), "")
        XCTAssertEqual(line("Still forming the first thought"), "")
        XCTAssertEqual(line("Read the diff. Then group the"), "Read the diff.")
        XCTAssertEqual(line("Read the diff. Group the hunks by story! Check the style? "), "Check the style?")
        // A sentence is finished only once whitespace follows its punctuation.
        XCTAssertEqual(line("Read the diff. Group by story."), "Read the diff.")
        XCTAssertEqual(line(#"He said "stage it first." Then "#), #"He said "stage it first.""#)
        // Decimals and versions do not end a sentence.
        XCTAssertEqual(line("Pin v4.1 before 2.5 ships. And"), "Pin v4.1 before 2.5 ships.")
    }

    func testLiveReasoningLineCountsFinishedLinesAndDropsMarkdownMarkers() {
        let line = AidenAgentActivityPresentation.latestReasoningLine
        XCTAssertEqual(line("**Mapping hunk boundaries**\n\nREADME has"), "Mapping hunk boundaries")
        XCTAssertEqual(line("## Plan the split\nStart"), "Plan the split")
        XCTAssertEqual(line("- Stage `hunk 1` with the fix\n"), "Stage hunk 1 with the fix")
        XCTAssertEqual(line("1. Check   the build\n\n\n"), "Check the build")
        // Blank lines and bare markers never become the line.
        XCTAssertEqual(line("Read the diff.\n\n**\n\n"), "Read the diff.")
        // A Windows line break ends a line like a bare newline does.
        XCTAssertEqual(line("Plan the split\r\nStart"), "Plan the split")
    }

    private func extractStepJSON(
        id: Int,
        toolName: String = "web_fetch",
        status: String = "completed",
        contentOffset: Int = 0,
        extraction: String?
    ) -> String {
        let recap = extraction.map { #","extraction":\#($0)"# } ?? ""
        return #"{"id":"tool-\#(id)","order":\#(id - 1),"kind":"tool","toolCallId":"call-\#(id)","toolName":"\#(toolName)","label":"Fetch web page","status":"\#(status)","startedAt":1000,"updatedAt":1100,"finishedAt":1100,"contentOffset":\#(contentOffset),"detail":"acme.example"\#(recap)}"#
    }

    private func extractRecapJSON(_ fields: [String], extra: String = "") -> String {
        #"{"version":1,"host":"acme.example","cut":false\#(extra),"fields":[\#(fields.joined(separator: ","))]}"#
    }

    private let extractedPrice = #"{"name":"pro_monthly","status":"extracted","value":"20","confidence":0.97,"sourceLine":"Pro is $20 per month."}"#

    func testWebExtractRecapDecodesExtractedUncertainAndAbsentValues() throws {
        let recap = extractRecapJSON([
            extractedPrice,
            #"{"name":"team_yearly","status":"uncertain","value":"1399","confidence":0.92,"notFound":true}"#,
            #"{"name":"seats","status":"uncertain","value":"50","confidence":0.4,"sourceLine":"Up to 50 seats."}"#,
            #"{"name":"enterprise","status":"null"}"#,
        ])
        let step = try decodeQuestionnaireStep(extractStepJSON(id: 1, extraction: recap))
        let extraction = try XCTUnwrap(step.extraction)
        XCTAssertEqual(extraction.host, "acme.example")
        XCTAssertEqual(extraction.fields.map(\.status), [.extracted, .uncertain, .uncertain, .absent])
        XCTAssertEqual(extraction.fields.map(\.label), ["pro monthly", "team yearly", "seats", "enterprise"])
        XCTAssertEqual(extraction.fields[0].sourceLine, "Pro is $20 per month.")
        XCTAssertEqual(extraction.fields[1].notFound, true)
        XCTAssertNil(extraction.fields[1].sourceLine)
        XCTAssertNil(extraction.fields[3].value)
        // The step is still an activity line, not a questionnaire.
        XCTAssertFalse(step.isQuestionnaire)

        // A failed extraction carries its reason and no fields.
        let failed = try XCTUnwrap(try decodeQuestionnaireStep(
            extractStepJSON(id: 1, extraction: extractRecapJSON([], extra: #","error":"quota""#))
        ).extraction)
        XCTAssertEqual(failed.error, .quota)
        XCTAssertEqual(failed.error?.message, "the extraction model is rate-limited or out of quota")

        // The recap survives the chat cache's encode/decode round trip.
        let roundTripped = try JSONDecoder().decode(AidenAgentStep.self, from: JSONEncoder().encode(step))
        XCTAssertEqual(roundTripped.extraction, extraction)
    }

    func testWebExtractCompleteSupportAndUncitableGuessSurviveCache() throws {
        let recap = extractRecapJSON([
            #"{"name":"destination","status":"extracted","value":"New York","confidence":0.99,"sourceLine":"Ship: New York"}"#,
            #"{"name":"cities","status":"extracted","value":"[\"New York\",\"Paris\"]","confidence":0.99,"sourceLine":"New York … Paris"}"#,
            #"{"name":"oversized","status":"uncertain","value":"A long matched value…","confidence":0.99}"#,
        ])
        let step = try decodeQuestionnaireStep(extractStepJSON(id: 1, extraction: recap))
        let cached = try JSONDecoder().decode(AidenAgentStep.self, from: JSONEncoder().encode(step))
        let fields = try XCTUnwrap(cached.extraction).fields
        XCTAssertEqual(fields.map(\.status), [.extracted, .extracted, .uncertain])
        XCTAssertEqual(fields[0].sourceLine, "Ship: New York")
        XCTAssertEqual(fields[1].sourceLine, "New York … Paris")
        XCTAssertNil(fields[2].sourceLine)
        XCTAssertNil(fields[2].notFound, "A value too long to cite is not a missing value")
    }

    func testWebExtractCitationBudgetCountsUnicodeScalars() throws {
        for (source, accepted) in [
            (String(repeating: "😀", count: 200), true),
            (String(repeating: "😀", count: 201), false),
            (String(repeating: "e\u{0301}", count: 101), false),
        ] {
            let recap = extractRecapJSON([
                #"{"name":"symbols","status":"extracted","value":"shown","confidence":0.99,"sourceLine":"\#(source)"}"#,
            ])
            let step = try decodeQuestionnaireStep(extractStepJSON(id: 1, extraction: recap))
            let cached = try JSONDecoder().decode(AidenAgentStep.self, from: JSONEncoder().encode(step))
            XCTAssertEqual(cached.extraction != nil, accepted)
            if accepted { XCTAssertEqual(cached.extraction?.fields[0].sourceLine, source) }
        }
    }

    func testMalformedOrMisplacedWebExtractRecapIsDroppedButTheStepStillDecodes() throws {
        let invalidRecaps: [(String, String)] = [
            ("no fields and no error", extractRecapJSON([])),
            ("an error with fields", extractRecapJSON([extractedPrice], extra: #","error":"quota""#)),
            ("unknown error", extractRecapJSON([], extra: #","error":"teapot""#)),
            ("seventeen fields", extractRecapJSON((0..<17).map { #"{"name":"f\#($0)","status":"null"}"# })),
            ("duplicate names", extractRecapJSON([extractedPrice, extractedPrice])),
            ("extracted without its page line", extractRecapJSON([#"{"name":"pro","status":"extracted","value":"20","confidence":0.9}"#])),
            ("extracted marked not found", extractRecapJSON([#"{"name":"pro","status":"extracted","value":"20","confidence":0.9,"sourceLine":"Pro is $20.","notFound":true}"#])),
            ("absent with a value", extractRecapJSON([#"{"name":"pro","status":"null","value":"20"}"#])),
            ("notFound false", extractRecapJSON([#"{"name":"pro","status":"uncertain","notFound":false}"#])),
            ("confidence above one", extractRecapJSON([#"{"name":"pro","status":"uncertain","confidence":1.2}"#])),
            ("field name with a space", extractRecapJSON([#"{"name":"pro monthly","status":"null"}"#])),
            ("field name starting with a digit", extractRecapJSON([#"{"name":"1price","status":"null"}"#])),
            ("newline in a source line", extractRecapJSON([#"{"name":"pro","status":"uncertain","sourceLine":"Pro is\n$20"}"#])),
            ("double space in a value", extractRecapJSON([#"{"name":"pro","status":"uncertain","value":"20  USD"}"#])),
            ("no-break space in a value", extractRecapJSON([#"{"name":"pro","status":"uncertain","value":"20 USD"}"#])),
            ("value over 200 characters", extractRecapJSON([#"{"name":"pro","status":"uncertain","value":"\#(String(repeating: "9", count: 201))"}"#])),
            ("null value", extractRecapJSON([#"{"name":"pro","status":"uncertain","value":null}"#])),
            ("unknown status", extractRecapJSON([#"{"name":"pro","status":"maybe"}"#])),
            ("unknown version", #"{"version":2,"host":"acme.example","cut":false,"fields":[\#(extractedPrice)]}"#),
            ("not an object", #""acme.example""#),
        ]
        for (name, invalid) in invalidRecaps {
            let step = try decodeQuestionnaireStep(extractStepJSON(id: 3, extraction: invalid))
            XCTAssertNil(step.extraction, name)
            XCTAssertEqual(step.id, "tool-3", name)
            XCTAssertEqual(step.toolName, "web_fetch", name)
        }

        // Boundary values the host accepts still decode.
        let boundary = extractRecapJSON((0..<16).map { index in
            index == 0
                ? #"{"name":"pro","status":"uncertain","value":"\#(String(repeating: "😀", count: 200))"}"#
                : #"{"name":"f\#(index)","status":"null"}"#
        })
        XCTAssertEqual(try decodeQuestionnaireStep(extractStepJSON(id: 1, extraction: boundary)).extraction?.fields.count, 16)

        let valid = extractRecapJSON([extractedPrice])
        XCTAssertNil(try decodeQuestionnaireStep(extractStepJSON(id: 1, toolName: "web_search", extraction: valid)).extraction)
        XCTAssertNil(try decodeQuestionnaireStep(extractStepJSON(id: 1, status: "running", extraction: valid)).extraction)
        XCTAssertNil(try decodeQuestionnaireStep(extractStepJSON(id: 1, status: "failed", extraction: valid)).extraction)
    }

    func testChronologicalProjectionShowsExtractedValuesAfterTheLineThatReadThem() throws {
        let recap = extractRecapJSON([extractedPrice])
        let steps = [
            questionnaireStepJSON(id: 1, toolName: "web_search", contentOffset: 7, questionnaire: nil),
            extractStepJSON(id: 2, contentOffset: 7, extraction: recap),
            questionnaireStepJSON(id: 3, toolName: "read_file", contentOffset: 7, questionnaire: nil),
        ]
        let timeline = try JSONDecoder().decode(AidenGenerationTimeline.self, from: Data(
            #"{"version":3,"generationId":"stream-1","status":"completed","startedAt":1000,"finishedAt":2000,"steps":[\#(steps.joined(separator: ","))]}"#.utf8
        ))
        let rows = try XCTUnwrap(AidenChronologicalProjection.rows(text: "Before.After.", reasoning: "", timeline: timeline))
        XCTAssertEqual(rows.map(\.kind), [.text, .tool, .extraction, .text])
        XCTAssertEqual(rows.map { $0.steps.map(\.id) }, [[], ["tool-1", "tool-2", "tool-3"], ["tool-2"], []])
        XCTAssertEqual(Set(rows.map(\.id)).count, rows.count, "Row identities must stay unique for ForEach.")
        XCTAssertEqual(rows[2].steps.first?.extraction?.fields.first?.value, "20")

        // The page read stays in the activity feed and its tally; fallback
        // transcripts list its values after the feed.
        XCTAssertEqual(AidenAgentActivityPresentation.activitySteps(timeline, reasoningVisible: false).map(\.id), ["tool-1", "tool-2", "tool-3"])
        XCTAssertEqual(AidenAgentActivityPresentation.extractionSteps(timeline).map(\.id), ["tool-2"])
        XCTAssertEqual(AidenAgentActivityPresentation.summary(timeline), "Explored 1 file, 1 web search, 1 web page")
        XCTAssertEqual(AidenAgentActivityPresentation.line(for: timeline.steps[1]), "Fetched web page acme.example")
    }

    // MARK: Browser recordings (contract revision 46)

    private static let fixtureRecordingID = "recording-0f1e2d3c-4b5a-4678-9abc-def012345678"

    private func recordingStepJSON(
        id: Int,
        toolName: String = "browser_recording_stop",
        status: String = "completed",
        contentOffset: Int = 0,
        recording: String?
    ) -> String {
        let recap = recording.map { #","recording":\#($0)"# } ?? ""
        return #"{"id":"tool-\#(id)","order":\#(id - 1),"kind":"tool","toolCallId":"call-\#(id)","toolName":"\#(toolName)","label":"Stop browser recording","status":"\#(status)","startedAt":1000,"updatedAt":1100,"finishedAt":1100,"contentOffset":\#(contentOffset)\#(recap)}"#
    }

    private func recordingRecapJSON(
        id: String = AidenChatTests.fixtureRecordingID,
        mimeType: String = #""video/mp4""#,
        durationMs: String = "12400",
        sizeBytes: String = "1048576",
        extra: String = ""
    ) -> String {
        #"{"id":"\#(id)","mimeType":\#(mimeType),"durationMs":\#(durationMs),"sizeBytes":\#(sizeBytes)\#(extra)}"#
    }

    func testBrowserRecordingStepFromTheSharedFixtureDecodesAndRoundTrips() throws {
        let url = try XCTUnwrap(Bundle(for: Self.self).url(forResource: "contract", withExtension: "json"))
        let root = try XCTUnwrap(JSONSerialization.jsonObject(with: Data(contentsOf: url)) as? [String: Any])
        let section = try XCTUnwrap(root["browserRecordings"] as? [String: Any])
        let rawStep = try XCTUnwrap(section["step"] as? [String: Any])
        let rawRecording = try XCTUnwrap(rawStep["recording"] as? [String: Any])

        let step = try JSONDecoder().decode(AidenAgentStep.self, from: JSONSerialization.data(withJSONObject: rawStep))
        let recording = try XCTUnwrap(step.recording)
        XCTAssertEqual(recording.id, rawRecording["id"] as? String)
        XCTAssertEqual(recording.mimeType, .mp4)
        XCTAssertEqual(recording.durationMs, rawRecording["durationMs"] as? Int)
        XCTAssertEqual(recording.sizeBytes, rawRecording["sizeBytes"] as? Int)
        XCTAssertTrue(recording.playsOnPhone)
        // 12.4 s of 1 MiB reads as the desktop card shows it.
        XCTAssertEqual(recording.durationLabel, "0:12")
        XCTAssertEqual(recording.sizeLabel, "1.0 MB")
        XCTAssertEqual(recording.accessibilityLabel, "Browser recording, 0:12")
        // The fixture's route names the same chat-relative recording.
        XCTAssertEqual(section["recordingPath"] as? String, "/chats/chat_fixture_01/recordings/\(recording.id)")
        // The stop step stays an ordinary activity line, not a questionnaire or extract.
        XCTAssertFalse(step.isQuestionnaire)
        XCTAssertNil(step.extraction)

        // The chat cache writes the recap back with exactly the keys the Mac sent.
        let reencoded = try XCTUnwrap(JSONSerialization.jsonObject(with: JSONEncoder().encode(step)) as? [String: Any])
        let reencodedRecording = try XCTUnwrap(reencoded["recording"] as? [String: Any])
        XCTAssertEqual(NSDictionary(dictionary: reencodedRecording), NSDictionary(dictionary: rawRecording))
        XCTAssertEqual(try JSONDecoder().decode(AidenAgentStep.self, from: JSONEncoder().encode(step)).recording, recording)
    }

    func testMalformedOrMisplacedBrowserRecordingIsDroppedButTheStepStillDecodes() throws {
        let invalidRecaps: [(String, String)] = [
            ("an extra key", recordingRecapJSON(extra: #","path":"/Users/me/rec.mp4""#)),
            ("no size", #"{"id":"\#(Self.fixtureRecordingID)","mimeType":"video/mp4","durationMs":12400}"#),
            ("uppercase hex", recordingRecapJSON(id: "recording-0F1E2D3C-4B5A-4678-9ABC-DEF012345678")),
            ("another prefix", recordingRecapJSON(id: "capture-0f1e2d3c-4b5a-4678-9abc-def012345678")),
            ("a path in the id", recordingRecapJSON(id: "recording-../../0f1e2d3c-4b5a-4678-9abc-def0123")),
            ("a short id", recordingRecapJSON(id: "recording-0f1e2d3c")),
            ("QuickTime", recordingRecapJSON(mimeType: #""video/quicktime""#)),
            ("a negative length", recordingRecapJSON(durationMs: "-1")),
            ("a length over six minutes", recordingRecapJSON(durationMs: "360001")),
            ("a fractional length", recordingRecapJSON(durationMs: "12400.5")),
            ("a length as text", recordingRecapJSON(durationMs: #""12400""#)),
            ("an empty file", recordingRecapJSON(sizeBytes: "0")),
            ("a file over 128 MiB", recordingRecapJSON(sizeBytes: "134217729")),
            ("a null size", recordingRecapJSON(sizeBytes: "null")),
            ("not an object", #""recording""#),
        ]
        for (name, invalid) in invalidRecaps {
            let step = try decodeQuestionnaireStep(recordingStepJSON(id: 3, recording: invalid))
            XCTAssertNil(step.recording, name)
            XCTAssertEqual(step.id, "tool-3", name)
            XCTAssertEqual(step.toolName, "browser_recording_stop", name)
        }

        // Boundary values the desktop parser accepts still decode.
        let boundaries = [
            recordingRecapJSON(durationMs: "0", sizeBytes: "1"),
            recordingRecapJSON(durationMs: "360000", sizeBytes: "134217728"),
            recordingRecapJSON(mimeType: #""video/webm""#),
        ]
        for boundary in boundaries {
            XCTAssertNotNil(try decodeQuestionnaireStep(recordingStepJSON(id: 1, recording: boundary)).recording, boundary)
        }

        // A recap only belongs on a completed stop step.
        let valid = recordingRecapJSON()
        XCTAssertNil(try decodeQuestionnaireStep(recordingStepJSON(id: 1, toolName: "browser_recording_start", recording: valid)).recording)
        XCTAssertNil(try decodeQuestionnaireStep(recordingStepJSON(id: 1, status: "running", recording: valid)).recording)
        XCTAssertNil(try decodeQuestionnaireStep(recordingStepJSON(id: 1, status: "failed", recording: valid)).recording)
    }

    func testBrowserRecordingLabelsMatchTheDesktopCard() {
        func recording(durationMs: Int = 0, sizeBytes: Int = 1, mimeType: AidenBrowserRecordingRecap.MimeType = .mp4) -> AidenBrowserRecordingRecap {
            AidenBrowserRecordingRecap(id: Self.fixtureRecordingID, mimeType: mimeType, durationMs: durationMs, sizeBytes: sizeBytes)
        }
        // M:SS, rounded to the nearest second, half up.
        let durations: [(Int, String)] = [
            (0, "0:00"), (499, "0:00"), (500, "0:01"), (7_000, "0:07"),
            (59_499, "0:59"), (59_500, "1:00"), (90_000, "1:30"), (360_000, "6:00"),
        ]
        for (milliseconds, label) in durations {
            XCTAssertEqual(recording(durationMs: milliseconds).durationLabel, label, "\(milliseconds) ms")
        }
        // KB below 1 MiB (never 0 KB), MB with one decimal at or above it.
        let sizes: [(Int, String)] = [
            (1, "1 KB"), (511, "1 KB"), (1_536, "2 KB"), (655_360, "640 KB"), (1_048_575, "1024 KB"),
            (1_048_576, "1.0 MB"), (1_310_720, "1.3 MB"), (1_258_291, "1.2 MB"), (134_217_728, "128.0 MB"),
        ]
        for (bytes, label) in sizes {
            XCTAssertEqual(recording(sizeBytes: bytes).sizeLabel, label, "\(bytes) bytes")
        }
        // Only MP4 plays on the phone; a WebM fallback is watched on the Mac.
        XCTAssertTrue(recording().playsOnPhone)
        XCTAssertFalse(recording(mimeType: .webm).playsOnPhone)
    }

    func testChronologicalProjectionShowsARecordingAfterTheLineThatStoppedIt() throws {
        let steps = [
            questionnaireStepJSON(id: 1, toolName: "browser_navigate", contentOffset: 7, questionnaire: nil),
            recordingStepJSON(id: 2, contentOffset: 7, recording: recordingRecapJSON()),
            questionnaireStepJSON(id: 3, toolName: "read_file", contentOffset: 7, questionnaire: nil),
        ]
        let timeline = try JSONDecoder().decode(AidenGenerationTimeline.self, from: Data(
            #"{"version":3,"generationId":"stream-1","status":"completed","startedAt":1000,"finishedAt":2000,"steps":[\#(steps.joined(separator: ","))]}"#.utf8
        ))
        let rows = try XCTUnwrap(AidenChronologicalProjection.rows(text: "Before.After.", reasoning: "", timeline: timeline))
        XCTAssertEqual(rows.map(\.kind), [.text, .tool, .recording, .text])
        XCTAssertEqual(rows.map { $0.steps.map(\.id) }, [[], ["tool-1", "tool-2", "tool-3"], ["tool-2"], []])
        XCTAssertEqual(Set(rows.map(\.id)).count, rows.count, "Row identities must stay unique for ForEach.")
        XCTAssertEqual(rows[2].steps.first?.recording?.id, Self.fixtureRecordingID)

        // The stop stays in the activity feed; fallback transcripts list the card after it.
        XCTAssertEqual(AidenAgentActivityPresentation.activitySteps(timeline, reasoningVisible: false).map(\.id), ["tool-1", "tool-2", "tool-3"])
        XCTAssertEqual(AidenAgentActivityPresentation.recordingSteps(timeline).map(\.id), ["tool-2"])
        XCTAssertEqual(AidenAgentActivityPresentation.extractionSteps(timeline), [])

        // An extract and a recording in one group each follow it, in timeline order.
        let mixedSteps = [
            recordingStepJSON(id: 1, contentOffset: 7, recording: recordingRecapJSON()),
            extractStepJSON(id: 2, contentOffset: 7, extraction: extractRecapJSON([extractedPrice])),
        ]
        let mixed = try JSONDecoder().decode(AidenGenerationTimeline.self, from: Data(
            #"{"version":3,"generationId":"stream-2","status":"completed","startedAt":1000,"finishedAt":2000,"steps":[\#(mixedSteps.joined(separator: ","))]}"#.utf8
        ))
        let mixedRows = try XCTUnwrap(AidenChronologicalProjection.rows(text: "Before.After.", reasoning: "", timeline: mixed))
        XCTAssertEqual(mixedRows.map(\.kind), [.text, .tool, .recording, .extraction, .text])
    }

    func testBrowserRecordingFailuresTellAGoneRecordingFromOtherFailures() throws {
        let envelope = try AidenRemoteJSONDecoder.decode(
            AidenRemoteErrorEnvelope.self,
            from: Data(#"{"error":{"code":"not_found","message":"This recording is no longer on the computer.","requestId":"request-1","retryable":false}}"#.utf8)
        )
        XCTAssertEqual(AidenBrowserRecordingLoad.failure(after: AidenRemoteClientError.server(statusCode: 404, body: envelope.error)), .missing)
        XCTAssertEqual(AidenBrowserRecordingLoad.failure(after: AidenRemoteClientError.unexpectedStatus(404)), .missing)
        XCTAssertEqual(AidenBrowserRecordingLoad.failure(after: AidenRemoteClientError.server(statusCode: 503, body: envelope.error)), .failed)
        XCTAssertEqual(AidenBrowserRecordingLoad.failure(after: AidenRemoteClientError.invalidResponse), .failed)
        XCTAssertEqual(AidenBrowserRecordingLoad.failure(after: URLError(.notConnectedToInternet)), .failed)
        XCTAssertNotEqual(AidenBrowserRecordingLoad.missingMessage, AidenBrowserRecordingLoad.failedMessage)
    }

    func testBrowserRecordingFilesAreIndependentForEachPlayAndRemovedSeparately() throws {
        let root = FileManager.default.temporaryDirectory.appending(path: "aiden-recording-file-\(UUID())", directoryHint: .isDirectory)
        defer { try? FileManager.default.removeItem(at: root) }
        let video = Data([0, 0, 0, 24, 0x66, 0x74, 0x79, 0x70, 0x69, 0x73, 0x6F, 0x6D])
        let mp4 = AidenBrowserRecordingRecap(id: Self.fixtureRecordingID, mimeType: .mp4, durationMs: 1_000, sizeBytes: video.count)
        let file = try AidenBrowserRecordingFile.write(video, for: mp4, in: root)
        XCTAssertEqual(file.deletingLastPathComponent().path, AidenBrowserRecordingFile.directory(in: root).path)
        XCTAssertEqual(file.pathExtension, "mp4")
        XCTAssertEqual(try Data(contentsOf: file), video)
        let otherBytes = video + Data([7])
        let other = try AidenBrowserRecordingFile.write(otherBytes, for: mp4, in: root)
        XCTAssertNotEqual(file, other, "two Plays of the same recording must never share a player file")
        XCTAssertEqual(try Data(contentsOf: file), video, "the second Play does not overwrite the first")
        AidenBrowserRecordingFile.remove(file)
        XCTAssertFalse(FileManager.default.fileExists(atPath: file.path))
        XCTAssertEqual(try Data(contentsOf: other), otherBytes, "closing one player preserves the other")

        let webm = AidenBrowserRecordingRecap(id: Self.fixtureRecordingID, mimeType: .webm, durationMs: 1_000, sizeBytes: 4)
        XCTAssertEqual(AidenBrowserRecordingFile.url(for: webm, in: root).pathExtension, "webm")

        // An id the recorder never names is never written.
        let escaping = AidenBrowserRecordingRecap(id: "../recording", mimeType: .mp4, durationMs: 1_000, sizeBytes: video.count)
        XCTAssertThrowsError(try AidenBrowserRecordingFile.write(video, for: escaping, in: root))
        XCTAssertThrowsError(try AidenBrowserRecordingFile.write(Data(), for: mp4, in: root))
    }

    func testProgressPresentationFiltersDeletedTasksAndUsesVisibleOrderForActiveStep() throws {
        let progress = try AidenRemoteJSONDecoder.decode(
            AidenRemoteChatTaskProgress.self,
            from: Data(
                """
                {"version":1,"chatId":"chat-1","availability":"ready","epoch":"epoch-1","revision":4,"updatedAt":"2026-09-14T12:00:00Z","tasks":[
                  {"id":10,"subject":"Finished first","status":"completed"},
                  {"id":20,"subject":"Pending second","status":"pending"},
                  {"id":30,"subject":"Active third","status":"in_progress","activeForm":"Working third"},
                  {"id":40,"subject":"Removed fourth","status":"deleted"}
                ]}
                """.utf8
            )
        )

        XCTAssertEqual(AidenProgressPresentation.visibleTasks(progress).map(\.id), [10, 20, 30])
        XCTAssertEqual(AidenProgressPresentation.completedTaskCount(progress), 1)
        XCTAssertEqual(AidenProgressPresentation.remainingTaskCount(progress), 2)
        XCTAssertEqual(AidenProgressPresentation.activeTask(progress)?.id, 30)
        XCTAssertTrue(AidenProgressPresentation.showsTaskChip(progress))
    }

    func testProgressCompletionAnnouncementRequiresAnIncompleteToCompletedTransition() throws {
        let incomplete = try AidenRemoteJSONDecoder.decode(
            AidenRemoteChatTaskProgress.self,
            from: Data(
                """
                {"version":1,"chatId":"chat-1","availability":"ready","epoch":"epoch-1","revision":1,"updatedAt":"2026-09-14T12:00:00Z","tasks":[
                  {"id":1,"subject":"First","status":"in_progress","activeForm":"Working first"},
                  {"id":2,"subject":"Second","status":"pending"}
                ]}
                """.utf8
            )
        )
        let complete = try AidenRemoteJSONDecoder.decode(
            AidenRemoteChatTaskProgress.self,
            from: Data(
                """
                {"version":1,"chatId":"chat-1","availability":"ready","epoch":"epoch-1","revision":2,"updatedAt":"2026-09-14T12:01:00Z","tasks":[
                  {"id":1,"subject":"First","status":"completed"},
                  {"id":2,"subject":"Second","status":"completed"}
                ]}
                """.utf8
            )
        )

        XCTAssertTrue(
            AidenProgressPresentation.transitionedToAllTasksCompleted(
                previous: incomplete,
                current: complete
            )
        )
        XCTAssertFalse(
            AidenProgressPresentation.transitionedToAllTasksCompleted(
                previous: nil,
                current: complete
            )
        )
        XCTAssertFalse(
            AidenProgressPresentation.transitionedToAllTasksCompleted(
                previous: complete,
                current: complete
            )
        )
    }

    func testProgressRevisionFenceRejectsLateTurnAndDuplicateSnapshots() {
        XCTAssertFalse(
            AidenProgressPresentation.acceptsSnapshot(
                currentEpoch: "epoch-1",
                currentRevision: 8,
                incomingEpoch: "epoch-1",
                incomingRevision: 8
            )
        )
        XCTAssertFalse(
            AidenProgressPresentation.acceptsSnapshot(
                currentEpoch: "epoch-1",
                currentRevision: 8,
                incomingEpoch: "epoch-1",
                incomingRevision: 7
            )
        )
        XCTAssertTrue(
            AidenProgressPresentation.acceptsSnapshot(
                currentEpoch: "epoch-1",
                currentRevision: 8,
                incomingEpoch: "epoch-1",
                incomingRevision: 9
            )
        )
        XCTAssertTrue(
            AidenProgressPresentation.acceptsSnapshot(
                currentEpoch: "epoch-1",
                currentRevision: 8,
                incomingEpoch: "epoch-2",
                incomingRevision: 1
            )
        )
        XCTAssertTrue(
            AidenProgressPresentation.acceptsSnapshot(
                currentEpoch: nil,
                currentRevision: nil,
                incomingEpoch: "epoch-1",
                incomingRevision: 1
            )
        )
    }

    func testInvalidAgentProjectionStaysReachableWhileUnsupportedRemainsHidden() throws {
        let invalid = try AidenRemoteJSONDecoder.decode(
            AidenRemoteChatAgentRoster.self,
            from: Data(
                #"{"version":1,"chatId":"chat-1","availability":"unavailable","unavailableReason":"invalid_snapshot","epoch":"epoch-1","revision":1,"updatedAt":"2026-09-14T12:00:00Z","agents":[]}"#.utf8
            )
        )
        let unsupported = try AidenRemoteJSONDecoder.decode(
            AidenRemoteChatAgentRoster.self,
            from: Data(
                #"{"version":1,"chatId":"chat-1","availability":"unavailable","unavailableReason":"unsupported","epoch":"epoch-1","revision":1,"updatedAt":"2026-09-14T12:00:00Z","agents":[]}"#.utf8
            )
        )

        XCTAssertTrue(AidenProgressPresentation.showsAgentChip(invalid))
        XCTAssertFalse(AidenProgressPresentation.showsAgentChip(unsupported))
    }

    @MainActor
    func testProgressChipsKeepFullSizeTargetsAndRenderChromeFallbacks() throws {
        let progress = try AidenRemoteJSONDecoder.decode(
            AidenRemoteChatTaskProgress.self,
            from: Data(
                #"{"version":1,"chatId":"chat-1","availability":"ready","epoch":"epoch-1","revision":1,"updatedAt":"2026-09-14T12:00:00Z","tasks":[{"id":1,"subject":"Done","status":"completed"},{"id":2,"subject":"Working","status":"in_progress","activeForm":"Working"}]}"#.utf8
            )
        )
        let roster = try AidenRemoteJSONDecoder.decode(
            AidenRemoteChatAgentRoster.self,
            from: Data(
                #"{"version":1,"chatId":"chat-1","turnId":"turn-1","availability":"ready","epoch":"epoch-1","revision":1,"updatedAt":"2026-09-14T12:00:00Z","agents":[{"agentId":"agent-1","depth":1,"revision":1,"role":"scout","label":"Scouting","taskPreview":"Survey","state":"running","startedAt":"2026-09-14T12:00:00Z","updatedAt":"2026-09-14T12:00:00Z","modelId":"model","turns":1,"tools":1,"tokens":10}]}"#.utf8
            )
        )

        let controls = AidenChatProgressControls(
            taskProgress: progress,
            agentRoster: roster,
            canReadTasks: true,
            canReadAgents: true,
            taskIsStale: false,
            agentIsStale: false,
            isRunning: true,
            openTasks: {},
            openAgents: {}
        )
        let host = UIHostingController(rootView: controls.frame(width: 320))
        let size = host.sizeThatFits(in: CGSize(width: 320, height: 200))
        // Chip buttons keep a 44pt hit target even though the capsule
        // visual stays compact; the row adds its 6pt bottom padding on top.
        XCTAssertGreaterThanOrEqual(size.height, 50)

        // The Reduce Transparency chrome path renders the same chip title and
        // icon through the deterministic override rather than the read-only
        // system environment.
        for reduceTransparency in [true, false] {
            let renderer = ImageRenderer(content:
                AidenProgressChipLabel(
                    systemImage: "checklist",
                    title: "Step 1 of 2 · Working",
                    stale: false,
                    reduceTransparency: reduceTransparency
                )
                .frame(width: 320)
            )
            renderer.scale = 2
            XCTAssertNotNil(renderer.cgImage)
        }
    }

    @MainActor
    func testProgressWaitsOfflineAndOpensOnceWhenNetworkReturns() async throws {
        let path = AidenNetworkAvailability(isNetworkAvailable: false)
        let model = try await makeProgressLifecycleModel(mode: .denied, networkPath: path)
        defer { model.stopProgressObservation(); AidenChatProgressLifecycleURLProtocol.reset() }
        model.startProgressObservation()
        for _ in 0..<20 { await Task.yield() }
        XCTAssertEqual(AidenChatProgressLifecycleURLProtocol.progressRequestCount, 0)
        path.setAvailable(true)
        await model.waitForProgressObservation()
        XCTAssertEqual(AidenChatProgressLifecycleURLProtocol.progressRequestCount, 1)
    }

    @MainActor
    func testProgressObservationReleasesCompletedHandleAndCanRestart() async throws {
        let model = try await makeProgressLifecycleModel(mode: .denied)
        defer {
            model.stopProgressObservation()
            AidenChatProgressLifecycleURLProtocol.reset()
        }

        // Await each observer's own completion instead of polling for a fixed
        // wall-clock budget: a stalled host can deliver the denial long after
        // the request was counted.
        model.startProgressObservation()
        await model.waitForProgressObservation()
        XCTAssertFalse(model.isProgressObservationRunning)
        XCTAssertEqual(AidenChatProgressLifecycleURLProtocol.progressRequestCount, 1)

        // The first observer exited through a completed task body. A later
        // activation must be able to create a fresh observer for the same chat.
        model.startProgressObservation()
        await model.waitForProgressObservation()
        XCTAssertFalse(model.isProgressObservationRunning)
        XCTAssertEqual(AidenChatProgressLifecycleURLProtocol.progressRequestCount, 2)
    }

    @MainActor
    func testCancelledOlderProgressObserverCannotClearNewerHandle() async throws {
        let model = try await makeProgressLifecycleModel(mode: .finite)
        defer {
            model.stopProgressObservation()
            AidenChatProgressLifecycleURLProtocol.reset()
        }

        model.startProgressObservation()
        await waitForProgressRequestCount(1)
        XCTAssertTrue(model.isProgressObservationRunning)

        // The completed SSE response leaves the observer in its reconnect
        // sleep. Cancel that observer and immediately arm a new generation;
        // the old task's completion must not clear the new task handle.
        model.stopProgressObservation()
        model.startProgressObservation()
        await waitForProgressRequestCount(2)
        // The new observer's snapshot clears the stale label; the finished
        // stream that follows restores it while it waits to reconnect.
        try await waitUntil { model.isProgressStale }
        XCTAssertTrue(model.isProgressObservationRunning)
        XCTAssertTrue(model.isProgressStale, "A finished stream should retain a last-known label while reconnecting.")
    }

    @MainActor
    func testChatOpenFetchesTheProgressSnapshotOnceAndReloadsDoNotDuplicateIt() async throws {
        let root = FileManager.default.temporaryDirectory.appending(path: "aiden-progress-once-\(UUID())")
        defer { try? FileManager.default.removeItem(at: root) }
        let model = try await makeProgressLifecycleModel(mode: .open, cache: AidenChatCache(root: root))
        defer {
            model.stopProgressObservation()
            AidenChatProgressLifecycleURLProtocol.reset()
        }

        await model.load()
        XCTAssertEqual(AidenChatProgressLifecycleURLProtocol.agentRequestCount, 1)
        XCTAssertNotNil(model.agentRoster)

        // The observer that load() hands off to opens the live channel, which
        // carries its own initial snapshot, without fetching the roster again.
        await waitForProgressRequestCount(1)
        XCTAssertTrue(model.isProgressObservationRunning)
        XCTAssertEqual(AidenChatProgressLifecycleURLProtocol.agentRequestCount, 1)

        // A pull-to-refresh while the observer owns progress reloads the
        // transcript but leaves progress to that single owner. Keep the live
        // channel open so a legitimate reconnect cannot race these assertions.
        await model.load()
        XCTAssertEqual(AidenChatProgressLifecycleURLProtocol.agentRequestCount, 1)
        XCTAssertEqual(AidenChatProgressLifecycleURLProtocol.progressRequestCount, 1)
    }

    @MainActor
    func testRosterRefreshFailureDoesNotMarkFreshTaskProgressStale() async throws {
        let model = try await makeProgressLifecycleModel(mode: .rosterFailsAfterFirst)
        defer {
            model.stopProgressObservation()
            AidenChatProgressLifecycleURLProtocol.reset()
        }

        model.startProgressObservation()
        await waitForAgentRequestCount(2)
        // The observer opens its next channel only after it has applied that
        // snapshot round, and this mode's second channel stays open.
        await waitForProgressRequestCount(2)

        XCTAssertFalse(model.isTaskProgressStale)
        XCTAssertTrue(model.isAgentRosterStale)
    }

    @MainActor
    func testStoppingARunningAgentAdoptsTheStoppedRosterAndOffersNoFurtherStop() async throws {
        let model = try await makeProgressLifecycleModel(mode: .agentInterrupt)
        defer { AidenChatProgressLifecycleURLProtocol.reset() }

        model.startProgressObservation()
        for _ in 0..<200 where model.agentRoster?.agents.isEmpty != false {
            try await Task.sleep(for: .milliseconds(10))
        }
        model.stopProgressObservation()
        let roster = try XCTUnwrap(model.agentRoster)
        let live = try XCTUnwrap(roster.agents.first { $0.agentId == "agent-live" })
        let done = try XCTUnwrap(roster.agents.first { $0.agentId == "agent-done" })

        XCTAssertTrue(model.canInterruptAgents)
        XCTAssertTrue(model.canInterrupt(live))
        XCTAssertFalse(model.canInterrupt(done), "A finished agent has nothing left to stop.")
        let rejected = await model.interruptAgent(done)
        XCTAssertFalse(rejected)
        XCTAssertTrue(AidenChatProgressLifecycleURLProtocol.agentInterruptPaths.isEmpty)

        let stopped = await model.interruptAgent(live)
        XCTAssertTrue(stopped)
        XCTAssertEqual(
            AidenChatProgressLifecycleURLProtocol.agentInterruptPaths,
            ["POST /api/aiden/v1/chats/chat-progress-lifecycle/agents/agent-live/interrupt"]
        )
        let updated = try XCTUnwrap(model.agentRoster?.agents.first { $0.agentId == "agent-live" })
        XCTAssertEqual(updated.state, .stopped)
        XCTAssertTrue(model.interruptingAgentIds.isEmpty)
        XCTAssertFalse(model.canInterrupt(updated))
        XCTAssertNil(model.presentedError)
    }

    @MainActor
    func testAgentStopIsHiddenWhenTheMacDoesNotAdvertiseInterrupt() async throws {
        let model = try await makeProgressLifecycleModel(mode: .finite)
        defer { AidenChatProgressLifecycleURLProtocol.reset() }
        XCTAssertTrue(model.canReadAgentRoster)
        XCTAssertFalse(model.canInterruptAgents)
    }

    @MainActor
    func testRosterEpochRotationPrunesHistoryAndRejectsSupersededFetch() async throws {
        let model = try await makeProgressLifecycleModel(mode: .rosterEpochRotates)
        defer {
            model.stopProgressObservation()
            AidenChatProgressLifecycleURLProtocol.reset()
        }

        model.startProgressObservation()
        await waitForAgentRequestCount(2)
        try await Task.sleep(for: .milliseconds(150))

        XCTAssertEqual(model.agentRoster?.epoch, "epoch-old")
        XCTAssertTrue(model.historicalAgentRosters.contains { $0.turnId == "turn-current-old" })

        await waitForAgentRequestCount(3)
        try await waitUntil { model.agentRoster?.epoch == "epoch-new" }

        XCTAssertEqual(model.agentRoster?.epoch, "epoch-new")
        XCTAssertTrue(model.historicalAgentRosters.isEmpty)

        await model.loadAgentRoster(turnId: "turn-old")
        XCTAssertTrue(model.historicalAgentRosters.isEmpty)
        XCTAssertFalse(model.availableAgentTurnIds.contains("turn-old"))
    }

    @MainActor
    func testApprovalTapUsesDisplayedIDAndBlocksDuplicateDecisions() async throws {
        try await exerciseControlResponse(stop: false, nextApproval: "approval-current")
    }

    @MainActor
    func testUnknownApprovalResponseRefreshesCurrentRequestWithoutResending() async throws {
        try await exerciseControlResponse(stop: false, nextApproval: "approval-next")
    }

    @MainActor
    func testStopWaitsForHostAndBlocksDuplicateTaps() async throws {
        try await exerciseControlResponse(stop: true, nextApproval: "approval-current")
    }

    @MainActor
    func testLegacyWorkspaceRunStillOffersStop() async throws {
        try await exerciseControlResponse(stop: true, nextApproval: "approval-current", mode: .legacyControls)
    }

    @MainActor
    func testMismatchedStopAcknowledgementShowsFailure() async throws {
        try await exerciseControlResponse(stop: true, nextApproval: "approval-current", mode: .mismatchedStop)
    }

    @MainActor
    func testRevokedInstallationCannotRestoreApprovalAfterLateFailure() async throws {
        try await exerciseControlResponse(stop: false, nextApproval: "approval-current", mode: .revokedControls)
    }

    @MainActor
    func testUnsupportedApprovalCapabilityNeverSendsDecision() async throws {
        try await exerciseControlResponse(stop: false, nextApproval: "approval-current", mode: .unsupportedControls)
    }

    @MainActor
    func testReloadAfterACancelledLoadStillReadsTheTranscript() async throws {
        defer { AidenChatProgressLifecycleURLProtocol.reset() }
        final class Counter: @unchecked Sendable {
            private let lock = NSLock()
            private var value = 0
            func increment() { lock.withLock { value += 1 } }
            var count: Int { lock.withLock { value } }
        }
        let chatReads = Counter()
        let hostChat = #"{"id":"chat-progress-lifecycle","workspaceId":"workspace-1","title":"Progress lifecycle","messages":[],"createdAt":"2026-09-14T12:00:00Z","updatedAt":"2026-09-14T12:00:01Z","revision":"revision-2"}"#
        let model = try await makeProgressLifecycleModel(mode: .denied, responseOverride: { request in
            guard request.url?.path == "/api/aiden/v1/chats/chat-progress-lifecycle" else { return nil }
            chatReads.increment()
            return (200, "application/json", Data(hostChat.utf8))
        })
        let arrived = expectation(description: "first transcript read held")
        AidenChatProgressLifecycleURLProtocol.holdNextRequest(endingIn: "/chats/chat-progress-lifecycle") { arrived.fulfill() }
        // The view's first load, superseded when the Mac finishes connecting.
        let first = Task { await model.reload(observeProgress: false) }
        await fulfillment(of: [arrived], timeout: 5)
        first.cancel()
        let readsBeforeReload = chatReads.count
        let second = Task { await model.reload(observeProgress: false) }
        AidenChatProgressLifecycleURLProtocol.releaseHeldRequest()
        await first.value
        await second.value

        // The superseded read was cancelled; the newer epoch still read again.
        XCTAssertGreaterThan(chatReads.count, readsBeforeReload)
    }

    /// A chat screen that closes while its first transcript read is in flight
    /// cancels that read. A new chat has no messages to show yet, but the
    /// cancelled read isn't a failure to put in front of anyone.
    @MainActor
    func testAScreenClosedDuringTheFirstReadShowsNoError() async throws {
        defer { AidenChatProgressLifecycleURLProtocol.reset() }
        let model = try await makeProgressLifecycleModel(mode: .denied)
        let arrived = expectation(description: "first transcript read held")
        AidenChatProgressLifecycleURLProtocol.holdNextRequest(endingIn: "/chats/chat-progress-lifecycle") { arrived.fulfill() }
        let load = Task { await model.load(observeProgress: false) }
        await fulfillment(of: [arrived], timeout: 5)

        load.cancel()
        await load.value

        XCTAssertTrue(model.chat.messages.isEmpty)
        XCTAssertNil(model.presentedError)
    }

    /// A rejected certificate pin fails the read as `URLError(.cancelled)`
    /// while the screen is still open. That is a failure to show, unlike a
    /// screen closing mid-read.
    @MainActor
    func testARejectedReadOnAnOpenScreenStillShowsAnError() async throws {
        defer { AidenChatProgressLifecycleURLProtocol.reset() }
        let model = try await makeProgressLifecycleModel(mode: .denied, responseOverride: { request in
            guard request.url?.path == "/api/aiden/v1/chats/chat-progress-lifecycle" else { return nil }
            return (AidenChatProgressLifecycleURLProtocol.urlCancelledStatus, "", Data())
        })

        await model.load(observeProgress: false)

        XCTAssertTrue(model.chat.messages.isEmpty)
        XCTAssertNotNil(model.presentedError)
    }

    /// Opening the app from its Live Activity reloads the chat before the
    /// link to the Mac is back, so the approval read fails. The run is still
    /// waiting on the Mac, so the reload once the link is back shows its
    /// Allow and Deny again.
    @MainActor
    func testAnApprovalStillWaitingComesBackAfterAReadFailsWhileReconnecting() async throws {
        let root = FileManager.default.temporaryDirectory.appendingPathComponent(UUID().uuidString)
        defer { try? FileManager.default.removeItem(at: root); AidenChatProgressLifecycleURLProtocol.reset() }
        let cache = AidenChatCache(root: root)
        let model = try await makeProgressLifecycleModel(mode: .controls, cache: cache)
        try await cache.saveActiveStream(.init(deviceId: "device-progress-lifecycle", streamId: "stream-control", turnId: "turn-control", lastSequence: 0), instanceId: "instance-progress-lifecycle", chatId: model.chat.id, chatWriteToken: cache.reserveChatWrite())
        await model.load(observeProgress: false)
        XCTAssertEqual(model.pendingApproval?.id, "approval-current")

        AidenChatProgressLifecycleURLProtocol.failApprovalReads()
        await model.reload(observeProgress: false)
        AidenChatProgressLifecycleURLProtocol.failApprovalReads(false)
        await model.reload(observeProgress: false)

        XCTAssertEqual(model.pendingApproval?.id, "approval-current")
        XCTAssertEqual(model.streamState, .waitingForApproval)
    }

    /// The same reload for a run waiting on a question: a read the Mac never
    /// answered leaves its Reply for the reload once the link is back.
    @MainActor
    func testAQuestionStillWaitingComesBackAfterAReadFailsWhileReconnecting() async throws {
        let root = FileManager.default.temporaryDirectory.appendingPathComponent(UUID().uuidString)
        defer { try? FileManager.default.removeItem(at: root); AidenChatProgressLifecycleURLProtocol.reset() }
        let cache = AidenChatCache(root: root)
        let model = try await makeProgressLifecycleModel(mode: .questions, cache: cache)
        AidenChatProgressLifecycleURLProtocol.resolveApproval()
        try await cache.saveActiveStream(.init(deviceId: "device-progress-lifecycle", streamId: "stream-control", turnId: "turn-control", lastSequence: 0), instanceId: "instance-progress-lifecycle", chatId: model.chat.id, chatWriteToken: cache.reserveChatWrite())
        await model.load(observeProgress: false)
        try await waitUntil { model.pendingQuestion?.id == "question-current" }

        AidenChatProgressLifecycleURLProtocol.failQuestionReads()
        await model.reload(observeProgress: false)
        AidenChatProgressLifecycleURLProtocol.failQuestionReads(false)
        await model.reload(observeProgress: false)

        XCTAssertEqual(model.pendingQuestion?.id, "question-current")
        XCTAssertEqual(model.streamState, .waitingForApproval)
    }

    @MainActor
    func testFallbackDoesNotCoalesceWithPreResponseApprovalState() async throws {
        let root = FileManager.default.temporaryDirectory.appendingPathComponent(UUID().uuidString)
        defer { try? FileManager.default.removeItem(at: root); AidenChatProgressLifecycleURLProtocol.reset() }
        let cache = AidenChatCache(root: root)
        var coordinator: AidenRemoteCoordinator!
        let model = try await makeProgressLifecycleModel(mode: .controls, cache: cache, onCoordinator: { coordinator = $0 })
        try await cache.saveActiveStream(.init(deviceId: "device-progress-lifecycle", streamId: "stream-control", turnId: "turn-control", lastSequence: 0), instanceId: "instance-progress-lifecycle", chatId: model.chat.id, chatWriteToken: cache.reserveChatWrite())
        await model.load(observeProgress: false)
        let context = try coordinator.requestContext(for: "instance-progress-lifecycle")
        let arrived = expectation(description: "pre-response approval read held")
        AidenChatProgressLifecycleURLProtocol.setApprovalID("approval-old")
        AidenChatProgressLifecycleURLProtocol.holdNextRequest(endingIn: "/approval") { arrived.fulfill() }
        let read = Task { await model.restorePendingApproval(streamID: "stream-control", context: context) }
        await fulfillment(of: [arrived], timeout: 5)
        AidenChatProgressLifecycleURLProtocol.setApprovalID("approval-new")
        await model.respondToApproval(.allow, approvalID: "approval-current")
        XCTAssertEqual(model.pendingApproval?.id, "approval-new")
        AidenChatProgressLifecycleURLProtocol.releaseHeldRequest()
        await read.value
        XCTAssertEqual(model.pendingApproval?.id, "approval-new")
    }

    @MainActor
    func testAmbiguousResponseDoesNotSupersedeHeldAuthoritativeApproval() async throws {
        let root = FileManager.default.temporaryDirectory.appendingPathComponent(UUID().uuidString)
        defer { try? FileManager.default.removeItem(at: root); AidenChatProgressLifecycleURLProtocol.reset() }
        let cache = AidenChatCache(root: root)
        var coordinator: AidenRemoteCoordinator!
        let model = try await makeProgressLifecycleModel(mode: .controls, cache: cache, onCoordinator: { coordinator = $0 })
        try await cache.saveActiveStream(.init(deviceId: "device-progress-lifecycle", streamId: "stream-control", turnId: "turn-control", lastSequence: 0), instanceId: "instance-progress-lifecycle", chatId: model.chat.id, chatWriteToken: cache.reserveChatWrite())
        await model.load(observeProgress: false)
        let context = try coordinator.requestContext(for: "instance-progress-lifecycle")
        let responseArrived = expectation(description: "A response held")
        AidenChatProgressLifecycleURLProtocol.holdNextRequest(endingIn: "/respond") { responseArrived.fulfill() }
        let response = Task { await model.respondToApproval(.allow, approvalID: "approval-current") }
        await fulfillment(of: [responseArrived], timeout: 5)
        let releaseResponse = AidenChatProgressLifecycleURLProtocol.takeHeldRequest()
        let readArrived = expectation(description: "authoritative B read held")
        AidenChatProgressLifecycleURLProtocol.setApprovalID("approval-new")
        AidenChatProgressLifecycleURLProtocol.holdNextRequest(endingIn: "/approval") { readArrived.fulfill() }
        let read = Task { await model.restorePendingApproval(streamID: "stream-control", context: context) }
        await fulfillment(of: [readArrived], timeout: 5)
        // Any redundant fallback would fail, but must not supersede this admitted read.
        AidenChatProgressLifecycleURLProtocol.failApprovalReads()
        releaseResponse?()
        await response.value
        AidenChatProgressLifecycleURLProtocol.releaseHeldRequest()
        await read.value
        XCTAssertEqual(model.pendingApproval?.id, "approval-new")
        XCTAssertEqual(model.streamState, .waitingForApproval)
    }

    @MainActor
    func testLatestAdmittedApprovalSnapshotWinsOverOlderCompletion() async throws {
        let root = FileManager.default.temporaryDirectory.appendingPathComponent(UUID().uuidString)
        defer { try? FileManager.default.removeItem(at: root); AidenChatProgressLifecycleURLProtocol.reset() }
        let cache = AidenChatCache(root: root)
        var coordinator: AidenRemoteCoordinator!
        let model = try await makeProgressLifecycleModel(mode: .controls, cache: cache, onCoordinator: { coordinator = $0 })
        try await cache.saveActiveStream(.init(deviceId: "device-progress-lifecycle", streamId: "stream-control", turnId: "turn-control", lastSequence: 0), instanceId: "instance-progress-lifecycle", chatId: model.chat.id, chatWriteToken: cache.reserveChatWrite())
        await model.load(observeProgress: false)
        let context = try coordinator.requestContext(for: "instance-progress-lifecycle")
        let firstArrived = expectation(description: "older approval read held")
        AidenChatProgressLifecycleURLProtocol.setApprovalID("approval-old")
        AidenChatProgressLifecycleURLProtocol.holdNextRequest(endingIn: "/approval") { firstArrived.fulfill() }
        let first = Task { await model.restorePendingApproval(streamID: "stream-control", context: context) }
        await fulfillment(of: [firstArrived], timeout: 5)
        let releaseFirst = AidenChatProgressLifecycleURLProtocol.takeHeldRequest()
        let secondArrived = expectation(description: "newer approval read held")
        AidenChatProgressLifecycleURLProtocol.setApprovalID("approval-new")
        AidenChatProgressLifecycleURLProtocol.holdNextRequest(endingIn: "/approval") { secondArrived.fulfill() }
        let second = Task { await model.restorePendingApproval(streamID: "stream-control", context: context) }
        await fulfillment(of: [secondArrived], timeout: 5)
        await model.restorePendingApproval(streamID: "stale-stream", context: context)
        releaseFirst?()
        await first.value
        AidenChatProgressLifecycleURLProtocol.releaseHeldRequest()
        await second.value
        XCTAssertEqual(model.pendingApproval?.id, "approval-new")
    }

    @MainActor
    func testApprovalResolvedOnMacHandsTheWaitToTheSurvivingQuestion() async throws {
        let root = FileManager.default.temporaryDirectory.appending(path: "aiden-question-handoff-\(UUID())")
        defer { try? FileManager.default.removeItem(at: root); AidenChatProgressLifecycleURLProtocol.reset() }
        let cache = AidenChatCache(root: root)
        let model = try await makeProgressLifecycleModel(mode: .questions, cache: cache)
        try await cache.saveActiveStream(.init(deviceId: "device-progress-lifecycle", streamId: "stream-control", turnId: "turn-control", lastSequence: 0), instanceId: "instance-progress-lifecycle", chatId: model.chat.id, chatWriteToken: cache.reserveChatWrite())
        await model.load(observeProgress: false)
        // Both prompts pending: the approval gates the tool and wins.
        try await waitUntil { model.pendingApproval?.id == "approval-current" && model.pendingQuestion?.id == "question-current" }
        try await waitUntil { AidenChatProgressLifecycleURLProtocol.hasOpenEventStream }

        // The Mac resolves the approval itself and journals only the surviving
        // question on the open stream: no running status, no reconnect.
        AidenChatProgressLifecycleURLProtocol.resolveApproval()
        AidenChatProgressLifecycleURLProtocol.pushEvent(
            "id: 1\nevent: question_required\ndata: {\"protocolVersion\":1,\"streamId\":\"stream-control\",\"sequence\":1,\"timestamp\":\"2026-09-22T12:00:00Z\",\"type\":\"question_required\",\"terminal\":false,\"payload\":{\"promptId\":\"question-current\",\"questions\":\(AidenChatProgressLifecycleURLProtocol.questionList),\"expiresAt\":\"2099-01-01T00:00:00Z\"}}\n\n"
        )
        try await waitUntil { model.pendingApproval == nil }
        XCTAssertEqual(model.pendingQuestion?.id, "question-current")
        XCTAssertEqual(model.streamState, .waitingForApproval)
    }

    @MainActor
    func testQuestionComposerStopCancelsRunWithoutSubmittingAnAnswer() async throws {
        let root = FileManager.default.temporaryDirectory.appending(path: "aiden-question-stop-\(UUID())")
        defer { try? FileManager.default.removeItem(at: root); AidenChatProgressLifecycleURLProtocol.reset() }
        let (model, _, _) = try await makeControlModel(mode: .questions, root: root)
        try await waitUntil { model.pendingQuestion != nil }
        let card = AidenQuestionCard(model: model, prompt: try XCTUnwrap(model.pendingQuestion)) { _ in
            XCTFail("Stopping a run must not submit or skip the question")
        }
        let host = UIHostingController(rootView: card.frame(width: 320))
        host.loadViewIfNeeded()
        XCTAssertGreaterThanOrEqual(host.sizeThatFits(in: CGSize(width: 320, height: 400)).height, 44)
        let stopButton = try XCTUnwrap(card.stopButton)
        XCTAssertTrue(stopButton.canStop)
        let writesBeforeStop = AidenChatProgressLifecycleURLProtocol.postPaths
        model.setAllowsMutations(false)
        XCTAssertFalse(stopButton.canStop)
        let denied = await stopButton.stop()
        XCTAssertFalse(denied)
        XCTAssertEqual(AidenChatProgressLifecycleURLProtocol.postPaths, writesBeforeStop)
        model.setAllowsMutations(true)
        let stopped = await stopButton.stop()
        XCTAssertTrue(stopped)
        XCTAssertEqual(model.streamState, .cancelled)
        XCTAssertNil(model.pendingQuestion)
        XCTAssertFalse(stopButton.canStop)
        XCTAssertEqual(Array(AidenChatProgressLifecycleURLProtocol.postPaths.dropFirst(writesBeforeStop.count)), [
            "/api/aiden/v1/streams/stream-control/cancel"
        ])
    }

    @MainActor
    func testAppStartupMigratesExistingDraftStorageWithoutOpeningAConversation() async throws {
        let root = FileManager.default.temporaryDirectory.appending(path: "launch-draft-migration-\(UUID())")
        defer { try? FileManager.default.removeItem(at: root) }
        let drafts = AidenChatDraftStore(root: root)
        let session = await drafts.beginSession(instanceId: "mac", chatId: "chat")
        _ = try await drafts.save("Draft from an earlier app version", session: session)
        var existingRoot = root
        var legacyValues = URLResourceValues()
        legacyValues.isExcludedFromBackup = false
        try existingRoot.setResourceValues(legacyValues)
        let coordinator = AidenRemoteCoordinator(
            installationStore: AidenInstallationStore(keychain: AidenChatProgressMemoryKeychain()),
            chatDraftStore: drafts,
            clientFactory: { _, _ in XCTFail("Unpaired startup migration must be offline"); throw AidenRemoteClientError.installationChanged }
        )
        XCTAssertEqual(try URL(filePath: root.path).resourceValues(forKeys: [.isExcludedFromBackupKey]).isExcludedFromBackup, false)
        await coordinator.start()
        XCTAssertEqual(coordinator.connectionState, .needsPairing)
        XCTAssertEqual(try URL(filePath: root.path).resourceValues(forKeys: [.isExcludedFromBackupKey]).isExcludedFromBackup, true)
        let retained = await drafts.load(session: session)
        XCTAssertEqual(retained, "Draft from an earlier app version")
    }

    @MainActor
    func testDictationLaunchCannotRecordAfterPairingRemoval() async throws {
        var coordinator: AidenRemoteCoordinator!
        let model = try await makeProgressLifecycleModel(mode: .denied, onCoordinator: { coordinator = $0 })
        await coordinator.removeInstallation("instance-progress-lifecycle")
        var recordings = 0
        await model.startVoiceForLaunch(if: true) { recordings += 1 }
        XCTAssertEqual(recordings, 0)
    }

    @MainActor
    func testDictationLaunchCannotReplayAfterQuestionComposerReturns() async throws {
        let root = FileManager.default.temporaryDirectory.appending(path: "aiden-question-voice-\(UUID())")
        defer { try? FileManager.default.removeItem(at: root); AidenChatProgressLifecycleURLProtocol.reset() }
        let cache = AidenChatCache(root: root)
        let model = try await makeProgressLifecycleModel(mode: .questions, cache: cache)
        var captureStarts = 0
        await model.startVoiceForLaunch(if: false) { captureStarts += 1 }
        await model.startVoiceForLaunch(if: true) { captureStarts += 1 }
        XCTAssertEqual(captureStarts, 1)
        try await cache.saveActiveStream(.init(deviceId: "device-progress-lifecycle", streamId: "stream-control", turnId: "turn-control", lastSequence: 0), instanceId: "instance-progress-lifecycle", chatId: model.chat.id, chatWriteToken: cache.reserveChatWrite())
        await model.load(observeProgress: false)
        try await waitUntil { model.pendingQuestion != nil }
        await model.startVoiceForLaunch(if: true) { captureStarts += 1 }
        let stopped = await model.stop()
        XCTAssertTrue(stopped)
        XCTAssertNil(model.pendingQuestion)
        XCTAssertFalse(model.isStreaming)
        // The restored composer's startup task sees the same launch flag.
        await model.startVoiceForLaunch(if: true) { captureStarts += 1 }
        XCTAssertEqual(captureStarts, 1)
    }

    @MainActor
    func testMismatchedApprovalReceiptCannotReplaceNewerRequest() async throws {
        try await exerciseControlResponse(stop: false, nextApproval: "approval-next", mode: .mismatchedApproval)
    }

    // #217 x #218 integration: removal, stale snapshots and transport
    // cancellation must not bypass the acknowledged-control safeguards.

    @MainActor
    private func makeControlModel(
        mode: AidenChatProgressLifecycleURLProtocol.Mode,
        root: URL
    ) async throws -> (AidenChatViewModel, AidenChatCache, AidenRemoteRequestContext) {
        let cache = AidenChatCache(root: root)
        var coordinator: AidenRemoteCoordinator!
        let model = try await makeProgressLifecycleModel(mode: mode, cache: cache, onCoordinator: { coordinator = $0 })
        try await cache.saveActiveStream(.init(deviceId: "device-progress-lifecycle", streamId: "stream-control", turnId: "turn-control", lastSequence: 0), instanceId: "instance-progress-lifecycle", chatId: model.chat.id, chatWriteToken: cache.reserveChatWrite())
        await model.load(observeProgress: false)
        XCTAssertEqual(model.pendingApproval?.id, "approval-current")
        XCTAssertTrue(model.canControlCurrentRun)
        return (model, cache, try coordinator.requestContext(for: "instance-progress-lifecycle"))
    }

    @MainActor
    func testRemovalWhileStopIsHeldSuppressesLateAcknowledgementAndControls() async throws {
        let root = FileManager.default.temporaryDirectory.appending(path: "aiden-stop-removal-\(UUID())")
        defer { try? FileManager.default.removeItem(at: root); AidenChatProgressLifecycleURLProtocol.reset() }
        // A mismatched acknowledgement would normally surface "Stop was not confirmed".
        let (model, cache, _) = try await makeControlModel(mode: .mismatchedStop, root: root)
        // The fixture has no transcript route, so load may already show a read error.
        let errorBeforeStop = model.presentedError
        let arrived = expectation(description: "Stop held")
        AidenChatProgressLifecycleURLProtocol.holdNextRequest(endingIn: "/cancel") { arrived.fulfill() }
        let stopping = Task { await model.stop() }
        await fulfillment(of: [arrived], timeout: 5)
        XCTAssertTrue(model.isStopping)
        await cache.removeChat(instanceId: "instance-progress-lifecycle", chatId: model.chat.id)
        XCTAssertFalse(model.canControlCurrentRun)
        AidenChatProgressLifecycleURLProtocol.releaseHeldRequest()
        await stopping.value
        XCTAssertFalse(model.isStopping)
        XCTAssertEqual(model.presentedError, errorBeforeStop)
        XCTAssertFalse(model.presentedError?.contains("Stop was not confirmed") == true)
        XCTAssertNil(model.streamState)
        XCTAssertNil(model.pendingApproval)
        await model.stop()
        XCTAssertEqual(AidenChatProgressLifecycleURLProtocol.controlWriteCount, 1)
        let stream = await cache.loadActiveStream(instanceId: "instance-progress-lifecycle", chatId: model.chat.id)
        XCTAssertNil(stream)
    }

    @MainActor
    func testRemovalWhileApprovalResponseIsHeldCannotRestoreOrRefreshCard() async throws {
        let root = FileManager.default.temporaryDirectory.appending(path: "aiden-approval-removal-\(UUID())")
        defer { try? FileManager.default.removeItem(at: root); AidenChatProgressLifecycleURLProtocol.reset() }
        // A mismatched receipt would normally trigger a fallback approval read.
        let (model, cache, _) = try await makeControlModel(mode: .mismatchedApproval, root: root)
        let readsBefore = AidenChatProgressLifecycleURLProtocol.approvalReadCount
        let errorBeforeResponse = model.presentedError
        AidenChatProgressLifecycleURLProtocol.setApprovalID("approval-next")
        let arrived = expectation(description: "Approval response held")
        AidenChatProgressLifecycleURLProtocol.holdNextRequest(endingIn: "/respond") { arrived.fulfill() }
        let responding = Task { await model.respondToApproval(.allow, approvalID: "approval-current") }
        await fulfillment(of: [arrived], timeout: 5)
        XCTAssertTrue(model.isRespondingToApproval)
        await cache.removeChat(instanceId: "instance-progress-lifecycle", chatId: model.chat.id)
        AidenChatProgressLifecycleURLProtocol.releaseHeldRequest()
        await responding.value
        XCTAssertFalse(model.isRespondingToApproval)
        XCTAssertNil(model.pendingApproval)
        XCTAssertEqual(model.presentedError, errorBeforeResponse)
        XCTAssertFalse(model.presentedError?.contains("not confirmed") == true)
        XCTAssertNil(model.streamState)
        XCTAssertEqual(AidenChatProgressLifecycleURLProtocol.approvalReadCount, readsBefore)
        await model.respondToApproval(.allow, approvalID: "approval-next")
        XCTAssertEqual(AidenChatProgressLifecycleURLProtocol.controlWriteCount, 1)
    }

    @MainActor
    func testRemovalDiscardsHeldApprovalSnapshotAndRejectsNewReads() async throws {
        let root = FileManager.default.temporaryDirectory.appending(path: "aiden-approval-snapshot-removal-\(UUID())")
        defer { try? FileManager.default.removeItem(at: root); AidenChatProgressLifecycleURLProtocol.reset() }
        let (model, cache, context) = try await makeControlModel(mode: .controls, root: root)
        AidenChatProgressLifecycleURLProtocol.setApprovalID("approval-stale")
        let arrived = expectation(description: "Approval snapshot held")
        AidenChatProgressLifecycleURLProtocol.holdNextRequest(endingIn: "/approval") { arrived.fulfill() }
        let reading = Task { await model.restorePendingApproval(streamID: "stream-control", context: context) }
        await fulfillment(of: [arrived], timeout: 5)
        await cache.removeChat(instanceId: "instance-progress-lifecycle", chatId: model.chat.id)
        AidenChatProgressLifecycleURLProtocol.releaseHeldRequest()
        await reading.value
        XCTAssertNil(model.pendingApproval)
        XCTAssertNil(model.streamState)
        let readsAfterRemoval = AidenChatProgressLifecycleURLProtocol.approvalReadCount
        await model.restorePendingApproval(streamID: "stream-control", context: context)
        XCTAssertEqual(AidenChatProgressLifecycleURLProtocol.approvalReadCount, readsAfterRemoval)
        XCTAssertNil(model.pendingApproval)
    }

    @MainActor
    func testCancelledStopRequestLeavesRunControllableWithoutOptimisticCancel() async throws {
        let root = FileManager.default.temporaryDirectory.appending(path: "aiden-stop-cancelled-\(UUID())")
        defer { try? FileManager.default.removeItem(at: root); AidenChatProgressLifecycleURLProtocol.reset() }
        let (model, _, _) = try await makeControlModel(mode: .cancelledControls, root: root)
        await model.stop()
        XCTAssertEqual(AidenChatProgressLifecycleURLProtocol.controlWriteCount, 1)
        // Neither the run nor its approval is presented as stopped before the Mac confirms.
        XCTAssertEqual(model.streamState, .waitingForApproval)
        XCTAssertEqual(model.pendingApproval?.id, "approval-current")
        XCTAssertFalse(model.isStopping)
        XCTAssertTrue(model.canControlCurrentRun)
        // #242: a cancelled request is not a Mac refusal, so it stays silent.
        XCTAssertFalse(model.presentedError?.contains("Stop was not confirmed") == true)
        await model.stop()
        XCTAssertEqual(AidenChatProgressLifecycleURLProtocol.controlWriteCount, 2)
    }

    @MainActor
    func testCancelledApprovalResponseRefreshesFromMacWithoutResurrectingCard() async throws {
        let root = FileManager.default.temporaryDirectory.appending(path: "aiden-approval-cancelled-\(UUID())")
        defer { try? FileManager.default.removeItem(at: root); AidenChatProgressLifecycleURLProtocol.reset() }
        let (model, _, _) = try await makeControlModel(mode: .cancelledControls, root: root)
        AidenChatProgressLifecycleURLProtocol.setApprovalID("approval-next")
        await model.respondToApproval(.allow, approvalID: "approval-current")
        XCTAssertEqual(AidenChatProgressLifecycleURLProtocol.controlWriteCount, 1)
        XCTAssertFalse(model.isRespondingToApproval)
        XCTAssertEqual(model.pendingApproval?.id, "approval-next")
        XCTAssertEqual(model.streamState, .waitingForApproval)
        await model.respondToApproval(.allow, approvalID: "approval-current")
        XCTAssertEqual(AidenChatProgressLifecycleURLProtocol.controlWriteCount, 1)
    }

    @MainActor
    func testCancelledApprovalResponseCannotReplaceNewerRequest() async throws {
        try await exerciseControlResponse(stop: false, nextApproval: "approval-next", mode: .cancelledControls)
    }

    /// Revision 61: a typed card's host, recording each answer the phone sends
    /// and whether the Mac still holds the approval.
    private final class TypedApprovalHost: @unchecked Sendable {
        private let lock = NSLock()
        private var decisions: [String] = []
        private var resolved = false
        let toolName: String
        let card: String
        let answer: (String) -> (Int, Data)

        init(toolName: String, card: String, answer: @escaping (String) -> (Int, Data)) {
            self.toolName = toolName
            self.card = card
            self.answer = answer
        }

        var sent: [String] { lock.withLock { decisions } }

        func respond(_ request: URLRequest) -> (Int, String, Data)? {
            let path = request.url?.path ?? ""
            if path == "/api/aiden/v1/streams/stream-control/approval" {
                if lock.withLock({ resolved }) {
                    return (200, "application/json", Data(#"{"approval":null}"#.utf8))
                }
                return (200, "application/json", Data("""
                    {"approval":{"approvalId":"approval-current","streamId":"stream-control","chatId":"chat-progress-lifecycle","summary":"Review","toolCallId":"tool-control","toolName":"\(toolName)","expiresAt":"2099-01-01T00:00:00Z","canAllow":true,"card":\(card)}}
                    """.utf8))
            }
            guard path == "/api/aiden/v1/approvals/approval-current/respond" else { return nil }
            var body = request.httpBody ?? Data()
            if body.isEmpty, let stream = request.httpBodyStream {
                stream.open()
                var buffer = [UInt8](repeating: 0, count: 1024)
                while stream.hasBytesAvailable {
                    let count = stream.read(&buffer, maxLength: buffer.count)
                    guard count > 0 else { break }
                    body.append(buffer, count: count)
                }
                stream.close()
            }
            let decision = ((try? JSONSerialization.jsonObject(with: body)) as? [String: Any])?["decision"] as? String ?? "?"
            lock.withLock {
                decisions.append(decision)
                // The Mac settles the approval either way; a later read finds none.
                resolved = true
            }
            let (status, data) = answer(decision)
            return (status, "application/json", data)
        }
    }

    @MainActor
    private func typedApprovalModel(_ host: TypedApprovalHost, root: URL) async throws -> AidenChatViewModel {
        let cache = AidenChatCache(root: root)
        let model = try await makeProgressLifecycleModel(mode: .controls, cache: cache, responseOverride: host.respond)
        try await cache.saveActiveStream(.init(deviceId: "device-progress-lifecycle", streamId: "stream-control", turnId: "turn-control", lastSequence: 0), instanceId: "instance-progress-lifecycle", chatId: model.chat.id, chatWriteToken: cache.reserveChatWrite())
        await model.load(observeProgress: false)
        return model
    }

    @MainActor
    func testTypedScheduleCardStillDeniesWithoutScheduleWrite() async throws {
        let root = FileManager.default.temporaryDirectory.appending(path: "aiden-typed-schedule-\(UUID())")
        defer { try? FileManager.default.removeItem(at: root); AidenChatProgressLifecycleURLProtocol.reset() }
        let card = #"{"kind":"schedule","title":"Schedule this task?","arguments":[{"key":"tool","value":"Schedule task"}],"rows":[{"label":"When","value":"Weekdays at 9:00"}],"buttons":[{"label":"Cancel","decision":"deny","answered":"Denied"},{"label":"Approve task","decision":"allow","answered":"Approved"}]}"#
        let host = TypedApprovalHost(toolName: "schedule_task", card: card) { decision in
            (200, Data(#"{"approvalId":"approval-current","decision":"\#(decision)","resolvedAt":"2026-09-22T12:00:00Z"}"#.utf8))
        }
        let model = try await typedApprovalModel(host, root: root)
        // This device was granted approval:respond but not schedule:write.
        let approval = try XCTUnwrap(model.pendingApproval)
        let typed = try XCTUnwrap(approval.card)
        XCTAssertTrue(approval.canRespond, "The card still answers here")
        XCTAssertFalse(approval.hasRequiredWriteCapability)
        XCTAssertEqual(
            AidenApprovalPresentation.limit(kind: approval.kind, canRespond: approval.canRespond,
                                            hasRequiredWriteCapability: approval.hasRequiredWriteCapability,
                                            canAllow: typed.canAllow)?.text,
            "Schedule write access is required to approve this task."
        )

        // Approve is refused before anything is sent.
        await model.respondToApproval(button: typed.allowButtons[0], approvalID: "approval-current")
        XCTAssertEqual(host.sent, [])

        // Cancel (Deny) still reaches the Mac and leaves its own answered line.
        let reloaded = try XCTUnwrap(model.pendingApproval?.card)
        await model.respondToApproval(button: reloaded.denyButton, approvalID: "approval-current")
        XCTAssertEqual(host.sent, ["deny"])
        XCTAssertNil(model.pendingApproval)
        XCTAssertEqual(model.approvalAnsweredButton?.answered, "Denied")
        XCTAssertEqual(model.approvalAnsweredButton?.decision, .deny)
    }

    @MainActor
    func testTypedAnswerTheMacNeverConfirmedTakesItsAnsweredLineBack() async throws {
        let card = #"{"kind":"mac","mac":"shell","title":"Run on your Mac?","arguments":[{"key":"tool","value":"Run command"}],"body":{"format":"command","text":"npm test"},"buttons":[{"label":"Deny","decision":"deny","answered":"Denied"},{"label":"Allow once","decision":"allow","answered":"Allowed once"}]}"#
        let failures: [(String, (String) -> (Int, Data))] = [
            ("unconfirmed", { _ in (503, Data(#"{"error":{"code":"internal_error","message":"Unconfirmed","requestId":"request-control","retryable":true}}"#.utf8)) }),
            ("mismatched", { _ in (200, Data(#"{"approvalId":"approval-other","decision":"allow","resolvedAt":"2026-09-22T12:00:00Z"}"#.utf8)) }),
        ]
        for (name, answer) in failures {
            let root = FileManager.default.temporaryDirectory.appending(path: "aiden-typed-unconfirmed-\(UUID())")
            defer { try? FileManager.default.removeItem(at: root); AidenChatProgressLifecycleURLProtocol.reset() }
            let host = TypedApprovalHost(toolName: "run_command", card: card, answer: answer)
            let model = try await typedApprovalModel(host, root: root)
            let typed = try XCTUnwrap(model.pendingApproval?.card, name)
            await model.respondToApproval(button: typed.allowButtons[0], approvalID: "approval-current")
            XCTAssertEqual(host.sent, ["allow"], name)
            // The refresh finds nothing waiting, so no card returns to replace
            // the line; the line must not claim an answer that never landed.
            XCTAssertNil(model.pendingApproval, name)
            XCTAssertNil(model.approvalAnsweredButton, name)
            XCTAssertNotNil(model.presentedError, name)
        }
    }

    @MainActor
    func testCancelledStopPreservesCurrentRunAndApproval() async throws {
        try await exerciseControlResponse(stop: true, nextApproval: "approval-current", mode: .cancelledControls)
    }

    @MainActor
    func testConcurrentStopCallsSendOnlyOneCancellation() async throws {
        try await exerciseControlResponse(stop: true, nextApproval: "approval-current", concurrentStops: true)
    }

    @MainActor
    private func exerciseControlResponse(stop: Bool, nextApproval: String, mode: AidenChatProgressLifecycleURLProtocol.Mode = .controls, concurrentStops: Bool = false) async throws {
        let root = FileManager.default.temporaryDirectory.appendingPathComponent(UUID().uuidString)
        let cache = AidenChatCache(root: root)
        var coordinator: AidenRemoteCoordinator?
        let model = try await makeProgressLifecycleModel(mode: mode, cache: cache) { coordinator = $0 }
        defer {
            model.stopProgressObservation()
            AidenChatProgressLifecycleURLProtocol.reset()
            try? FileManager.default.removeItem(at: root)
        }
        try await cache.saveActiveStream(.init(deviceId: "device-progress-lifecycle", streamId: "stream-control", turnId: "turn-control", lastSequence: 0), instanceId: "instance-progress-lifecycle", chatId: "chat-progress-lifecycle", chatWriteToken: cache.reserveChatWrite())
        await model.load(observeProgress: false)
        XCTAssertEqual(model.pendingApproval?.id, "approval-current")
        await model.respondToApproval(.allow, approvalID: "approval-stale")
        XCTAssertEqual(AidenChatProgressLifecycleURLProtocol.controlWriteCount, 0)
        if mode == .unsupportedControls {
            await model.respondToApproval(.allow, approvalID: "approval-current")
            XCTAssertEqual(AidenChatProgressLifecycleURLProtocol.controlWriteCount, 0)
            XCTAssertEqual(model.pendingApproval?.canRespond, false)
            return
        }
        let arrived = expectation(description: "Control request is held")
        AidenChatProgressLifecycleURLProtocol.holdNextRequest(endingIn: stop ? "/cancel" : "/respond") { arrived.fulfill() }
        let task = Task { @MainActor in
            if stop { await model.stop() }
            else { await model.respondToApproval(.allow, approvalID: "approval-current") }
        }
        let concurrentStop = concurrentStops ? Task { @MainActor in await model.stop() } : nil
        await fulfillment(of: [arrived], timeout: 5)
        if stop {
            XCTAssertTrue(model.canControlCurrentRun)
            XCTAssertTrue(model.isStopping)
            XCTAssertEqual(model.streamState, .waitingForApproval)
            await model.stop()
        } else {
            XCTAssertTrue(model.isRespondingToApproval)
            await model.respondToApproval(.deny, approvalID: "approval-current")
        }
        XCTAssertEqual(AidenChatProgressLifecycleURLProtocol.controlWriteCount, 1)
        if mode == .revokedControls, let coordinator,
           let installation = coordinator.installationStore.activeInstallation {
            await coordinator.removeInstallation(installation.id)
        }
        AidenChatProgressLifecycleURLProtocol.setApprovalID(nextApproval)
        if mode == .mismatchedApproval || (mode == .cancelledControls && !stop) {
            await model.load(observeProgress: false)
            XCTAssertEqual(model.pendingApproval?.id, nextApproval)
            AidenChatProgressLifecycleURLProtocol.failApprovalReads()
        }
        AidenChatProgressLifecycleURLProtocol.releaseHeldRequest()
        await task.value
        await concurrentStop?.value
        XCTAssertEqual(AidenChatProgressLifecycleURLProtocol.controlWriteCount, 1)
        if stop {
            XCTAssertFalse(model.isStopping)
            XCTAssertEqual(model.streamState, .waitingForApproval)
            XCTAssertEqual(model.pendingApproval?.id, nextApproval)
            if mode == .cancelledControls {
                XCTAssertFalse(model.presentedError?.contains("Stop was not confirmed") == true)
            } else {
                XCTAssertTrue(model.presentedError?.contains("Stop was not confirmed") == true)
            }
        } else {
            XCTAssertFalse(model.isRespondingToApproval)
            if mode == .revokedControls {
                XCTAssertNil(model.pendingApproval)
                XCTAssertFalse(model.canControlCurrentRun)
            } else {
                XCTAssertEqual(model.pendingApproval?.id, nextApproval)
            }
        }
    }

    @MainActor
    private func makeProgressLifecycleModel(
        mode: AidenChatProgressLifecycleURLProtocol.Mode,
        cache: AidenChatCache? = nil,
        draftStore: AidenChatDraftStore? = nil,
        modelPreferenceStore: AidenModelPreferenceStore? = nil,
        visualDocumentCache: AidenVisualDocumentCache? = nil,
        onCoordinator: (@MainActor (AidenRemoteCoordinator) throws -> Void)? = nil,
        initialChat: AidenChat? = nil,
        responseOverride: AidenChatProgressLifecycleURLProtocol.Override? = nil,
        extraCapabilities: [AidenRemoteCapability] = [],
        networkPath: AidenNetworkPathSource? = nil,
        streamingRevealTick: (@Sendable () async throws -> Void)? = nil,
        expectsConnection: Bool = true,
        liveActivities: AidenRemoteLiveActivityManager? = nil,
        onChatUpdated: @escaping @MainActor (AidenChat) -> Void = { _ in }
    ) async throws -> AidenChatViewModel {
        let cache = cache ?? testCache!
        let draftStore = draftStore ?? testDraftStore!
        let modelPreferenceStore = modelPreferenceStore ?? testModelPreferences!
        AidenChatProgressLifecycleURLProtocol.reset(mode: mode)
        if let responseOverride {
            AidenChatProgressLifecycleURLProtocol.setResponseOverride(responseOverride)
        }
        let keychain = AidenChatProgressMemoryKeychain()
        let store = AidenInstallationStore(keychain: keychain)
        let endpoint = URL(string: "https://aiden.test/api/aiden/v1")!
        let exchange = AidenRemoteContractFixture.PairingExchange(
            protocolVersion: 1,
            instanceId: "instance-progress-lifecycle",
            deviceId: "device-progress-lifecycle",
            credential: "credential-progress-lifecycle",
            capabilities: [.serverRead, .workspaceRead, .chatRead, .chatWrite, .tasksRead, .agentsRead, .approvalRespond]
                + extraCapabilities,
            endpoint: endpoint,
            serverSpkiSha256: "sha256/AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA="
        )
        _ = try store.savePairing(
            exchange,
            trust: AidenRemoteContractFixture.PairingTrust(mode: .system),
            name: "Progress Lifecycle Mac"
        )

        let configuration = URLSessionConfiguration.ephemeral
        configuration.protocolClasses = [AidenChatProgressLifecycleURLProtocol.self]
        configuration.httpAdditionalHeaders = [
            AidenChatProgressLifecycleURLProtocol.epochHeader: AidenChatProgressLifecycleURLProtocol.epoch,
        ]
        let session = URLSession(configuration: configuration)
        let coordinator = AidenRemoteCoordinator(
            installationStore: store,
            chatCache: cache,
            clientFactory: { installation, credential in
                AidenRemoteClient(
                    endpoint: installation.endpoint,
                    credential: credential,
                    session: session
                )
            }
        )
        await coordinator.start()
        if expectsConnection { XCTAssertEqual(coordinator.connectionState, .connected) }
        try onCoordinator?(coordinator)

        let chat: AidenChat
        if let initialChat {
            chat = initialChat
        } else {
            chat = try AidenRemoteJSONDecoder.decode(
                AidenChat.self,
                from: Data(
                    """
                    {"id":"chat-progress-lifecycle","workspaceId":"workspace-1","title":"Progress lifecycle","messages":[],"createdAt":"2026-09-14T12:00:00Z","updatedAt":"2026-09-14T12:00:01Z","revision":"revision-1"}
                    """.utf8
                )
            )
        }
        return AidenChatViewModel(
            coordinator: coordinator,
            chat: chat,
            owner: try coordinator.ownerContext(for: coordinator.defaultInstanceId ?? ""),
            cache: cache,
            draftStore: draftStore,
            modelPreferenceStore: modelPreferenceStore,
            visualDocumentCache: visualDocumentCache
                ?? AidenVisualDocumentCache(root: storageRoot.appending(path: "visual-documents")),
            liveActivities: liveActivities,
            networkPath: networkPath ?? AidenNetworkAvailability(),
            streamingRevealTick: streamingRevealTick ?? { try await Task.sleep(for: AidenStreamingRevealGate.tick) },
            onChatUpdated: onChatUpdated
        )
    }

    func testForkActionsFollowSettledTurnsAndFeatureSupport() {
        let now = Date()
        let messages = [
            AidenChatMessage(id: "u1", role: .user, text: "Review the protocol.", createdAt: now),
            AidenChatMessage(id: "a1", role: .assistant, text: "Starting.", createdAt: now),
            AidenChatMessage(id: "u2", role: .user, text: "Now the error codes.", createdAt: now),
            AidenChatMessage(id: "a2", role: .assistant, text: "Done.", createdAt: now),
        ]

        let withSummary = AidenChatForkEligibility.actions(for: messages, supportsSummary: true)
        XCTAssertNil(withSummary["u1"], "Editing the first prompt would leave an empty fork.")
        XCTAssertEqual(withSummary["a1"], [.forkHere, .forkWithSummary])
        XCTAssertEqual(withSummary["u2"], [.editInFork])
        XCTAssertEqual(withSummary["a2"], [.forkHere], "The last reply leaves nothing to summarize.")

        let plain = AidenChatForkEligibility.actions(for: messages, supportsSummary: false)
        XCTAssertEqual(plain["a1"], [.forkHere])

        // A reply with no prompt before it cannot be forked.
        let orphan = AidenChatForkEligibility.actions(for: [messages[1], messages[0]], supportsSummary: true)
        XCTAssertTrue(orphan.isEmpty)

        XCTAssertEqual(AidenChatForkEligibility.forkedFromLabel(nil), "Forked from a deleted chat")
        XCTAssertEqual(AidenChatForkEligibility.forkedFromLabel(" Plan "), "Forked from “Plan”")
    }

    @MainActor
    func testEditInForkSeedsTheForkComposerWithThePromptAndItsAttachments() async throws {
        for targetWorkspaceID in ["workspace-1", "private-fork-home"] {
            let root = FileManager.default.temporaryDirectory.appending(path: "aiden-fork-prefill-\(UUID())")
            defer { try? FileManager.default.removeItem(at: root); AidenChatProgressLifecycleURLProtocol.reset() }
            let cache = AidenChatCache(root: root)
            let draftStore = AidenChatDraftStore(root: root.appending(path: "drafts"))
            let attachmentID = "att_\(String(repeating: "F", count: 43))"
            let sourceJSON = #"{"id":"chat-progress-lifecycle","workspaceId":"workspace-1","title":"Progress lifecycle","messages":[{"id":"message-u1","role":"user","text":"Review the protocol.","createdAt":"2026-09-14T12:00:00Z"},{"id":"message-a1","role":"assistant","text":"Starting.","createdAt":"2026-09-14T12:00:01Z"},{"id":"message-u2","role":"user","text":"Now check the error codes.","createdAt":"2026-09-14T12:00:02Z"},{"id":"message-a2","role":"assistant","text":"Done.","createdAt":"2026-09-14T12:00:03Z"}],"createdAt":"2026-09-14T12:00:00Z","updatedAt":"2026-09-14T12:00:03Z","revision":"revision-7"}"#
            let forkChatJSON = #"{"id":"chat-fork-edit","workspaceId":"\#(targetWorkspaceID)","title":"Progress lifecycle (fork)","messages":[{"id":"message-f1","role":"user","text":"Review the protocol.","createdAt":"2026-09-14T12:00:00Z"},{"id":"message-f2","role":"assistant","text":"Starting.","createdAt":"2026-09-14T12:00:01Z"}],"createdAt":"2026-09-14T12:05:00Z","updatedAt":"2026-09-14T12:05:00Z","revision":"revision-fork-1","forkedFrom":{"chatId":"chat-progress-lifecycle","messageId":"message-u2","position":"before","at":"2026-09-14T12:05:00Z"}}"#
            let forkResultJSON = #"{"chat":\#(forkChatJSON),"prefill":{"text":"Now check the error codes.","attachments":[{"id":"\#(attachmentID)","name":"codes.txt","mimeType":"text/plain","kind":"text","size":42,"expiresAt":"2099-01-01T00:00:00Z"}]}}"#
            let serverJSON = #"{"protocolVersion":1,"instanceId":"instance-progress-lifecycle","name":"Progress Lifecycle Mac","appVersion":"1.0","capabilities":["server:read","workspace:read","chat:read","chat:write"],"serverCapabilities":["server:read","workspace:read","chat:read","chat:write"],"features":["chat-fork-v1","chat-fork-summary-v1"],"connectionMode":"lan","serverTime":"2026-09-14T12:00:00Z"}"#
            let source = try AidenRemoteJSONDecoder.decode(AidenChat.self, from: Data(sourceJSON.utf8))
            let fixture = AidenStreamRecoveryFixture(chat: source)
            var coordinator: AidenRemoteCoordinator!
            let model = try await makeProgressLifecycleModel(
                mode: .denied,
                cache: cache,
                draftStore: draftStore,
                onCoordinator: { coordinator = $0 },
                initialChat: source,
                responseOverride: { request in
                    switch (request.httpMethod, request.url?.path) {
                    case (_, "/api/aiden/v1/server"):
                        return (200, "application/json", Data(serverJSON.utf8))
                    case ("POST", "/api/aiden/v1/chats/chat-progress-lifecycle/fork"):
                        XCTAssertEqual(request.value(forHTTPHeaderField: "If-Match"), "revision-7")
                        XCTAssertNotNil(request.value(forHTTPHeaderField: "Idempotency-Key"))
                        return (201, "application/json", Data(forkResultJSON.utf8))
                    case ("GET", "/api/aiden/v1/chats/chat-fork-edit"):
                        return (200, "application/json", Data(forkChatJSON.utf8))
                    default:
                        return fixture.response(request)
                    }
                }
            )

            let availability = try XCTUnwrap(model.forkAvailability)
            XCTAssertTrue(availability.supportsSummary)
            let forked = await model.fork(messageId: "message-u2", action: .editInFork)
            XCTAssertNil(model.presentedError)
            let fork = try XCTUnwrap(forked)
            XCTAssertEqual(fork.id, "chat-fork-edit")
            XCTAssertEqual(fork.workspaceId, targetWorkspaceID)
            let cached = await cache.loadChat(instanceId: "instance-progress-lifecycle", chatId: fork.id)
            XCTAssertEqual(cached?.workspaceId, targetWorkspaceID)
            XCTAssertEqual(model.chat.id, "chat-progress-lifecycle", "Forking never rewrites the source chat.")

            // Opening the fork restores the edited prompt and its attachments.
            let forkModel = AidenChatViewModel(
                coordinator: coordinator,
                chat: fork,
                owner: model.owner,
                cache: cache,
                draftStore: draftStore,
                modelPreferenceStore: testModelPreferences,
                onChatUpdated: { _ in }
            )
            await forkModel.load(observeProgress: false)
            XCTAssertEqual(forkModel.draft, "Now check the error codes.")
            XCTAssertEqual(forkModel.pendingAttachments.map(\.id), [attachmentID])
            XCTAssertEqual(forkModel.chat.forkedFrom?.messageId, "message-u2")

            // A prompt that is not eligible never reaches the Mac.
            let refused = await model.fork(messageId: "message-u1", action: .editInFork)
            XCTAssertNil(refused)
        }
    }

    @MainActor
    func testForkIsUnavailableWhenTheMacDoesNotAdvertiseIt() async throws {
        let root = FileManager.default.temporaryDirectory.appending(path: "aiden-fork-gated-\(UUID())")
        defer { try? FileManager.default.removeItem(at: root); AidenChatProgressLifecycleURLProtocol.reset() }
        let model = try await makeProgressLifecycleModel(mode: .denied, cache: AidenChatCache(root: root))
        XCTAssertNil(model.forkAvailability)
    }

    @MainActor
    func testVisualViewerLoadsThePhonesThemeAndFallsBackToTheLastCopyOffline() async throws {
        defer { AidenChatProgressLifecycleURLProtocol.reset() }
        final class Mac: @unchecked Sendable {
            let lock = NSLock()
            var reachable = true
            var queries: [String] = []
        }
        let mac = Mac()
        let html = "<!doctype html><title>Revenue</title><p>Q3 € 1.2M</p>"
        let serverJSON = #"{"protocolVersion":1,"instanceId":"instance-progress-lifecycle","name":"Progress Lifecycle Mac","appVersion":"1.0","capabilities":["server:read","workspace:read","chat:read","chat:write"],"serverCapabilities":["server:read","workspace:read","chat:read","chat:write"],"features":["chat-visuals-v1","chat-visual-viewer-v1"],"connectionMode":"lan","serverTime":"2026-09-14T12:00:00Z"}"#
        let model = try await makeProgressLifecycleModel(
            mode: .denied,
            responseOverride: { request in
                switch request.url?.path {
                case "/api/aiden/v1/server":
                    return (200, "application/json", Data(serverJSON.utf8))
                case "/api/aiden/v1/chats/chat-progress-lifecycle/visuals/visual-revenue/document":
                    let reachable = mac.lock.withLock { () -> Bool in
                        mac.queries.append(request.url?.query ?? "")
                        return mac.reachable
                    }
                    guard reachable else {
                        return (AidenChatProgressLifecycleURLProtocol.connectionLostStatus, "", Data())
                    }
                    return (200, "text/html; charset=utf-8", Data(html.utf8))
                default:
                    return nil
                }
            }
        )
        XCTAssertTrue(model.supportsVisualViewer)
        XCTAssertEqual(
            AidenVisualRowAction.resolve(viewerAvailable: model.supportsVisualViewer, hasSnapshot: true),
            .openInteractive
        )
        let dusk = AidenVisualViewerAppearance(scheme: .dark, theme: .dusk)

        guard case .live(let live) = await model.visualDocument(visualId: "visual-revenue", appearance: dusk) else {
            return XCTFail("The Mac's document should load.")
        }
        XCTAssertEqual(live, html)

        mac.lock.withLock { mac.reachable = false }
        guard case .cached(let cached) = await model.visualDocument(visualId: "visual-revenue", appearance: dusk) else {
            return XCTFail("The last copy should stand in while the Mac can't be reached.")
        }
        XCTAssertEqual(cached, html)

        // Copies are kept per scheme and theme, so a light page has none yet.
        let light = AidenVisualViewerAppearance(scheme: .light, theme: .dusk)
        guard case .failed = await model.visualDocument(visualId: "visual-revenue", appearance: light) else {
            return XCTFail("A page never loaded in this appearance has no offline copy.")
        }
        XCTAssertEqual(
            mac.lock.withLock { mac.queries },
            ["scheme=dark&theme=dusk", "scheme=dark&theme=dusk", "scheme=light&theme=dusk"]
        )
    }

    @MainActor
    func testBrowserRecordingPlaysFromTheMacAndSaysWhenOneIsGone() async throws {
        defer { AidenChatProgressLifecycleURLProtocol.reset() }
        final class Mac: @unchecked Sendable {
            let lock = NSLock()
            var paths: [String] = []
        }
        let mac = Mac()
        let presentID = Self.fixtureRecordingID
        let goneID = "recording-11111111-2222-4333-8444-555555555555"
        let video = Data([0, 0, 0, 24, 0x66, 0x74, 0x79, 0x70] + Array(repeating: UInt8(7), count: 32))
        let notFound = Data(#"{"error":{"code":"not_found","message":"This recording is no longer on the computer.","requestId":"request-1","retryable":false}}"#.utf8)
        let serverJSON = #"{"protocolVersion":1,"instanceId":"instance-progress-lifecycle","name":"Progress Lifecycle Mac","appVersion":"1.0","capabilities":["server:read","workspace:read","chat:read","chat:write"],"serverCapabilities":["server:read","workspace:read","chat:read","chat:write"],"features":["chat-browser-recordings-v1"],"connectionMode":"lan","serverTime":"2026-09-14T12:00:00Z"}"#
        let model = try await makeProgressLifecycleModel(
            mode: .denied,
            responseOverride: { request in
                let path = request.url?.path ?? ""
                switch path {
                case "/api/aiden/v1/server":
                    return (200, "application/json", Data(serverJSON.utf8))
                case "/api/aiden/v1/chats/chat-progress-lifecycle/recordings/\(presentID)":
                    mac.lock.withLock { mac.paths.append(path) }
                    return (200, "video/mp4", video)
                case "/api/aiden/v1/chats/chat-progress-lifecycle/recordings/\(goneID)":
                    mac.lock.withLock { mac.paths.append(path) }
                    return (404, "application/json; charset=utf-8", notFound)
                default:
                    return nil
                }
            }
        )
        XCTAssertTrue(model.supportsBrowserRecordings)

        let present = AidenBrowserRecordingRecap(id: presentID, mimeType: .mp4, durationMs: 12_400, sizeBytes: video.count)
        let played = await model.browserRecording(present)
        guard case .ready(let file) = played else {
            return XCTFail("The Mac's recording should be saved for the player, got \(played).")
        }
        defer { AidenBrowserRecordingFile.remove(file) }
        XCTAssertEqual(file.pathExtension, "mp4")
        XCTAssertEqual(try Data(contentsOf: file), video)

        let gone = AidenBrowserRecordingRecap(id: goneID, mimeType: .mp4, durationMs: 1_000, sizeBytes: 1_024)
        let goneResult = await model.browserRecording(gone)
        XCTAssertEqual(goneResult, .missing)

        // A WebM recording is watched on the Mac; the phone never asks for it.
        let webm = AidenBrowserRecordingRecap(id: presentID, mimeType: .webm, durationMs: 12_400, sizeBytes: video.count)
        let webmResult = await model.browserRecording(webm)
        XCTAssertEqual(webmResult, .failed)
        XCTAssertEqual(mac.lock.withLock { mac.paths.count }, 2)
    }

    @MainActor
    func testBrowserRecordingsStayOnTheMacWhenItDoesNotServeThem() async throws {
        defer { AidenChatProgressLifecycleURLProtocol.reset() }
        let model = try await makeProgressLifecycleModel(mode: .denied)
        XCTAssertFalse(model.supportsBrowserRecordings)
        let recording = AidenBrowserRecordingRecap(id: Self.fixtureRecordingID, mimeType: .mp4, durationMs: 1_000, sizeBytes: 1_024)
        let result = await model.browserRecording(recording)
        XCTAssertEqual(result, .failed)
    }

    @MainActor
    func testSavedVisualStaysOpenableAfterAColdStartWithoutTheMac() async throws {
        defer { AidenChatProgressLifecycleURLProtocol.reset() }
        let root = FileManager.default.temporaryDirectory.appending(path: "aiden-visual-cold-start-\(UUID())")
        defer { try? FileManager.default.removeItem(at: root) }
        let documents = AidenVisualDocumentCache(root: root)
        let html = "<!doctype html><title>Revenue</title><p>Saved before relaunch</p>"
        let serverJSON = #"{"protocolVersion":1,"instanceId":"instance-progress-lifecycle","name":"Progress Lifecycle Mac","appVersion":"1.0","capabilities":["server:read","workspace:read","chat:read","chat:write"],"serverCapabilities":["server:read","workspace:read","chat:read","chat:write"],"features":["chat-visuals-v1","chat-visual-viewer-v1"],"connectionMode":"lan","serverTime":"2026-09-14T12:00:00Z"}"#
        let documentPath = "/api/aiden/v1/chats/chat-progress-lifecycle/visuals/visual-revenue/document"
        let dusk = AidenVisualViewerAppearance(scheme: .dark, theme: .dusk)

        let first = try await makeProgressLifecycleModel(
            mode: .denied,
            visualDocumentCache: documents,
            responseOverride: { request in
                switch request.url?.path {
                case "/api/aiden/v1/server": return (200, "application/json", Data(serverJSON.utf8))
                case documentPath: return (200, "text/html; charset=utf-8", Data(html.utf8))
                default: return nil
                }
            }
        )
        guard case .live = await first.visualDocument(visualId: "visual-revenue", appearance: dusk) else {
            return XCTFail("The Mac's document should load and be saved.")
        }

        // A fresh launch while the Mac can't be reached: no live /server answer arrives.
        let relaunched = try await makeProgressLifecycleModel(
            mode: .denied,
            visualDocumentCache: documents,
            responseOverride: { request in
                switch request.url?.path {
                case "/api/aiden/v1/server", documentPath:
                    return (AidenChatProgressLifecycleURLProtocol.connectionLostStatus, "", Data())
                default:
                    return nil
                }
            },
            expectsConnection: false
        )
        await relaunched.refreshSavedVisualDocuments()
        XCTAssertTrue(relaunched.supportsVisualViewer, "A pairing with saved documents keeps the viewer offline.")
        guard case .cached(let cached) = await relaunched.visualDocument(visualId: "visual-revenue", appearance: dusk) else {
            return XCTFail("The saved document should open after an offline relaunch.")
        }
        XCTAssertEqual(cached, html)
    }

    @MainActor
    func testVisualViewerIsOffWhenTheMacDoesNotAnnounceItAndNeverAsks() async throws {
        defer { AidenChatProgressLifecycleURLProtocol.reset() }
        final class Requests: @unchecked Sendable {
            let lock = NSLock()
            var visualPaths: [String] = []
        }
        let requests = Requests()
        let model = try await makeProgressLifecycleModel(
            mode: .denied,
            responseOverride: { request in
                let path = request.url?.path ?? ""
                if path.contains("/visuals/") { requests.lock.withLock { requests.visualPaths.append(path) } }
                return nil
            }
        )
        XCTAssertFalse(model.supportsVisualViewer)
        XCTAssertEqual(
            AidenVisualRowAction.resolve(viewerAvailable: model.supportsVisualViewer, hasSnapshot: true),
            .viewImage,
            "Without the token a snapshot keeps opening the image viewer."
        )
        let result = await model.visualDocument(
            visualId: "visual-revenue",
            appearance: AidenVisualViewerAppearance(scheme: .light, theme: .aiden)
        )
        guard case .failed = result else { return XCTFail("The viewer is unavailable without the token.") }
        XCTAssertEqual(requests.lock.withLock { requests.visualPaths }, [])
    }

    @MainActor
    func testConfirmedVisualPromptIsAppendedToTheDraftAndNeverSent() async throws {
        defer { AidenChatProgressLifecycleURLProtocol.reset() }
        let model = try await makeProgressLifecycleModel(mode: .denied)
        model.draft = "Compare regions  \n"
        XCTAssertTrue(model.appendVisualPrompt("  Break Q3 down by month "))
        XCTAssertEqual(model.draft, "Compare regions\n\nBreak Q3 down by month")
        XCTAssertFalse(model.appendVisualPrompt(" \n "), "An empty prompt changes nothing.")
        XCTAssertEqual(model.draft, "Compare regions\n\nBreak Q3 down by month")
        XCTAssertFalse(AidenChatProgressLifecycleURLProtocol.postPaths.contains { $0.hasSuffix("/turns") })
    }

    @MainActor
    func testForkReplaysItsKeyAfterALostResponseAndOpensTheOriginalFork() async throws {
        let root = FileManager.default.temporaryDirectory.appending(path: "aiden-fork-lost-\(UUID())")
        defer { try? FileManager.default.removeItem(at: root); AidenChatProgressLifecycleURLProtocol.reset() }
        let mac = AidenForkLedgerMac(plan: [.commitButLoseResponse])
        let model = try await makeForkLedgerModel(mac: mac, root: root)

        let lost = await model.fork(messageId: "message-a1", action: .forkHere)
        XCTAssertNil(lost)
        XCTAssertNotNil(model.presentedError)
        XCTAssertEqual(mac.createdForkIDs, ["chat-fork-1"], "The Mac created the fork before the response was lost.")

        model.presentedError = nil
        let retried = await model.fork(messageId: "message-a1", action: .forkHere)
        XCTAssertNil(model.presentedError)
        XCTAssertEqual(retried?.id, "chat-fork-1", "The retry opens the fork the lost request created.")
        XCTAssertEqual(mac.createdForkIDs, ["chat-fork-1"], "Retrying never makes a second copy.")
        XCTAssertEqual(mac.keys.count, 2)
        XCTAssertEqual(Set(mac.keys).count, 1, "The retry replays the same Idempotency-Key.")

        // Once the Mac has answered, forking again is a new request.
        let next = await model.fork(messageId: "message-a1", action: .forkHere)
        XCTAssertEqual(next?.id, "chat-fork-2")
        XCTAssertEqual(Set(mac.keys).count, 2)
    }

    @MainActor
    func testForkKeepsItsKeyWhileTheMacReportsTheSameRequestInFlight() async throws {
        let root = FileManager.default.temporaryDirectory.appending(path: "aiden-fork-in-flight-\(UUID())")
        defer { try? FileManager.default.removeItem(at: root); AidenChatProgressLifecycleURLProtocol.reset() }
        let mac = AidenForkLedgerMac(plan: [.inFlight])
        let model = try await makeForkLedgerModel(mac: mac, root: root)

        let pending = await model.fork(messageId: "message-a2", action: .forkWithSummary, summaryFocus: " errors ")
        XCTAssertNil(pending)
        let settled = await model.fork(messageId: "message-a2", action: .forkWithSummary, summaryFocus: "errors")
        XCTAssertEqual(settled?.id, "chat-fork-1")
        XCTAssertEqual(mac.keys.count, 2)
        XCTAssertEqual(Set(mac.keys).count, 1, "The same normalized request keeps its key while its outcome is unknown.")
    }

    /// A structured 503 does not prove the Mac made no fork, so the retry must
    /// replay the same key rather than risk a second copy.
    @MainActor
    func testForkKeepsItsKeyAfterAStructuredServiceUnavailableAndOpensTheOriginalFork() async throws {
        let root = FileManager.default.temporaryDirectory.appending(path: "aiden-fork-unavailable-\(UUID())")
        defer { try? FileManager.default.removeItem(at: root); AidenChatProgressLifecycleURLProtocol.reset() }
        let mac = AidenForkLedgerMac(plan: [.commitButAnswerUnavailable])
        let model = try await makeForkLedgerModel(mac: mac, root: root)

        let unavailable = await model.fork(messageId: "message-a1", action: .forkHere)
        XCTAssertNil(unavailable)
        XCTAssertNotNil(model.presentedError)

        model.presentedError = nil
        let retried = await model.fork(messageId: "message-a1", action: .forkHere)
        XCTAssertEqual(retried?.id, "chat-fork-1", "The retry opens the fork the first request created.")
        XCTAssertEqual(mac.createdForkIDs, ["chat-fork-1"], "Retrying never makes a second copy.")
        XCTAssertEqual(mac.keys.count, 2)
        XCTAssertEqual(Set(mac.keys).count, 1, "The retry replays the same Idempotency-Key.")
    }

    @MainActor
    func testForkMintsAFreshKeyAfterTheMacRejectsItAsBusy() async throws {
        let root = FileManager.default.temporaryDirectory.appending(path: "aiden-fork-busy-\(UUID())")
        defer { try? FileManager.default.removeItem(at: root); AidenChatProgressLifecycleURLProtocol.reset() }
        let mac = AidenForkLedgerMac(plan: [.busy])
        let model = try await makeForkLedgerModel(mac: mac, root: root)

        let busy = await model.fork(messageId: "message-a1", action: .forkHere)
        XCTAssertNil(busy)
        XCTAssertEqual(model.presentedError, "Another fork is being created.")
        XCTAssertTrue(mac.createdForkIDs.isEmpty)

        model.presentedError = nil
        let retried = await model.fork(messageId: "message-a1", action: .forkHere)
        XCTAssertEqual(retried?.id, "chat-fork-1")
        XCTAssertEqual(mac.ifMatchRevisions, ["revision-7", "revision-7"], "The source revision is unchanged.")
        XCTAssertEqual(mac.keys.count, 2)
        XCTAssertNotEqual(mac.keys.first, mac.keys.last, "A rejected key is never reused.")
    }

    @MainActor
    private func makeForkLedgerModel(mac: AidenForkLedgerMac, root: URL) async throws -> AidenChatViewModel {
        let sourceJSON = #"{"id":"chat-progress-lifecycle","workspaceId":"workspace-1","title":"Progress lifecycle","messages":[{"id":"message-u1","role":"user","text":"Review the protocol.","createdAt":"2026-09-14T12:00:00Z"},{"id":"message-a1","role":"assistant","text":"Starting.","createdAt":"2026-09-14T12:00:01Z"},{"id":"message-u2","role":"user","text":"Now check the error codes.","createdAt":"2026-09-14T12:00:02Z"},{"id":"message-a2","role":"assistant","text":"Done.","createdAt":"2026-09-14T12:00:03Z"},{"id":"message-u3","role":"user","text":"Thanks.","createdAt":"2026-09-14T12:00:04Z"}],"createdAt":"2026-09-14T12:00:00Z","updatedAt":"2026-09-14T12:00:04Z","revision":"revision-7"}"#
        let serverJSON = #"{"protocolVersion":1,"instanceId":"instance-progress-lifecycle","name":"Progress Lifecycle Mac","appVersion":"1.0","capabilities":["server:read","workspace:read","chat:read","chat:write"],"serverCapabilities":["server:read","workspace:read","chat:read","chat:write"],"features":["chat-fork-v1","chat-fork-summary-v1"],"connectionMode":"lan","serverTime":"2026-09-14T12:00:00Z"}"#
        let source = try AidenRemoteJSONDecoder.decode(AidenChat.self, from: Data(sourceJSON.utf8))
        let fixture = AidenStreamRecoveryFixture(chat: source)
        let model = try await makeProgressLifecycleModel(
            mode: .denied,
            cache: AidenChatCache(root: root),
            draftStore: AidenChatDraftStore(root: root.appending(path: "drafts")),
            initialChat: source,
            responseOverride: { request in
                switch (request.httpMethod, request.url?.path) {
                case (_, "/api/aiden/v1/server"):
                    return (200, "application/json", Data(serverJSON.utf8))
                case ("POST", "/api/aiden/v1/chats/chat-progress-lifecycle/fork"):
                    return mac.respond(to: request)
                default:
                    return fixture.response(request)
                }
            }
        )
        XCTAssertNotNil(model.forkAvailability)
        return model
    }

    @MainActor
    func testWorkspaceChatRestoresLastExplicitModelChoiceAfterRelaunchAndFallsBackWhenGone() async throws {
        let suiteName = "AidenModelPreferenceRelaunch.\(UUID().uuidString)"
        let defaults = try XCTUnwrap(UserDefaults(suiteName: suiteName))
        defer { defaults.removePersistentDomain(forName: suiteName) }
        let root = FileManager.default.temporaryDirectory.appending(path: "aiden-model-preference-\(UUID())")
        defer { try? FileManager.default.removeItem(at: root) }
        let fullCatalog = #"{"providers":[{"id":"google","label":"Google","models":[{"id":"gemini-flash","label":"Gemini Flash"}]},{"id":"openai","label":"OpenAI","models":[{"id":"gpt-5.6","label":"GPT-5.6","thinkingLevels":["low","medium","max"],"defaultThinkingLevel":"medium"}]}],"defaults":{"providerId":"google","modelId":"gemini-flash"}}"#
        let reducedCatalog = #"{"providers":[{"id":"google","label":"Google","models":[{"id":"gemini-flash","label":"Gemini Flash"}]}],"defaults":{"providerId":"google","modelId":"gemini-flash"}}"#

        func launch(catalog: String) async throws -> AidenChatViewModel {
            let model = try await makeProgressLifecycleModel(
                mode: .denied,
                cache: AidenChatCache(root: root),
                draftStore: AidenChatDraftStore(root: root.appending(path: "drafts")),
                modelPreferenceStore: AidenModelPreferenceStore(defaults: defaults)
            )
            // The host projects its own default pair on a newly created chat.
            let hostChat = #"{"id":"chat-progress-lifecycle","workspaceId":"workspace-1","title":"Progress lifecycle","providerId":"google","modelId":"gemini-flash","messages":[],"createdAt":"2026-09-14T12:00:00Z","updatedAt":"2026-09-14T12:00:01Z","revision":"revision-1"}"#
            AidenChatProgressLifecycleURLProtocol.setResponseOverride { request in
                let path = request.url?.path ?? ""
                if path.hasSuffix("/models") {
                    return (200, "application/json", Data(catalog.utf8))
                }
                if path == "/api/aiden/v1/chats/chat-progress-lifecycle" {
                    return (200, "application/json", Data(hostChat.utf8))
                }
                return nil
            }
            await model.load(observeProgress: false)
            return model
        }

        let first = try await launch(catalog: fullCatalog)
        XCTAssertEqual(first.selectedProviderId, "google")
        XCTAssertEqual(first.selectedModelId, "gemini-flash")
        first.selectModel(providerId: "openai", modelId: "gpt-5.6", thinkingLevel: "max")

        let relaunched = try await launch(catalog: fullCatalog)
        XCTAssertEqual(relaunched.selectedProviderId, "openai")
        XCTAssertEqual(relaunched.selectedModelId, "gpt-5.6")
        XCTAssertEqual(relaunched.selectedThinkingLevel, "max")

        let afterRemoval = try await launch(catalog: reducedCatalog)
        XCTAssertEqual(afterRemoval.selectedProviderId, "google")
        XCTAssertEqual(afterRemoval.selectedModelId, "gemini-flash")
        XCTAssertNil(afterRemoval.selectedThinkingLevel)
    }

    /// Revision 70: with the Agent Slider a new chat starts on the Mac's last
    /// model and level, the stops move the chat's selection, and a turn sends
    /// the stop's provider, model and level exactly, a level-less stop sending
    /// none where the model menu would send the model's default. A new chat's
    /// first send, and a stop or level the person picked on the phone, ask the
    /// Mac to keep it, so the chat the Mac sends back stays on its stop. A Mac
    /// that doesn't offer the capability keeps the model menu, and a grant or
    /// a slider that arrives after the catalog puts the chat on the slider's
    /// terms.
    @MainActor
    func testAgentSliderStopIsSentExactlyAndAMacWithoutItKeepsTheModelMenu() async throws {
        defer { AidenChatProgressLifecycleURLProtocol.reset() }
        let models = #""providers":[{"id":"acme","label":"Acme","models":[{"id":"small","label":"Small","thinkingLevels":["low","medium","high"],"defaultThinkingLevel":"medium"},{"id":"large","label":"Large","thinkingLevels":["low","high"],"defaultThinkingLevel":"high"}]}],"defaults":{"providerId":"acme","modelId":"small","thinkingLevel":"low"}"#
        let catalog = #"{\#(models),"agentSlider":{"stops":[{"id":"fast","label":"Fast","providerId":"acme","modelId":"small","thinkingLevel":"low","availability":"ready"},{"id":"mid","label":"Mid","providerId":"acme","modelId":"small","thinkingLevel":"medium","availability":"ready"},{"id":"big","label":"Big","providerId":"acme","modelId":"large","availability":"ready"}],"homeStopId":"mid"}}"#
        let catalogWithoutSlider = "{\(models)}"
        final class Offer: Sendable {
            let slider: Mutex<Bool>
            let catalogSlider: Mutex<Bool>
            /// While true the Mac answers a turn start with a retryable 503.
            let failsTurns = Mutex(false)
            /// While true a failing turn start still reaches the Mac: it runs
            /// the turn and only the reply is lost.
            let losesReplies = Mutex(false)
            /// While true `GET /models` fails, as before the Mac answers it.
            let catalogFails = Mutex(false)
            /// The Mac's last model and level when changed on the Mac, as
            /// the catalog's `defaults` object; nil keeps the fixture's.
            let macDefaults = Mutex<String?>(nil)
            /// The Mac's idempotency ledger: the key-sorted body each key ran
            /// and the message it made. The same body under a known key
            /// replays that message; a different one is refused.
            let ledger = Mutex<[String: (body: String, messageId: String)]>([:])
            /// The Mac's copy of the chat.
            let host = AidenAgentSliderHostChat()
            /// Where the phone keeps this chat's files, so a relaunch finds them.
            let root: URL
            init(_ value: Bool, catalogSlider: Bool, root: URL) {
                self.root = root
                slider = Mutex(value)
                self.catalogSlider = Mutex(catalogSlider)
            }
        }
        func launch(
            macOffersSlider: Bool,
            catalogHasSlider: Bool = true,
            catalogAnswers: Bool = true,
            initialChat: AidenChat? = nil,
            relaunching previous: (offer: Offer, preferences: AidenModelPreferenceStore)? = nil
        ) async throws -> (AidenChatViewModel, AidenRecordedTurnStarts, Offer, AidenModelPreferenceStore) {
            let root = previous?.offer.root ?? FileManager.default.temporaryDirectory.appending(path: "aiden-agent-slider-\(UUID())")
            if previous == nil { addTeardownBlock { try? FileManager.default.removeItem(at: root) } }
            let offer = previous?.offer ?? Offer(macOffersSlider, catalogSlider: catalogHasSlider, root: root)
            offer.slider.withLock { $0 = macOffersSlider }
            offer.catalogFails.withLock { $0 = !catalogAnswers }
            let turns = AidenRecordedTurnStarts()
            let host = offer.host
            @Sendable func serverJSON() -> Data {
                let grants = ["server:read", "workspace:read", "chat:read", "chat:write"]
                    + (offer.slider.withLock { $0 } ? ["chat:agent-slider"] : [])
                let grantsJSON = String(decoding: (try? JSONSerialization.data(withJSONObject: grants)) ?? Data(), as: UTF8.self)
                return Data(#"{"protocolVersion":1,"instanceId":"instance-progress-lifecycle","name":"Progress Lifecycle Mac","appVersion":"1.0","capabilities":\#(grantsJSON),"serverCapabilities":\#(grantsJSON),"features":[],"connectionMode":"lan","serverTime":"2026-11-24T12:00:00Z"}"#.utf8)
            }
            @Sendable func respond(_ request: URLRequest, fixture: AidenStreamRecoveryFixture?) -> (Int, String, Data)? {
                switch (request.httpMethod, request.url?.path) {
                case (_, "/api/aiden/v1/server"):
                    return (200, "application/json", serverJSON())
                case (_, "/api/aiden/v1/models"):
                    if offer.catalogFails.withLock({ $0 }) {
                        return (503, "application/json", Data(#"{"error":{"code":"internal_error","message":"Try again","requestId":"models-unknown","retryable":true}}"#.utf8))
                    }
                    var offered = offer.catalogSlider.withLock { $0 } ? catalog : catalogWithoutSlider
                    if let moved = offer.macDefaults.withLock({ $0 }) {
                        offered = offered.replacingOccurrences(of: #""defaults":{"providerId":"acme","modelId":"small","thinkingLevel":"low"}"#, with: #""defaults":"# + moved)
                    }
                    return (200, "application/json", Data(offered.utf8))
                case ("POST", "/api/aiden/v1/chats/chat-progress-lifecycle/turns"):
                    turns.record(request)
                    let key = request.value(forHTTPHeaderField: "Idempotency-Key") ?? ""
                    let body = turns.values.last?.body
                    let turn = body.flatMap { try? JSONSerialization.jsonObject(with: $0) } as? [String: Any] ?? [:]
                    let digest = String(decoding: (try? JSONSerialization.data(withJSONObject: turn, options: .sortedKeys)) ?? Data(), as: UTF8.self)
                    let fails = offer.failsTurns.withLock { $0 }
                    var messageId: String?
                    if !fails || offer.losesReplies.withLock({ $0 }) {
                        if let ran = offer.ledger.withLock({ $0[key] }) {
                            guard ran.body == digest else {
                                return (409, "application/json", Data(#"{"error":{"code":"idempotency_conflict","message":"That key was used for a different request.","requestId":"send-conflict","retryable":false}}"#.utf8))
                            }
                            messageId = ran.messageId
                        } else {
                            let made = host.accept(body)
                            offer.ledger.withLock { $0[key] = (digest, made) }
                            messageId = made
                        }
                    }
                    if fails {
                        return (503, "application/json", Data(#"{"error":{"code":"internal_error","message":"Try again","requestId":"send-unknown","retryable":true}}"#.utf8))
                    }
                    let accepted: [String: Any] = [
                        "turnId": "turn-recovery", "streamId": "stream-recovery", "status": "queued",
                        "message": [
                            "id": messageId ?? "accepted-message", "role": "user",
                            "text": turn["text"] as? String ?? "", "createdAt": "2026-11-24T12:00:00Z",
                        ],
                    ]
                    return (202, "application/json", (try? JSONSerialization.data(withJSONObject: accepted)) ?? Data())
                case ("GET", "/api/aiden/v1/chats/chat-progress-lifecycle"):
                    return host.chatJSON().map { (200, "application/json", $0) } ?? fixture?.response(request)
                default:
                    return fixture?.response(request)
                }
            }
            let preferences = try previous?.preferences
                ?? AidenModelPreferenceStore(defaults: XCTUnwrap(UserDefaults(suiteName: "AidenAgentSlider.\(UUID())")))
            let model = try await makeProgressLifecycleModel(
                mode: .denied,
                cache: AidenChatCache(root: root.appending(path: "cache")),
                draftStore: AidenChatDraftStore(root: root.appending(path: "drafts")),
                modelPreferenceStore: preferences,
                initialChat: initialChat,
                responseOverride: { respond($0, fixture: nil) },
                extraCapabilities: [.chatAgentSlider]
            )
            let fixture = AidenStreamRecoveryFixture(chat: model.chat)
            // A relaunch finds the Mac's chat as it left it.
            if previous == nil { host.start(from: model.chat) }
            AidenChatProgressLifecycleURLProtocol.setResponseOverride { respond($0, fixture: fixture) }
            await model.load(observeProgress: false)
            return (model, turns, offer, preferences)
        }
        func sentTurn(_ turns: AidenRecordedTurnStarts) throws -> AidenTurnStart {
            try JSONDecoder().decode(AidenTurnStart.self, from: XCTUnwrap(turns.values.last?.body))
        }

        // Nothing picked: the turn runs on the Mac's last stop. The Mac stores
        // no level when it makes a chat, so the first send asks it to keep it.
        let (untouched, untouchedTurns, _, _) = try await launch(macOffersSlider: true)
        XCTAssertEqual(untouched.agentSliderState?.currentStop?.id, "fast", "a new chat starts on the Mac's last stop, not home")
        XCTAssertTrue(untouched.agentSliderState?.canResetToHome ?? false)
        untouched.draft = "Hello"
        await untouched.send()
        try await waitUntil { untouchedTurns.count == 1 }
        let opening = try sentTurn(untouchedTurns)
        XCTAssertEqual(opening.thinkingLevel, "low")
        XCTAssertEqual(opening.saveSelection, true, "a new chat's first send keeps the stop it started on")
        // The Mac's chat comes back: it stays on the stop, and so does the next turn.
        // Let the turn's stream work end first: its own reconcile supersedes one still in flight.
        try await waitForStreamWorkToEnd(untouched)
        let reconciled = await untouched.reconcileChat(context: untouched.owner)
        XCTAssertTrue(reconciled)
        XCTAssertEqual(untouched.chat.thinkingLevel, "low")
        XCTAssertEqual(untouched.agentSliderState?.currentStop?.id, "fast", "the Mac's chat moved the chip off its stop")
        untouched.draft = "Again"
        try await waitUntil { untouched.canSend }
        await untouched.send()
        try await waitUntil { untouchedTurns.count == 2 }
        let reply = try sentTurn(untouchedTurns)
        XCTAssertEqual(reply.modelId, "small")
        XCTAssertEqual(reply.thinkingLevel, "low", "the second turn left the stop")
        XCTAssertNil(reply.saveSelection, "a later send with no pick never changes the chat's saved level")
        untouched.stopProgressObservation()

        let (model, turns, _, _) = try await launch(macOffersSlider: true)
        model.resetAgentSliderToHome()
        XCTAssertEqual(model.agentSliderState?.currentStop?.id, "mid")
        XCTAssertFalse(model.agentSliderState?.canResetToHome ?? true)
        model.stepAgentSlider(-1)
        XCTAssertEqual(model.turnModelSelection, AidenChatModelSelection(providerId: "acme", modelId: "small", thinkingLevel: "low"))
        model.stepAgentSlider(-1)
        XCTAssertEqual(model.agentSliderState?.currentStop?.id, "fast", "the left end goes no further")

        model.selectAgentSliderStop(id: "big")
        XCTAssertEqual(model.agentSliderState?.currentStop?.id, "big")
        model.draft = "Hello"
        await model.send()
        try await waitUntil { turns.count == 1 }
        let sent = try sentTurn(turns)
        XCTAssertEqual(sent.providerId, "acme")
        XCTAssertEqual(sent.modelId, "large")
        XCTAssertNil(sent.thinkingLevel, "Big sets no level, so the turn sends none")
        XCTAssertEqual(sent.saveSelection, true, "a stop picked on the phone is the chat's from now on")
        model.stopProgressObservation()

        let (older, _, offer, _) = try await launch(macOffersSlider: false)
        XCTAssertNil(older.agentSlider)
        XCTAssertNil(older.agentSliderState)
        XCTAssertEqual(older.turnModelSelection, AidenChatModelSelection(providerId: "acme", modelId: "small", thinkingLevel: "medium"))
        older.selectAgentSliderStop(id: "big")
        XCTAssertEqual(older.selectedModelId, "small", "without the slider a stop can't move the chat")

        // The Mac starts offering the slider after the catalog loaded.
        offer.slider.withLock { $0 = true }
        await older.coordinator.connectActiveInstallation()
        try await waitUntil { older.agentSlider != nil }
        older.reconcileAgentSliderAvailability()
        XCTAssertEqual(older.agentSliderState?.currentStop?.id, "fast", "a late grant puts the chat on the Mac's last stop")
        XCTAssertEqual(older.turnModelSelection.thinkingLevel, "low")
        older.stopProgressObservation()

        // A new chat's first send fails before the grant arrives. Its retry
        // keeps the saved request and key, so it can't ask the Mac to keep the
        // stop. The grant moves the chip to the Mac's last stop, but the chat
        // stays on the stop the turn ran on, and the next send asks for it.
        let (early, earlyTurns, earlyOffer, _) = try await launch(macOffersSlider: false)
        earlyOffer.failsTurns.withLock { $0 = true }
        early.draft = "Hello"
        await early.send()
        XCTAssertEqual(earlyTurns.count, 1)
        XCTAssertNotNil(early.pendingSend, "a 503 leaves the send to retry")
        let first = try sentTurn(earlyTurns)
        XCTAssertEqual(first.thinkingLevel, "medium")
        XCTAssertNil(first.saveSelection)
        earlyOffer.slider.withLock { $0 = true }
        await early.coordinator.connectActiveInstallation()
        try await waitUntil { early.agentSlider != nil }
        early.reconcileAgentSliderAvailability()
        XCTAssertEqual(early.agentSliderState?.currentStop?.id, "fast", "the grant re-resolves the derived chip")
        earlyOffer.failsTurns.withLock { $0 = false }
        await early.send(retry: true)
        try await waitUntil { earlyTurns.count == 2 }
        XCTAssertEqual(earlyTurns.values[1].key, earlyTurns.values[0].key, "a retry reuses its Idempotency-Key")
        // The Mac digests a key-sorted form of the body, so compare the JSON, not its bytes.
        let bodies = try earlyTurns.values.prefix(2).map { try XCTUnwrap(JSONSerialization.jsonObject(with: XCTUnwrap($0.body)) as? NSDictionary) }
        XCTAssertEqual(bodies[1], bodies[0], "the Mac refuses a changed body under the same key")
        XCTAssertEqual(early.agentSliderState?.currentStop?.id, "mid", "the chat left the stop its first turn ran on")
        try await waitForStreamWorkToEnd(early)
        let earlyReconciled = await early.reconcileChat(context: early.owner)
        XCTAssertTrue(earlyReconciled)
        XCTAssertNil(early.chat.thinkingLevel, "the Mac kept no level from the retry")
        XCTAssertEqual(early.agentSliderState?.currentStop?.id, "mid", "the accepted retry dropped the chat to Custom")
        early.draft = "Again"
        try await waitUntil { early.canSend }
        await early.send()
        try await waitUntil { earlyTurns.count == 3 }
        let kept = try sentTurn(earlyTurns)
        XCTAssertEqual(kept.modelId, "small")
        XCTAssertEqual(kept.thinkingLevel, "medium")
        XCTAssertEqual(kept.saveSelection, true, "the next send asks the Mac to keep the stop the chat started on")
        early.stopProgressObservation()

        // The first send reaches the Mac but its reply is lost, and a refresh
        // shows the message before the retry is accepted. The retry is still
        // the chat's first send, so the chat still keeps its stop.
        let (lost, lostTurns, lostOffer, _) = try await launch(macOffersSlider: false)
        lostOffer.failsTurns.withLock { $0 = true }
        lostOffer.losesReplies.withLock { $0 = true }
        lost.draft = "Hello"
        await lost.send()
        XCTAssertNotNil(lost.pendingSend)
        lostOffer.slider.withLock { $0 = true }
        await lost.coordinator.connectActiveInstallation()
        try await waitUntil { lost.agentSlider != nil }
        lost.reconcileAgentSliderAvailability()
        let lostRefreshed = await lost.reconcileChat(context: lost.owner)
        XCTAssertTrue(lostRefreshed)
        XCTAssertTrue(lost.chat.messages.contains { $0.id == "host-message-1" }, "the refresh shows the message the Mac ran")
        XCTAssertNotNil(lost.pendingSend, "the send still waits for its answer")
        lostOffer.failsTurns.withLock { $0 = false }
        await lost.send(retry: true)
        try await waitUntil { lostTurns.count == 2 }
        XCTAssertEqual(lost.agentSliderState?.currentStop?.id, "mid", "a refresh before the retry lost the chat's stop")
        XCTAssertEqual(
            lost.chat.messages.filter { $0.role == .user }.map(\.id), ["host-message-1"],
            "the Mac replayed the message it ran, so the chat shows it once"
        )
        try await waitUntil { lost.streamState?.isTerminal != false }
        lost.draft = "Again"
        try await waitUntil { lost.canSend }
        await lost.send()
        try await waitUntil { lostTurns.count == 3 }
        let lostKept = try sentTurn(lostTurns)
        XCTAssertEqual(lostKept.thinkingLevel, "medium")
        XCTAssertEqual(lostKept.saveSelection, true)
        lost.stopProgressObservation()

        // The Mac is forgotten while the retry is out: nothing about the
        // chat's stop is left behind for it.
        let (forgotten, forgottenTurns, forgottenOffer, forgottenPreferences) = try await launch(macOffersSlider: false)
        forgottenOffer.failsTurns.withLock { $0 = true }
        forgotten.draft = "Hello"
        await forgotten.send()
        XCTAssertNotNil(forgotten.pendingSend)
        forgottenOffer.slider.withLock { $0 = true }
        await forgotten.coordinator.connectActiveInstallation()
        try await waitUntil { forgotten.agentSlider != nil }
        forgotten.reconcileAgentSliderAvailability()
        forgottenOffer.failsTurns.withLock { $0 = false }
        let held = expectation(description: "retry held")
        AidenChatProgressLifecycleURLProtocol.holdNextRequest(endingIn: "/turns") { held.fulfill() }
        let retrying = Task { await forgotten.send(retry: true) }
        await fulfillment(of: [held], timeout: 3)
        await forgotten.coordinator.removeInstallation("instance-progress-lifecycle")
        AidenChatProgressLifecycleURLProtocol.releaseHeldRequest()
        await retrying.value
        XCTAssertEqual(forgottenTurns.count, 2)
        XCTAssertNil(
            forgottenPreferences.chatSelection(for: "instance-progress-lifecycle", chatID: forgotten.chat.id),
            "a forgotten Mac's chat kept a stop on the phone"
        )
        forgotten.stopProgressObservation()

        // A new chat's first send goes out before `GET /models` answers, so
        // it names the chat's model with no level and runs on the model's own
        // setting, which no stop names. New chats start on Fast on this phone,
        // so once the catalog and the grant land the chat keeps that stop,
        // not a level-less pick that reads Custom, and the next send asks the
        // Mac to keep a level.
        let unlistedChat = try AidenRemoteJSONDecoder.decode(AidenChat.self, from: Data(
            #"{"id":"chat-progress-lifecycle","workspaceId":"workspace-1","title":"Progress lifecycle","providerId":"acme","modelId":"small","messages":[],"createdAt":"2026-09-14T12:00:00Z","updatedAt":"2026-09-14T12:00:01Z","revision":"revision-1"}"#.utf8
        ))
        let (unlisted, unlistedTurns, unlistedOffer, unlistedPreferences) = try await launch(
            macOffersSlider: false, catalogAnswers: false, initialChat: unlistedChat
        )
        XCTAssertNil(unlisted.catalog)
        unlistedPreferences.remember(
            AidenChatModelSelection(providerId: "acme", modelId: "small", thinkingLevel: "low"), for: "instance-progress-lifecycle"
        )
        unlistedOffer.failsTurns.withLock { $0 = true }
        unlisted.draft = "Hello"
        await unlisted.send()
        XCTAssertNotNil(unlisted.pendingSend)
        let unlistedFirst = try sentTurn(unlistedTurns)
        XCTAssertEqual(unlistedFirst.modelId, "small")
        XCTAssertNil(unlistedFirst.thinkingLevel, "with no catalog the phone knows no level to send")
        XCTAssertNil(unlistedFirst.saveSelection)
        unlistedOffer.slider.withLock { $0 = true }
        unlistedOffer.catalogFails.withLock { $0 = false }
        await unlisted.coordinator.connectActiveInstallation()
        await unlisted.reload(observeProgress: false)
        try await waitUntil { unlisted.agentSlider != nil }
        unlisted.reconcileAgentSliderAvailability()
        XCTAssertEqual(unlisted.agentSliderState?.currentStop?.id, "fast", "the catalog puts the new chat where new chats start")
        unlistedOffer.failsTurns.withLock { $0 = false }
        await unlisted.send(retry: true)
        XCTAssertEqual(unlistedTurns.count, 2)
        XCTAssertNil(unlisted.pendingSend, "the Mac accepted the retry")
        XCTAssertEqual(unlisted.agentSliderState?.currentStop?.id, "fast", "a send with no level put the chat in Custom")
        XCTAssertEqual(
            unlistedPreferences.chatSelection(for: "instance-progress-lifecycle", chatID: unlisted.chat.id),
            AidenChatModelSelection(providerId: "acme", modelId: "small", thinkingLevel: "low")
        )
        try await waitForStreamWorkToEnd(unlisted)
        let unlistedReconciled = await unlisted.reconcileChat(context: unlisted.owner)
        XCTAssertTrue(unlistedReconciled)
        XCTAssertEqual(unlisted.agentSliderState?.currentStop?.id, "fast", "the Mac's level-less chat dropped the chip to Custom")
        unlisted.draft = "Again"
        try await waitUntil { unlisted.canSend }
        await unlisted.send()
        try await waitUntil { unlistedTurns.count == 3 }
        let unlistedKept = try sentTurn(unlistedTurns)
        XCTAssertEqual(unlistedKept.thinkingLevel, "low")
        XCTAssertEqual(unlistedKept.saveSelection, true, "the next send asks the Mac to keep the stop")
        for recorded in unlistedTurns.values {
            let turn = try JSONDecoder().decode(AidenTurnStart.self, from: XCTUnwrap(recorded.body))
            XCTAssertFalse(turn.saveSelection == true && turn.thinkingLevel == nil, "a send asked the Mac to save no level")
        }
        unlisted.stopProgressObservation()

        // The same first send, but the catalog and the grant land while its
        // POST is still out, after the optimistic message has filled the
        // chat. The send still meant "start where a new chat starts", so the
        // chip resolves to that stop at once and the Mac's acceptance keeps it.
        let (racing, racingTurns, racingOffer, racingPreferences) = try await launch(
            macOffersSlider: false, catalogAnswers: false, initialChat: unlistedChat
        )
        XCTAssertNil(racing.catalog)
        racingPreferences.remember(
            AidenChatModelSelection(providerId: "acme", modelId: "small", thinkingLevel: "low"), for: "instance-progress-lifecycle"
        )
        racingOffer.slider.withLock { $0 = true }
        await racing.coordinator.connectActiveInstallation()
        racingOffer.catalogFails.withLock { $0 = false }
        let catalogHeld = expectation(description: "catalog held")
        AidenChatProgressLifecycleURLProtocol.holdNextRequest(endingIn: "/models") { catalogHeld.fulfill() }
        let reloading = Task { await racing.reload(observeProgress: false) }
        await fulfillment(of: [catalogHeld], timeout: 3)
        let releaseCatalog = try XCTUnwrap(AidenChatProgressLifecycleURLProtocol.takeHeldRequest())
        racing.draft = "Hello"
        try await waitUntil { racing.canSend }
        let turnHeld = expectation(description: "first send held")
        AidenChatProgressLifecycleURLProtocol.holdNextRequest(endingIn: "/turns") { turnHeld.fulfill() }
        let racingSend = Task { await racing.send() }
        await fulfillment(of: [turnHeld], timeout: 3)
        let racingFirst = try sentTurn(racingTurns)
        XCTAssertNil(racingFirst.thinkingLevel, "with no catalog the phone knows no level to send")
        XCTAssertNil(racingFirst.saveSelection)
        releaseCatalog()
        await reloading.value
        XCTAssertNotNil(racing.agentSlider)
        XCTAssertEqual(racing.agentSliderState?.currentStop?.id, "fast", "the catalog read the sending chat's optimistic message as its own")
        AidenChatProgressLifecycleURLProtocol.releaseHeldRequest()
        await racingSend.value
        XCTAssertEqual(racingTurns.count, 1)
        XCTAssertNil(racing.pendingSend, "the Mac accepted the send")
        XCTAssertEqual(racing.agentSliderState?.currentStop?.id, "fast", "the accepted send left the chat in Custom")
        XCTAssertEqual(
            racingPreferences.chatSelection(for: "instance-progress-lifecycle", chatID: racing.chat.id),
            AidenChatModelSelection(providerId: "acme", modelId: "small", thinkingLevel: "low"),
            "the chat's stop wasn't kept to send"
        )
        try await waitForStreamWorkToEnd(racing)
        let racingReconciled = await racing.reconcileChat(context: racing.owner)
        XCTAssertTrue(racingReconciled)
        XCTAssertEqual(racing.agentSliderState?.currentStop?.id, "fast", "the Mac's level-less chat dropped the chip to Custom")
        racing.draft = "Again"
        try await waitUntil { racing.canSend }
        await racing.send()
        try await waitUntil { racingTurns.count == 2 }
        let racingKept = try sentTurn(racingTurns)
        XCTAssertEqual(racingKept.modelId, "small")
        XCTAssertEqual(racingKept.thinkingLevel, "low")
        XCTAssertEqual(racingKept.saveSelection, true, "the next send didn't ask the Mac to keep the stop")
        racing.stopProgressObservation()

        // Another new chat on this phone changes where new chats start while
        // this first send waits for the catalog and then for the Mac. The
        // send keeps the start it was built with: the remembered choice is
        // shared by every new chat for this Mac, so it can't be read later.
        let small = { (level: String?) in AidenChatModelSelection(providerId: "acme", modelId: "small", thinkingLevel: level) }
        let big = AidenChatModelSelection(providerId: "acme", modelId: "large", thinkingLevel: nil)
        let (crossing, crossingTurns, crossingOffer, crossingPreferences) = try await launch(
            macOffersSlider: false, catalogAnswers: false, initialChat: unlistedChat
        )
        crossingPreferences.remember(small("medium"), for: "instance-progress-lifecycle")
        crossingOffer.slider.withLock { $0 = true }
        await crossing.coordinator.connectActiveInstallation()
        crossingOffer.catalogFails.withLock { $0 = false }
        let crossingCatalogHeld = expectation(description: "crossing catalog held")
        AidenChatProgressLifecycleURLProtocol.holdNextRequest(endingIn: "/models") { crossingCatalogHeld.fulfill() }
        let crossingReload = Task { await crossing.reload(observeProgress: false) }
        await fulfillment(of: [crossingCatalogHeld], timeout: 3)
        let releaseCrossingCatalog = try XCTUnwrap(AidenChatProgressLifecycleURLProtocol.takeHeldRequest())
        crossing.draft = "Hello"
        try await waitUntil { crossing.canSend }
        let crossingTurnHeld = expectation(description: "crossing send held")
        AidenChatProgressLifecycleURLProtocol.holdNextRequest(endingIn: "/turns") { crossingTurnHeld.fulfill() }
        let crossingSend = Task { await crossing.send() }
        await fulfillment(of: [crossingTurnHeld], timeout: 3)
        XCTAssertNil(try sentTurn(crossingTurns).thinkingLevel)
        // A pick in another new chat moves new chats to Big before the catalog lands…
        crossingPreferences.remember(big, for: "instance-progress-lifecycle")
        releaseCrossingCatalog()
        await crossingReload.value
        XCTAssertEqual(crossing.agentSliderState?.currentStop?.id, "mid", "another chat's pick moved this send's start")
        // …and to Fast before the Mac answers.
        crossingPreferences.remember(small("low"), for: "instance-progress-lifecycle")
        AidenChatProgressLifecycleURLProtocol.releaseHeldRequest()
        await crossingSend.value
        XCTAssertNil(crossing.pendingSend, "the Mac accepted the send")
        XCTAssertEqual(crossing.agentSliderState?.currentStop?.id, "mid", "another chat's pick moved the stop this send kept")
        XCTAssertEqual(crossingPreferences.chatSelection(for: "instance-progress-lifecycle", chatID: crossing.chat.id), small("medium"))
        try await waitUntil { crossing.streamState?.isTerminal != false }
        crossing.draft = "Again"
        try await waitUntil { crossing.canSend }
        await crossing.send()
        try await waitUntil { crossingTurns.count == 2 }
        XCTAssertEqual(try sentTurn(crossingTurns).thinkingLevel, "medium")
        XCTAssertEqual(try sentTurn(crossingTurns).saveSelection, true)
        crossing.stopProgressObservation()

        // A first send built while new chats started on another model keeps
        // nothing: its chat is on Small, and Big isn't a stop on Small. That
        // holds while the optimistic message is the chat's only one.
        let (elsewhere, elsewhereTurns, elsewhereOffer, elsewherePreferences) = try await launch(
            macOffersSlider: false, catalogAnswers: false, initialChat: unlistedChat
        )
        elsewherePreferences.remember(big, for: "instance-progress-lifecycle")
        elsewhereOffer.slider.withLock { $0 = true }
        await elsewhere.coordinator.connectActiveInstallation()
        elsewhereOffer.catalogFails.withLock { $0 = false }
        let elsewhereCatalogHeld = expectation(description: "elsewhere catalog held")
        AidenChatProgressLifecycleURLProtocol.holdNextRequest(endingIn: "/models") { elsewhereCatalogHeld.fulfill() }
        let elsewhereReload = Task { await elsewhere.reload(observeProgress: false) }
        await fulfillment(of: [elsewhereCatalogHeld], timeout: 3)
        let releaseElsewhereCatalog = try XCTUnwrap(AidenChatProgressLifecycleURLProtocol.takeHeldRequest())
        elsewhere.draft = "Hello"
        try await waitUntil { elsewhere.canSend }
        let elsewhereTurnHeld = expectation(description: "elsewhere send held")
        AidenChatProgressLifecycleURLProtocol.holdNextRequest(endingIn: "/turns") { elsewhereTurnHeld.fulfill() }
        let elsewhereSend = Task { await elsewhere.send() }
        await fulfillment(of: [elsewhereTurnHeld], timeout: 3)
        XCTAssertEqual(try sentTurn(elsewhereTurns).modelId, "small")
        releaseElsewhereCatalog()
        await elsewhereReload.value
        XCTAssertEqual(elsewhere.selectedModelId, "small", "the sending chat read as empty and took new chats' model")
        XCTAssertNil(elsewhere.agentSliderState?.currentStop, "a level-less Small is no stop")
        AidenChatProgressLifecycleURLProtocol.releaseHeldRequest()
        await elsewhereSend.value
        XCTAssertNil(elsewhere.pendingSend)
        XCTAssertNil(elsewherePreferences.chatSelection(for: "instance-progress-lifecycle", chatID: elsewhere.chat.id), "a stop on another model was held")
        try await waitUntil { elsewhere.streamState?.isTerminal != false }
        elsewhere.draft = "Again"
        try await waitUntil { elsewhere.canSend }
        await elsewhere.send()
        try await waitUntil { elsewhereTurns.count == 2 }
        XCTAssertEqual(try sentTurn(elsewhereTurns).modelId, "small")
        XCTAssertNil(try sentTurn(elsewhereTurns).thinkingLevel)
        XCTAssertNil(try sentTurn(elsewhereTurns).saveSelection)
        elsewhere.stopProgressObservation()

        // A first send made before the catalog reaches the Mac, but its reply
        // is lost and the app quits with it saved. After a relaunch the Mac's
        // copy of the message fills the chat, and the saved send, still
        // waiting, shows the start it was built with, not whatever new chats
        // start on now.
        let (waiting, waitingTurns, waitingOffer, waitingPreferences) = try await launch(
            macOffersSlider: false, catalogAnswers: false, initialChat: unlistedChat
        )
        waitingPreferences.remember(small("medium"), for: "instance-progress-lifecycle")
        waitingOffer.failsTurns.withLock { $0 = true }
        waitingOffer.losesReplies.withLock { $0 = true }
        waiting.draft = "Hello"
        await waiting.send()
        XCTAssertNotNil(waiting.pendingSend)
        XCTAssertNil(try sentTurn(waitingTurns).thinkingLevel)
        waiting.stopProgressObservation()
        waitingPreferences.remember(big, for: "instance-progress-lifecycle")
        let (relaunched, relaunchedTurns, _, relaunchedPreferences) = try await launch(
            macOffersSlider: true, initialChat: unlistedChat, relaunching: (waitingOffer, waitingPreferences)
        )
        try await waitUntil { relaunched.agentSlider != nil && relaunched.pendingSend != nil }
        _ = await relaunched.reconcileChat(context: relaunched.owner)
        XCTAssertTrue(relaunched.chat.messages.contains { $0.id == "host-message-1" }, "the Mac's copy of the message fills the chat")
        XCTAssertEqual(relaunched.agentSliderState?.currentStop?.id, "mid", "the saved send lost the start it was built with")
        // The person then picks Fast for the chat on the Mac. That level is
        // the chat's own now: the phone shows it and, once the retry is
        // accepted, keeps nothing of its own to save over it.
        waitingOffer.host.pickLevelOnMac("low")
        _ = await relaunched.reconcileChat(context: relaunched.owner)
        XCTAssertEqual(relaunched.chat.thinkingLevel, "low")
        XCTAssertEqual(relaunched.agentSliderState?.currentStop?.id, "fast", "the waiting send hid the level the Mac saved")
        waitingOffer.failsTurns.withLock { $0 = false }
        await relaunched.send(retry: true)
        XCTAssertNil(relaunched.pendingSend, "the Mac replayed the send it ran")
        XCTAssertNil(relaunchedPreferences.chatSelection(for: "instance-progress-lifecycle", chatID: relaunched.chat.id))
        try await waitUntil { relaunched.streamState?.isTerminal != false }
        relaunched.draft = "Again"
        try await waitUntil { relaunched.canSend }
        await relaunched.send()
        try await waitUntil { relaunchedTurns.count == 2 }
        XCTAssertEqual(try sentTurn(relaunchedTurns).thinkingLevel, "low")
        XCTAssertNil(try sentTurn(relaunchedTurns).saveSelection, "the phone saved over the level picked on the Mac")
        relaunched.stopProgressObservation()

        // The same lost reply, and the person picks Small at its own setting,
        // which is what the waiting send named, before tapping Retry. That
        // pick is newer than the send, so the accepted retry keeps it.
        func lostFirstSend() async throws -> (AidenChatViewModel, AidenRecordedTurnStarts, Offer, AidenModelPreferenceStore) {
            let (chat, turns, offer, preferences) = try await launch(
                macOffersSlider: false, catalogAnswers: false, initialChat: unlistedChat
            )
            preferences.remember(small("low"), for: "instance-progress-lifecycle")
            offer.failsTurns.withLock { $0 = true }
            offer.losesReplies.withLock { $0 = true }
            chat.draft = "Hello"
            await chat.send()
            XCTAssertNotNil(chat.pendingSend)
            offer.slider.withLock { $0 = true }
            offer.catalogFails.withLock { $0 = false }
            await chat.coordinator.connectActiveInstallation()
            await chat.reload(observeProgress: false)
            try await waitUntil { chat.agentSlider != nil }
            chat.reconcileAgentSliderAvailability()
            _ = await chat.reconcileChat(context: chat.owner)
            XCTAssertTrue(chat.chat.messages.contains { $0.id == "host-message-1" })
            XCTAssertEqual(chat.agentSliderState?.currentStop?.id, "fast", "the waiting send shows where new chats start")
            offer.failsTurns.withLock { $0 = false }
            return (chat, turns, offer, preferences)
        }
        let (picked, pickedTurns, _, pickedPreferences) = try await lostFirstSend()
        picked.selectModel(providerId: "acme", modelId: "small", thinkingLevel: nil)
        XCTAssertNil(picked.agentSliderState?.currentStop)
        await picked.send(retry: true)
        XCTAssertNil(picked.pendingSend)
        XCTAssertNil(picked.agentSliderState?.currentStop, "the retry's start replaced a newer pick")
        XCTAssertNil(pickedPreferences.chatSelection(for: "instance-progress-lifecycle", chatID: picked.chat.id))
        try await waitUntil { picked.streamState?.isTerminal != false }
        picked.draft = "Again"
        try await waitUntil { picked.canSend }
        await picked.send()
        try await waitUntil { pickedTurns.count == 3 }
        XCTAssertNil(try sentTurn(pickedTurns).thinkingLevel, "the retry's start replaced a newer pick")
        XCTAssertNil(try sentTurn(pickedTurns).saveSelection)
        picked.stopProgressObservation()

        // The same pick, but the app quits before Retry. The pick comes back
        // with the chat after the relaunch and is still newer than the send.
        let (pickedBeforeQuit, _, quitOffer, quitPreferences) = try await lostFirstSend()
        pickedBeforeQuit.selectModel(providerId: "acme", modelId: "small", thinkingLevel: nil)
        pickedBeforeQuit.stopProgressObservation()
        let (reopened, reopenedTurns, _, reopenedPreferences) = try await launch(
            macOffersSlider: true, initialChat: unlistedChat, relaunching: (quitOffer, quitPreferences)
        )
        try await waitUntil { reopened.agentSlider != nil && reopened.pendingSend != nil }
        _ = await reopened.reconcileChat(context: reopened.owner)
        XCTAssertNil(reopened.agentSliderState?.currentStop, "the pick made before the relaunch was lost")
        await reopened.send(retry: true)
        XCTAssertNil(reopened.pendingSend)
        XCTAssertNil(reopened.agentSliderState?.currentStop, "the retry's start replaced a pick made before the relaunch")
        XCTAssertNil(reopenedPreferences.chatSelection(for: "instance-progress-lifecycle", chatID: reopened.chat.id))
        try await waitUntil { reopened.streamState?.isTerminal != false }
        reopened.draft = "Again"
        try await waitUntil { reopened.canSend }
        await reopened.send()
        try await waitUntil { reopenedTurns.count == 2 }
        XCTAssertNil(try sentTurn(reopenedTurns).thinkingLevel, "the retry's start replaced a pick made before the relaunch")
        XCTAssertNil(try sentTurn(reopenedTurns).saveSelection)
        reopened.stopProgressObservation()

        // With no pick, a relaunch before Retry still holds where new chats
        // started when the send was built.
        let (unpicked, _, unpickedOffer, unpickedPreferences) = try await lostFirstSend()
        unpicked.stopProgressObservation()
        let (resumed, resumedTurns, _, resumedPreferences) = try await launch(
            macOffersSlider: true, initialChat: unlistedChat, relaunching: (unpickedOffer, unpickedPreferences)
        )
        try await waitUntil { resumed.agentSlider != nil && resumed.pendingSend != nil }
        _ = await resumed.reconcileChat(context: resumed.owner)
        XCTAssertEqual(resumed.agentSliderState?.currentStop?.id, "fast")
        await resumed.send(retry: true)
        XCTAssertNil(resumed.pendingSend)
        XCTAssertEqual(resumed.agentSliderState?.currentStop?.id, "fast", "the relaunch dropped the start the send was built with")
        XCTAssertEqual(resumedPreferences.chatSelection(for: "instance-progress-lifecycle", chatID: resumed.chat.id), small("low"))
        try await waitUntil { resumed.streamState?.isTerminal != false }
        resumed.draft = "Again"
        try await waitUntil { resumed.canSend }
        await resumed.send()
        try await waitUntil { resumedTurns.count == 2 }
        XCTAssertEqual(try sentTurn(resumedTurns).thinkingLevel, "low")
        XCTAssertEqual(try sentTurn(resumedTurns).saveSelection, true)
        resumed.stopProgressObservation()

        // An existing chat: the person picks Fast on the phone before the grant
        // reaches it, so the send carries the pick but can't ask the Mac to
        // keep it. The reply is lost and the app quits before Retry. The pick
        // that comes back with the chat is the send's own, so the accepted
        // retry still holds it, and the next send asks the Mac to keep it.
        let existingChat = try AidenRemoteJSONDecoder.decode(AidenChat.self, from: Data(
            #"{"id":"chat-progress-lifecycle","workspaceId":"workspace-1","title":"Progress lifecycle","providerId":"acme","modelId":"small","messages":[{"id":"message-u1","role":"user","text":"Review the protocol.","createdAt":"2026-09-14T12:00:00Z"},{"id":"message-a1","role":"assistant","text":"Done.","createdAt":"2026-09-14T12:00:01Z"}],"createdAt":"2026-09-14T12:00:00Z","updatedAt":"2026-09-14T12:00:01Z","revision":"revision-2"}"#.utf8
        ))
        let (pickedEarly, pickedEarlyTurns, earlyPickOffer, earlyPickPreferences) = try await launch(
            macOffersSlider: false, initialChat: existingChat
        )
        XCTAssertNil(pickedEarly.agentSlider)
        XCTAssertEqual(pickedEarly.turnModelSelection, small("medium"), "the chat runs at its model's own level")
        pickedEarly.selectModel(providerId: "acme", modelId: "small", thinkingLevel: "low")
        earlyPickOffer.failsTurns.withLock { $0 = true }
        earlyPickOffer.losesReplies.withLock { $0 = true }
        pickedEarly.draft = "Hello"
        await pickedEarly.send()
        XCTAssertNotNil(pickedEarly.pendingSend)
        XCTAssertEqual(try sentTurn(pickedEarlyTurns).thinkingLevel, "low")
        XCTAssertNil(try sentTurn(pickedEarlyTurns).saveSelection, "without the grant a send can't ask the Mac to keep a level")
        pickedEarly.stopProgressObservation()
        earlyPickOffer.failsTurns.withLock { $0 = false }
        let (pickRelaunched, pickRelaunchedTurns, _, pickRelaunchedPreferences) = try await launch(
            macOffersSlider: true, initialChat: existingChat, relaunching: (earlyPickOffer, earlyPickPreferences)
        )
        try await waitUntil { pickRelaunched.agentSlider != nil && pickRelaunched.pendingSend != nil }
        _ = await pickRelaunched.reconcileChat(context: pickRelaunched.owner)
        XCTAssertEqual(pickRelaunched.agentSliderState?.currentStop?.id, "fast", "the pick made before the relaunch was lost")
        await pickRelaunched.send(retry: true)
        XCTAssertNil(pickRelaunched.pendingSend, "the Mac replayed the send it ran")
        XCTAssertEqual(pickRelaunched.agentSliderState?.currentStop?.id, "fast", "the relaunch lost the stop the send carried")
        XCTAssertEqual(
            pickRelaunchedPreferences.chatSelection(for: "instance-progress-lifecycle", chatID: pickRelaunched.chat.id), small("low"),
            "the relaunch lost the stop the send carried"
        )
        try await waitUntil { pickRelaunched.streamState?.isTerminal != false }
        pickRelaunched.draft = "Again"
        try await waitUntil { pickRelaunched.canSend }
        await pickRelaunched.send()
        try await waitUntil { pickRelaunchedTurns.count == 2 }
        XCTAssertEqual(try sentTurn(pickRelaunchedTurns).thinkingLevel, "low")
        XCTAssertEqual(try sentTurn(pickRelaunchedTurns).saveSelection, true, "the next send didn't ask the Mac to keep the picked stop")
        pickRelaunched.stopProgressObservation()

        // A new chat's first send carries where new chats start before the
        // grant, and its reply is lost. Once the message shows, the person
        // picks another level and then the start's own again, in this session
        // or before a relaunch. That pick is newer than the send, which
        // couldn't ask the Mac to keep its level, so the accepted retry leaves
        // it unsent and the next send asks the Mac to keep it. The same holds
        // for a plain send in an existing chat, which carried no pick at all.
        for (relaunches, existing) in [(false, false), (true, false), (false, true), (true, true)] {
            let (built, builtTurns, builtOffer, builtPreferences) = try await launch(
                macOffersSlider: false, initialChat: existing ? existingChat : unlistedChat
            )
            builtOffer.failsTurns.withLock { $0 = true }
            builtOffer.losesReplies.withLock { $0 = true }
            built.draft = "Hello"
            await built.send()
            XCTAssertNotNil(built.pendingSend)
            let start = try sentTurn(builtTurns)
            let level = try XCTUnwrap(start.thinkingLevel, "the catalog gave the first send a level")
            XCTAssertNil(start.saveSelection)
            XCTAssertEqual(built.pendingSend?.keepsSelection, !existing, "only a new chat's first send keeps where it started")
            _ = await built.reconcileChat(context: built.owner)
            XCTAssertFalse(built.chat.messages.isEmpty)
            built.selectModel(providerId: "acme", modelId: "small", thinkingLevel: "high")
            built.selectModel(providerId: "acme", modelId: "small", thinkingLevel: level)
            var chat = built, turns = builtTurns, preferences = builtPreferences
            if relaunches {
                built.stopProgressObservation()
                builtOffer.failsTurns.withLock { $0 = false }
                (chat, turns, _, preferences) = try await launch(
                    macOffersSlider: true, initialChat: existing ? existingChat : unlistedChat,
                    relaunching: (builtOffer, builtPreferences)
                )
                try await waitUntil { chat.agentSlider != nil && chat.pendingSend != nil }
                _ = await chat.reconcileChat(context: chat.owner)
            } else {
                builtOffer.slider.withLock { $0 = true }
                await built.coordinator.connectActiveInstallation()
                try await waitUntil { built.agentSlider != nil }
                built.reconcileAgentSliderAvailability()
                builtOffer.failsTurns.withLock { $0 = false }
            }
            let picked = small(level)
            XCTAssertEqual(chat.turnModelSelection, picked)
            await chat.send(retry: true)
            XCTAssertNil(chat.pendingSend, "the Mac replayed the send it ran")
            XCTAssertEqual(chat.turnModelSelection, picked, "the accepted retry dropped the newer pick (relaunch: \(relaunches), existing chat: \(existing))")
            XCTAssertEqual(
                preferences.chatSelection(for: "instance-progress-lifecycle", chatID: chat.chat.id), picked,
                "the accepted retry erased the newer pick (relaunch: \(relaunches), existing chat: \(existing))"
            )
            try await waitUntil { chat.streamState?.isTerminal != false }
            chat.draft = "Again"
            try await waitUntil { chat.canSend }
            await chat.send()
            try await waitUntil { turns.count == (relaunches ? 2 : 3) }
            XCTAssertEqual(try sentTurn(turns).thinkingLevel, level)
            XCTAssertEqual(try sentTurn(turns).saveSelection, true, "the next send didn't ask the Mac to keep the pick (relaunch: \(relaunches), existing chat: \(existing))")
            chat.stopProgressObservation()
        }

        // With no choice of this phone's, a first send made before the catalog
        // carries no level, and the Mac picks one when it runs the turn. The
        // Mac's last level then moves to another stop on the same model
        // before the catalog arrives. Nothing is held from the new defaults:
        // the chat follows its own model and level, and no later send saves a
        // level nobody chose.
        do {
            let moved = #"{"providerId":"acme","modelId":"small","thinkingLevel":"medium"}"#
            let (unchosen, unchosenTurns, unchosenOffer, unchosenPreferences) = try await launch(
                macOffersSlider: false, catalogAnswers: false, initialChat: unlistedChat
            )
            unchosenOffer.failsTurns.withLock { $0 = true }
            unchosenOffer.losesReplies.withLock { $0 = true }
            unchosen.draft = "Hello"
            await unchosen.send()
            XCTAssertNotNil(unchosen.pendingSend)
            XCTAssertNil(try sentTurn(unchosenTurns).thinkingLevel)
            unchosenOffer.macDefaults.withLock { $0 = moved }
            unchosenOffer.slider.withLock { $0 = true }
            unchosenOffer.catalogFails.withLock { $0 = false }
            await unchosen.coordinator.connectActiveInstallation()
            await unchosen.reload(observeProgress: false)
            try await waitUntil { unchosen.agentSlider != nil }
            unchosen.reconcileAgentSliderAvailability()
            _ = await unchosen.reconcileChat(context: unchosen.owner)
            XCTAssertNil(unchosen.agentSliderState?.currentStop, "the waiting send took the Mac's new defaults \(moved)")
            unchosenOffer.failsTurns.withLock { $0 = false }
            await unchosen.send(retry: true)
            XCTAssertNil(unchosen.pendingSend)
            XCTAssertNil(unchosen.agentSliderState?.currentStop, "the accepted send held the Mac's new defaults \(moved)")
            XCTAssertNil(unchosenPreferences.chatSelection(for: "instance-progress-lifecycle", chatID: unchosen.chat.id))
            try await waitUntil { unchosen.streamState?.isTerminal != false }
            unchosen.draft = "Again"
            try await waitUntil { unchosen.canSend }
            await unchosen.send()
            try await waitUntil { unchosenTurns.count == 3 }
            XCTAssertEqual(try sentTurn(unchosenTurns).modelId, "small")
            XCTAssertNil(try sentTurn(unchosenTurns).thinkingLevel, "the next send carried a level nobody chose")
            XCTAssertNil(try sentTurn(unchosenTurns).saveSelection, "the next send saved a level nobody chose")
            unchosen.stopProgressObservation()
        }

        // The same lost reply, and the person checks the Mac and dismisses
        // the send. The chat then follows its own model and level.
        let (dismissed, dismissedTurns, _, _) = try await lostFirstSend()
        await dismissed.discardPendingSend()
        XCTAssertNil(dismissed.pendingSend)
        XCTAssertNil(dismissed.agentSliderState?.currentStop, "the dismissed send still set the chip")
        try await waitUntil { dismissed.streamState?.isTerminal != false }
        dismissed.draft = "Again"
        try await waitUntil { dismissed.canSend }
        await dismissed.send()
        try await waitUntil { dismissedTurns.count == 2 }
        XCTAssertNil(try sentTurn(dismissedTurns).thinkingLevel, "the next turn ran at a level the chat doesn't hold")
        dismissed.stopProgressObservation()

        // The phone holds the slider but the Mac sets one up only later: the
        // catalog refresh that brings it puts the chat on the Mac's last stop,
        // not the level the model menu filled in.
        let (later, _, laterOffer, _) = try await launch(macOffersSlider: true, catalogHasSlider: false)
        XCTAssertNil(later.agentSlider)
        XCTAssertEqual(later.turnModelSelection.thinkingLevel, "medium")
        laterOffer.catalogSlider.withLock { $0 = true }
        await later.reload(observeProgress: false)
        XCTAssertNotNil(later.agentSlider)
        XCTAssertEqual(later.agentSliderState?.currentStop?.id, "fast", "the refreshed catalog's slider kept the derived level")
        XCTAssertEqual(later.turnModelSelection.thinkingLevel, "low")
        later.stopProgressObservation()
    }

    @MainActor
    func testRefreshingCachedChatAdoptsDesktopModelWithoutARememberedPhoneDefault() async throws {
        let root = FileManager.default.temporaryDirectory.appending(path: "aiden-model-authority-\(UUID())")
        defer { try? FileManager.default.removeItem(at: root); AidenChatProgressLifecycleURLProtocol.reset() }
        let cachedJSON = #"{"id":"chat-progress-lifecycle","workspaceId":"workspace-1","title":"Cached","providerId":"openai","modelId":"old-model","messages":[{"id":"u1","role":"user","text":"Hello","createdAt":"2026-09-14T12:00:00Z"}],"createdAt":"2026-09-14T12:00:00Z","updatedAt":"2026-09-14T12:00:01Z","revision":"cached"}"#
        let catalogJSON = #"{"providers":[{"id":"openai","label":"OpenAI","models":[{"id":"old-model","label":"Old"}]},{"id":"google","label":"Google","models":[{"id":"desktop-model","label":"Desktop pick"}]}],"defaults":{"providerId":"openai","modelId":"old-model"}}"#
        let cached = try AidenRemoteJSONDecoder.decode(AidenChat.self, from: Data(cachedJSON.utf8))
        var refreshed = cached
        refreshed.providerId = "google"
        refreshed.modelId = "desktop-model"
        let host = AidenStreamRecoveryFixture(chat: refreshed)
        let model = try await makeProgressLifecycleModel(
            mode: .denied, cache: AidenChatCache(root: root), initialChat: cached,
            responseOverride: { request in
                if request.url?.path.hasSuffix("/models") == true {
                    return (200, "application/json", Data(catalogJSON.utf8))
                }
                return host.response(request)
            }
        )
        XCTAssertNil(testModelPreferences.selection(for: "instance-progress-lifecycle"))
        await model.load(observeProgress: false)
        XCTAssertEqual(model.chat.modelId, "desktop-model")
        XCTAssertEqual(model.selectedProviderId, "google")
        XCTAssertEqual(model.selectedModelId, "desktop-model")
        // An intentional unsent choice still wins over subsequent host refreshes.
        model.selectModel(providerId: "openai", modelId: "old-model", thinkingLevel: nil)
        await model.load(observeProgress: false)
        XCTAssertEqual(model.selectedModelId, "old-model")
        XCTAssertEqual(testModelPreferences.chatSelection(for: "instance-progress-lifecycle", chatID: cached.id)?.modelId, "old-model")
        XCTAssertNil(testModelPreferences.selection(for: "instance-progress-lifecycle"))
    }

    @MainActor
    func testTranscriptPublishesWhileCatalogIsHeldIncludingCatalogFailure() async throws {
        for fails in [false, true] {
            let root = FileManager.default.temporaryDirectory.appending(path: "aiden-catalog-delay-\(UUID())")
            defer { try? FileManager.default.removeItem(at: root); AidenChatProgressLifecycleURLProtocol.reset() }
            let cache = AidenChatCache(root: root)
            let published = expectation(description: "fresh transcript admitted before catalog release")
            let model = try await makeProgressLifecycleModel(mode: .denied, cache: cache) { _ in published.fulfill() }
            var remote = model.chat
            remote.messages = [AidenChatMessage(id: "fresh", role: .assistant, text: "Fresh transcript", createdAt: Date())]
            let fixture = AidenStreamRecoveryFixture(chat: remote)
            AidenChatProgressLifecycleURLProtocol.setResponseOverride { request in
                if request.url?.path.hasSuffix("/models") == true {
                    if fails {
                        return (503, "application/json", Data(#"{"error":{"code":"internal_error","message":"Catalog unavailable","requestId":"catalog","retryable":true}}"#.utf8))
                    }
                    return (200, "application/json", Data(#"{"providers":[{"id":"openai","label":"OpenAI","models":[{"id":"gpt-5.6","label":"Default"},{"id":"user-choice","label":"User choice"}]}],"defaults":{"providerId":"openai","modelId":"gpt-5.6"}}"#.utf8))
                }
                return fixture.response(request)
            }
            let held = expectation(description: "catalog held")
            AidenChatProgressLifecycleURLProtocol.holdNextRequest(endingIn: "/models") { held.fulfill() }
            let loading = Task { await model.load(observeProgress: false) }
            await fulfillment(of: [held, published], timeout: 3)
            XCTAssertEqual(model.chat.messages.map(\.text), ["Fresh transcript"])
            XCTAssertNil(model.catalog)
            let persisted = await cache.loadChat(instanceId: "instance-progress-lifecycle", chatId: model.chat.id)
            XCTAssertEqual(persisted?.messages.map(\.text), ["Fresh transcript"])
            // A choice made while the optional request is suspended owns the composer.
            model.selectModel(providerId: "openai", modelId: "user-choice", thinkingLevel: "high")
            AidenChatProgressLifecycleURLProtocol.releaseHeldRequest()
            await loading.value
            XCTAssertEqual(model.selectedModelId, "user-choice")
            XCTAssertEqual(model.selectedThinkingLevel, "high")
            XCTAssertEqual(model.catalog == nil, fails)
            XCTAssertEqual(model.chat.messages.map(\.text), ["Fresh transcript"])
            XCTAssertNil(model.presentedError)
            XCTAssertFalse(model.isLoading)
        }
    }

    @MainActor
    func testChatFailureDoesNotDiscardSuccessfulCatalog() async throws {
        let root = FileManager.default.temporaryDirectory.appending(path: "aiden-chat-failure-\(UUID())")
        defer { try? FileManager.default.removeItem(at: root); AidenChatProgressLifecycleURLProtocol.reset() }
        let model = try await makeProgressLifecycleModel(mode: .denied, cache: AidenChatCache(root: root))
        let fixture = AidenStreamRecoveryFixture(chat: model.chat)
        AidenChatProgressLifecycleURLProtocol.setResponseOverride { request in
            if request.url?.path.contains("/chats/") == true {
                return (503, "application/json", Data(#"{"error":{"code":"internal_error","message":"Transcript unavailable","requestId":"chat","retryable":true}}"#.utf8))
            }
            return fixture.response(request)
        }
        await model.load(observeProgress: false)
        XCTAssertNotNil(model.presentedError)
        XCTAssertTrue(model.chat.messages.isEmpty)
        XCTAssertEqual(model.selectedModelId, "gpt-5.6")
        XCTAssertNotNil(model.catalog)
    }

    @MainActor
    func testForeignRunResponseStaysVisibleUntilAFailedTranscriptReadRecovers() async throws {
        let root = FileManager.default.temporaryDirectory.appending(path: "aiden-foreign-run-recovery-\(UUID())")
        defer { try? FileManager.default.removeItem(at: root); AidenChatProgressLifecycleURLProtocol.reset() }
        let fixture = AidenForeignRunRecoveryFixture()
        let model = try await makeProgressLifecycleModel(
            mode: .denied,
            cache: AidenChatCache(root: root),
            draftStore: AidenChatDraftStore(root: root.appending(path: "drafts")),
            responseOverride: { fixture.response($0) },
            extraCapabilities: [.runsObserve, .runsControl]
        )
        await model.load(observeProgress: false)

        func waitUntil(_ label: String, _ condition: () -> Bool) async throws {
            try await waitForCondition(label, condition)
        }
        // The attach replay settles and is shown live before the run ends.
        try await waitUntil("live foreign output") { model.liveText == "Visible answer" }
        // The run ends and the transcript read that follows it fails.
        try await waitUntil("failed transcript read") { fixture.failedReads > 0 && model.presentedError != nil }
        XCTAssertEqual(model.streamState, .done)
        XCTAssertEqual(model.liveText, "Visible answer", "The answer stays until the transcript holding it is read.")
        XCTAssertFalse(model.chat.messages.contains { $0.id == "reply-mac" })

        // Recovery re-reads the chat on its own; the answer moves into the transcript.
        fixture.allowReads = true
        try await waitUntil("recovered transcript") { model.chat.messages.contains { $0.id == "reply-mac" } }
        try await waitUntil("cleared live output") { model.liveText.isEmpty }
    }

    @MainActor
    func testAForeignRunsLiveActivityNamesItsPairing() async throws {
        guard ActivityAuthorizationInfo().areActivitiesEnabled else {
            throw XCTSkip("Live Activities are disabled here.")
        }
        let root = FileManager.default.temporaryDirectory.appending(path: "aiden-foreign-run-activity-\(UUID())")
        defer { try? FileManager.default.removeItem(at: root); AidenChatProgressLifecycleURLProtocol.reset() }
        let manager = AidenRemoteLiveActivityManager(defaults: UserDefaults(suiteName: "foreign-run-\(UUID())")!)
        let fixture = AidenForeignRunRecoveryFixture()
        let model = try await makeProgressLifecycleModel(
            mode: .denied,
            cache: AidenChatCache(root: root),
            draftStore: AidenChatDraftStore(root: root.appending(path: "drafts")),
            responseOverride: { fixture.response($0) },
            extraCapabilities: [.runsObserve, .runsControl],
            liveActivities: manager
        )
        await model.load(observeProgress: false)

        func runActivity() -> Activity<AgentRunActivityAttributes>? {
            Activity<AgentRunActivityAttributes>.activities.first {
                $0.attributes.instanceID == "instance-progress-lifecycle" && $0.attributes.streamID == "run-mac"
            }
        }
        for _ in 0..<500 where runActivity() == nil {
            try await Task.sleep(for: .milliseconds(10))
        }
        let deviceID = runActivity()?.attributes.deviceID
        await manager.endAll(forInstanceID: "instance-progress-lifecycle")

        XCTAssertEqual(deviceID, "device-progress-lifecycle")
    }

    /// A run started on the Mac that waits for approval offers Deny on the
    /// card only when this phone may answer it: run control as well as
    /// approval access. Without it the card offers Review alone.
    @MainActor
    func testAForeignRunsCardOffersDenyOnlyWhenThePhoneMayAnswer() async throws {
        guard ActivityAuthorizationInfo().areActivitiesEnabled else {
            throw XCTSkip("Live Activities are disabled here.")
        }
        for (control, expectsTarget) in [(true, true), (false, false)] {
            let root = FileManager.default.temporaryDirectory.appending(path: "aiden-foreign-approval-\(UUID())")
            defer { try? FileManager.default.removeItem(at: root); AidenChatProgressLifecycleURLProtocol.reset() }
            let manager = AidenRemoteLiveActivityManager(defaults: UserDefaults(suiteName: "foreign-approval-\(UUID())")!)
            let fixture = AidenForeignRunApprovalFixture(grantsRunControl: control)
            let model = try await makeProgressLifecycleModel(
                mode: .denied,
                cache: AidenChatCache(root: root),
                draftStore: AidenChatDraftStore(root: root.appending(path: "drafts")),
                responseOverride: { fixture.response($0) },
                extraCapabilities: control ? [.runsObserve, .runsControl] : [.runsObserve],
                liveActivities: manager
            )
            await model.load(observeProgress: false)

            func waiting() -> AgentRunActivityAttributes.ContentState? {
                Activity<AgentRunActivityAttributes>.activities.first {
                    $0.attributes.instanceID == "instance-progress-lifecycle" && $0.attributes.streamID == "run-approval"
                }?.content.state
            }
            for _ in 0..<1_000 where waiting()?.status != .waitingForApproval {
                try await Task.sleep(for: .milliseconds(10))
            }
            let state = waiting()
            await manager.endAll(forInstanceID: "instance-progress-lifecycle")

            XCTAssertEqual(state?.status, .waitingForApproval, "run control: \(control)")
            XCTAssertEqual(state?.approval != nil, expectsTarget, "run control: \(control)")
        }
    }

    @MainActor
    func testOpeningAnEndedForeignRunReconcilesAfterTheInitialTranscriptRead() async throws {
        defer { AidenChatProgressLifecycleURLProtocol.reset() }
        let fixture = AidenAnnouncedRunFixture(
            scenario: .endedBeforeAttach, replyAfterAttach: true, failFirstReconcile: true
        )
        fixture.startRun()
        let model = try await makeProgressLifecycleModel(
            mode: .denied,
            responseOverride: { fixture.response($0) },
            extraCapabilities: [.runsObserve, .runsControl]
        )

        await model.load(observeProgress: false)
        try await waitForCondition("failed first terminal read") { fixture.failedReconcileReads == 1 }
        try await waitForCondition("recovered terminal answer") {
            model.chat.messages.contains { $0.id == "reply-mac" }
        }
        XCTAssertEqual(model.chat.messages.map(\.id), ["reply-mac"])
        XCTAssertEqual(model.chat.messages.first?.text, "Hello from the Mac")
        XCTAssertTrue(model.liveText.isEmpty, "Historical replay must stay quiet")
        XCTAssertFalse(model.isObservingForeignRun)
        XCTAssertEqual(fixture.chatReads, 3, "The failed terminal read retries once")
    }

    @MainActor
    func testOpeningAnAlreadyCurrentEndedRunDoesNotDuplicateItsAnswer() async throws {
        defer { AidenChatProgressLifecycleURLProtocol.reset() }
        let fixture = AidenAnnouncedRunFixture(scenario: .endedBeforeAttach)
        fixture.startRun()
        let model = try await makeProgressLifecycleModel(
            mode: .denied,
            responseOverride: { fixture.response($0) },
            extraCapabilities: [.runsObserve, .runsControl]
        )

        await model.load(observeProgress: false)
        await foreignRunLookupsSettled(model)
        XCTAssertEqual(model.chat.messages.map(\.id), ["reply-mac"])
        XCTAssertEqual(fixture.chatReads, 2, "The terminal read accepts the same answer once")
        XCTAssertTrue(model.liveText.isEmpty)
    }

    @MainActor
    private func makeAnnouncedRunModel(
        _ fixture: AidenAnnouncedRunFixture,
        responseOverride: AidenChatProgressLifecycleURLProtocol.Override? = nil
    ) async throws -> AidenChatViewModel {
        let model = try await makeProgressLifecycleModel(
            mode: .denied,
            responseOverride: responseOverride ?? { fixture.response($0) },
            extraCapabilities: [.runsObserve, .runsControl]
        )
        model.announcedRunRetrySleep = { _ in try await Task.sleep(for: .milliseconds(10)) }
        await model.load(observeProgress: true)
        try await waitForCondition("open progress stream") { AidenChatProgressLifecycleURLProtocol.hasOpenEventStream }
        // The opening lookup, then one for the first roster's turn, whose run
        // could have registered after the opening lookup was answered.
        await foreignRunLookupsSettled(model)
        XCTAssertEqual(fixture.currentRunRequests, 2, "The opening lookup and the first roster's turn.")
        XCTAssertEqual(fixture.chatReads, 1, "Finding nothing new reads no transcript.")
        XCTAssertEqual(model.currentAgentTurnId, "turn-old")
        XCTAssertTrue(model.liveText.isEmpty)
        XCTAssertFalse(model.isObservingForeignRun)
        return model
    }

    /// Resumes as soon as `condition` holds, however long a loaded simulator
    /// takes to get there. A count of short sleeps measured nothing but the
    /// main actor's own turns: on a stalled CI host the stub and network work
    /// it waits on fell behind while the count ran out. The ceiling, as in
    /// `waitForRequests`, is wall-clock time and only bounds a real failure.
    @MainActor
    private func waitForCondition(_ label: String, _ condition: () -> Bool) async throws {
        let deadline = ContinuousClock.now + .seconds(30)
        while !condition() {
            guard ContinuousClock.now < deadline else { return XCTFail("Timed out waiting for \(label)") }
            try await Task.sleep(for: .milliseconds(10))
        }
    }

    /// Waits for the model's foreign-run lookups to end, including the one a
    /// lookup hands over to as it ends (a turn announced while it ran), by
    /// awaiting the lookups themselves rather than a number of polls.
    @MainActor
    private func foreignRunLookupsSettled(
        _ model: AidenChatViewModel, file: StaticString = #filePath, line: UInt = #line
    ) async {
        let settled = expectation(description: "foreign-run lookups settled")
        Task { @MainActor in
            var awaited: Task<Void, Never>?
            while let lookup = model.foreignRunTask, lookup != awaited {
                awaited = lookup
                await lookup.value
            }
            settled.fulfill()
        }
        await fulfillment(of: [settled], timeout: 30)
        XCTAssertFalse(model.isLookingForForeignRun, "A lookup is still running.", file: file, line: line)
    }

    @MainActor
    func testIdleChatAttachesToARunTheRosterAnnouncesAndShowsItLive() async throws {
        defer { AidenChatProgressLifecycleURLProtocol.reset() }
        let fixture = AidenAnnouncedRunFixture(scenario: .live)
        let model = try await makeAnnouncedRunModel(fixture)

        // A turn starts on the Mac while the chat sits open and idle.
        fixture.startRun()
        AidenChatProgressLifecycleURLProtocol.pushEvent(AidenAnnouncedRunFixture.rosterFrame(turnId: "turn-new", revision: 2))

        try await waitForCondition("live foreign output") { model.liveText == "Hello from the Mac" }
        XCTAssertTrue(model.isObservingForeignRun)
        XCTAssertEqual(model.currentAgentTurnId, "turn-new")
        XCTAssertEqual(fixture.currentRunRequests, 3, "One attach for the announced turn.")
        XCTAssertEqual(fixture.chatReads, 1, "Showing a live run reads no transcript.")
    }

    @MainActor
    func testAnnouncedRunNotYetRegisteredIsAttachedByOneRetry() async throws {
        defer { AidenChatProgressLifecycleURLProtocol.reset() }
        let fixture = AidenAnnouncedRunFixture(scenario: .registersLate)
        let model = try await makeAnnouncedRunModel(fixture)

        fixture.startRun()
        AidenChatProgressLifecycleURLProtocol.pushEvent(AidenAnnouncedRunFixture.rosterFrame(turnId: "turn-new", revision: 2))

        try await waitForCondition("live foreign output") { model.liveText == "Hello from the Mac" }
        XCTAssertEqual(fixture.currentRunRequests, 4, "The announced run answered 404 once, then attached.")
    }

    @MainActor
    func testAnnouncedRunThatEndedBeforeTheAttachIsReadFromTheTranscriptOnce() async throws {
        defer { AidenChatProgressLifecycleURLProtocol.reset() }
        let fixture = AidenAnnouncedRunFixture(scenario: .endedBeforeAttach)
        let model = try await makeAnnouncedRunModel(fixture)
        XCTAssertEqual(fixture.chatReads, 1)

        fixture.startRun()
        AidenChatProgressLifecycleURLProtocol.pushEvent(AidenAnnouncedRunFixture.rosterFrame(turnId: "turn-new", revision: 2))

        try await waitForCondition("reply in transcript") { model.chat.messages.contains { $0.id == "reply-mac" } }
        await foreignRunLookupsSettled(model)
        // A later roster revision of the same turn neither attaches nor reads again.
        AidenChatProgressLifecycleURLProtocol.pushEvent(AidenAnnouncedRunFixture.rosterFrame(turnId: "turn-new", revision: 3))
        try await waitForCondition("revision applied") { model.agentRoster?.revision == 3 }
        XCTAssertFalse(model.isLookingForForeignRun)
        XCTAssertEqual(fixture.chatReads, 2, "Exactly one transcript read follows the finished run.")
        XCTAssertEqual(fixture.currentRunRequests, 3)
        XCTAssertTrue(model.liveText.isEmpty, "A run that finished before the attach is never replayed live.")
        XCTAssertFalse(model.isObservingForeignRun)

        // A newer turn whose run has not registered finds only the run already
        // read: it is looked for once more, then neither replayed nor read again.
        AidenChatProgressLifecycleURLProtocol.pushEvent(AidenAnnouncedRunFixture.rosterFrame(turnId: "turn-newer", revision: 4))
        // Accepting the roster starts its lookup in the same main-actor turn.
        try await waitForCondition("newer turn announced") { model.agentRoster?.revision == 4 }
        await foreignRunLookupsSettled(model)
        XCTAssertEqual(fixture.currentRunRequests, 5, "The newer turn is looked for once more.")
        XCTAssertEqual(fixture.chatReads, 2)
        XCTAssertTrue(model.liveText.isEmpty)
        XCTAssertFalse(model.isObservingForeignRun)
    }

    @MainActor
    func testARequestFromThePreviousFixtureEpochCannotConsumeTheNextRosterHold() async throws {
        defer { AidenChatProgressLifecycleURLProtocol.reset() }
        AidenChatProgressLifecycleURLProtocol.reset()
        let previousEpoch = AidenChatProgressLifecycleURLProtocol.epoch
        let previousConfiguration = URLSessionConfiguration.ephemeral
        previousConfiguration.protocolClasses = [AidenChatProgressLifecycleURLProtocol.self]
        previousConfiguration.httpAdditionalHeaders = [AidenChatProgressLifecycleURLProtocol.epochHeader: previousEpoch]
        let previousSession = URLSession(configuration: previousConfiguration)
        defer { previousSession.invalidateAndCancel() }
        let previousResponse = expectation(description: "previous epoch roster response is being prepared")
        let releasePrevious = DispatchSemaphore(value: 0)
        defer { releasePrevious.signal() }
        AidenChatProgressLifecycleURLProtocol.setResponseOverride { request in
            guard request.url?.path.hasSuffix("/agents") == true else { return nil }
            previousResponse.fulfill()
            releasePrevious.wait()
            return (200, "application/json", Data("{}".utf8))
        }
        let url = URL(string: "https://aiden.test/api/aiden/v1/chats/chat-progress-lifecycle/agents")!
        let previous = Task { () -> Bool in
            do { _ = try await previousSession.data(from: url); return false }
            catch { return aidenIsCancellation(error) }
        }
        await fulfillment(of: [previousResponse], timeout: 3)

        // The old request passed its entry check, but is still constructing its
        // response when the next test installs a fresh epoch and roster hold.
        AidenChatProgressLifecycleURLProtocol.beginTestEpoch()
        AidenChatProgressLifecycleURLProtocol.reset()
        let currentEpoch = AidenChatProgressLifecycleURLProtocol.epoch
        let rosterHeld = expectation(description: "only the current epoch consumes the roster hold")
        AidenChatProgressLifecycleURLProtocol.holdNextRequest(endingIn: "/agents") {
            rosterHeld.fulfill()
            AidenChatProgressLifecycleURLProtocol.releaseHeldRequest()
        }
        releasePrevious.signal()
        let previousWasCancelled = await previous.value

        let currentConfiguration = URLSessionConfiguration.ephemeral
        currentConfiguration.protocolClasses = [AidenChatProgressLifecycleURLProtocol.self]
        currentConfiguration.httpAdditionalHeaders = [AidenChatProgressLifecycleURLProtocol.epochHeader: currentEpoch]
        let currentSession = URLSession(configuration: currentConfiguration)
        defer { currentSession.invalidateAndCancel() }
        _ = try await currentSession.data(from: url)
        await fulfillment(of: [rosterHeld], timeout: 3)
        XCTAssertTrue(previousWasCancelled, "An earlier epoch cannot deliver after the fixture changes.")
        XCTAssertEqual(AidenChatProgressLifecycleURLProtocol.heldRequestEpochs, [currentEpoch], "The opening lookup test must hold its own first roster, not an earlier observer's response.")
    }

    func testEpochRotationFromAResponseCallbackStopsFiniteAndHeldReplies() {
        defer { AidenChatProgressLifecycleURLProtocol.reset() }
        for held in [false, true] {
            AidenChatProgressLifecycleURLProtocol.beginTestEpoch()
            AidenChatProgressLifecycleURLProtocol.reset()
            AidenChatProgressLifecycleURLProtocol.setResponseOverride { _ in
                (200, "application/json", Data("old payload".utf8))
            }
            let client = AidenEpochRotationURLProtocolClient { event in
                guard event == .response else { return }
                // Client callbacks may synchronously retire their observer.
                AidenChatProgressLifecycleURLProtocol.beginTestEpoch()
                AidenChatProgressLifecycleURLProtocol.reset()
            }
            let fixture = progressFixture(client: client)
            if held { AidenChatProgressLifecycleURLProtocol.holdNextRequest(endingIn: "/epoch-probe") {} }
            fixture.startLoading()
            if held {
                XCTAssertEqual(client.events, [])
                AidenChatProgressLifecycleURLProtocol.releaseHeldRequest()
            }
            XCTAssertEqual(client.events, [.response, .cancelled], "The retired \(held ? "held" : "finite") reply must not send data or finish in the next epoch.")
        }
    }

    func testEpochRotationFromAPayloadCallbackStopsTheOldReplyFromFinishing() {
        defer { AidenChatProgressLifecycleURLProtocol.reset() }
        AidenChatProgressLifecycleURLProtocol.reset()
        let payload = Data("last current-epoch payload".utf8)
        AidenChatProgressLifecycleURLProtocol.setResponseOverride { _ in (200, "application/json", payload) }
        let client = AidenEpochRotationURLProtocolClient { event in
            guard case .data = event else { return }
            AidenChatProgressLifecycleURLProtocol.beginTestEpoch()
            AidenChatProgressLifecycleURLProtocol.reset()
        }
        progressFixture(client: client).startLoading()
        XCTAssertEqual(client.events, [.response, .data(payload), .cancelled])
    }

    func testEpochRotationFromAStreamResponseDropsInitialAndLaterFrames() {
        defer { AidenChatProgressLifecycleURLProtocol.reset() }
        AidenChatProgressLifecycleURLProtocol.reset()
        AidenChatProgressLifecycleURLProtocol.setResponseOverride { _ in
            (AidenChatProgressLifecycleURLProtocol.openEventStreamStatus, "text/event-stream", Data("initial frame".utf8))
        }
        let client = AidenEpochRotationURLProtocolClient { event in
            guard event == .response else { return }
            AidenChatProgressLifecycleURLProtocol.beginTestEpoch()
        }
        progressFixture(client: client).startLoading()
        AidenChatProgressLifecycleURLProtocol.pushEvent("late old-epoch frame")
        XCTAssertEqual(client.events, [.response, .cancelled])
    }

    private func progressFixture(client: URLProtocolClient) -> AidenChatProgressLifecycleURLProtocol {
        var request = URLRequest(url: URL(string: "https://aiden.test/epoch-probe")!)
        request.setValue(AidenChatProgressLifecycleURLProtocol.epoch, forHTTPHeaderField: AidenChatProgressLifecycleURLProtocol.epochHeader)
        return AidenChatProgressLifecycleURLProtocol(request: request, cachedResponse: nil, client: client)
    }

    @MainActor
    func testARunRegisteredAfterTheOpeningLookupIsAttachedWhenTheFirstRosterArrives() async throws {
        defer { AidenChatProgressLifecycleURLProtocol.reset() }
        let fixture = AidenAnnouncedRunFixture(scenario: .live)
        let model = try await makeProgressLifecycleModel(
            mode: .denied,
            responseOverride: { fixture.response($0) },
            extraCapabilities: [.runsObserve, .runsControl]
        )
        // Complete transcript, draft and catalog I/O before timing only the
        // held roster request. The opening lookup still sees no registered run.
        await model.load(observeProgress: false)
        try await waitForCondition("opening lookup answered") {
            fixture.currentRunRequests == 1 && !model.isLookingForForeignRun
        }
        defer { model.stopProgressObservation() }
        let rosterHeld = expectation(description: "first roster read held")
        AidenChatProgressLifecycleURLProtocol.holdNextRequest(endingIn: "/agents") { rosterHeld.fulfill() }
        model.startProgressObservation()
        await fulfillment(of: [rosterHeld], timeout: 3)
        // The opening lookup is answered before the run registers on the Mac,
        // and the run registers before the first roster arrives.
        fixture.startRun()
        AidenChatProgressLifecycleURLProtocol.releaseHeldRequest()

        try await waitForCondition("live foreign output") { model.liveText == "Hello from the Mac" }
        XCTAssertTrue(model.isObservingForeignRun)
        XCTAssertEqual(fixture.currentRunRequests, 2, "The first roster's turn is looked up once.")
        XCTAssertEqual(fixture.chatReads, 1)
    }

    @MainActor
    func testARunThatEndedBeforeTheFirstRosterArrivedIsReadFromTheTranscript() async throws {
        defer { AidenChatProgressLifecycleURLProtocol.reset() }
        let fixture = AidenAnnouncedRunFixture(scenario: .endedBeforeAttach)
        let model = try await makeProgressLifecycleModel(
            mode: .denied,
            responseOverride: { fixture.response($0) },
            extraCapabilities: [.runsObserve, .runsControl]
        )
        // Complete transcript, draft and catalog I/O before timing only the
        // held roster request. The opening lookup still sees no registered run.
        await model.load(observeProgress: false)
        try await waitForCondition("opening lookup answered") {
            fixture.currentRunRequests == 1 && !model.isLookingForForeignRun
        }
        defer { model.stopProgressObservation() }
        let rosterHeld = expectation(description: "first roster read held")
        AidenChatProgressLifecycleURLProtocol.holdNextRequest(endingIn: "/agents") { rosterHeld.fulfill() }
        model.startProgressObservation()
        await fulfillment(of: [rosterHeld], timeout: 3)
        // A run starts and finishes on the Mac after the load read the
        // transcript, and before the held roster response is delivered.
        fixture.startRun()
        AidenChatProgressLifecycleURLProtocol.releaseHeldRequest()

        try await waitForCondition("reply in transcript") { model.chat.messages.contains { $0.id == "reply-mac" } }
        XCTAssertEqual(fixture.chatReads, 2, "The finished run's reply is read once.")
        XCTAssertTrue(model.liveText.isEmpty, "A run that finished before the attach is never replayed live.")
    }

    @MainActor
    func testATurnAnnouncedWhileTheOpeningLookupReplaysAnEndedRunIsLookedUpAfterIt() async throws {
        defer { AidenChatProgressLifecycleURLProtocol.reset() }
        let fixture = AidenAnnouncedRunFixture(scenario: .previousRunEnded)
        let model = try await makeProgressLifecycleModel(
            mode: .denied,
            responseOverride: { fixture.response($0) },
            extraCapabilities: [.runsObserve, .runsControl]
        )
        // The opening lookup is answered with an earlier run that has ended,
        // but held in flight.
        let lookupHeld = expectation(description: "opening lookup held")
        AidenChatProgressLifecycleURLProtocol.holdNextRequest(endingIn: "/runs/current/events") { lookupHeld.fulfill() }
        await model.load(observeProgress: true)
        await fulfillment(of: [lookupHeld], timeout: 3)
        try await waitForCondition("open progress stream") { AidenChatProgressLifecycleURLProtocol.hasOpenEventStream }

        // Meanwhile a new turn starts on the Mac.
        fixture.startRun()
        AidenChatProgressLifecycleURLProtocol.pushEvent(AidenAnnouncedRunFixture.rosterFrame(turnId: "turn-new", revision: 2))
        try await waitForCondition("turn announced") { model.currentAgentTurnId == "turn-new" }

        AidenChatProgressLifecycleURLProtocol.releaseHeldRequest()
        try await waitForCondition("live foreign output") { model.liveText == "Hello from the Mac" }
        XCTAssertTrue(model.isObservingForeignRun)
        XCTAssertEqual(fixture.currentRunRequests, 2, "The announced turn is looked up once the replay ends.")
        XCTAssertEqual(fixture.chatReads, 2, "Terminal replay verifies the durable transcript after the load read.")
    }

    @MainActor
    func testATurnAnnouncedDuringALookupTheChatStopsIsNotLookedUp() async throws {
        defer { AidenChatProgressLifecycleURLProtocol.reset() }
        let fixture = AidenAnnouncedRunFixture(scenario: .live)
        let model = try await makeProgressLifecycleModel(
            mode: .denied,
            responseOverride: { fixture.response($0) },
            extraCapabilities: [.runsObserve, .runsControl]
        )
        let lookupHeld = expectation(description: "opening lookup held")
        AidenChatProgressLifecycleURLProtocol.holdNextRequest(endingIn: "/runs/current/events") { lookupHeld.fulfill() }
        await model.load(observeProgress: true)
        await fulfillment(of: [lookupHeld], timeout: 3)
        try await waitForCondition("open progress stream") { AidenChatProgressLifecycleURLProtocol.hasOpenEventStream }
        fixture.startRun()
        AidenChatProgressLifecycleURLProtocol.pushEvent(AidenAnnouncedRunFixture.rosterFrame(turnId: "turn-new", revision: 2))
        try await waitForCondition("turn announced") { model.currentAgentTurnId == "turn-new" }

        // The chat stops observing before the lookup returns.
        model.stopForeignRunObservation()
        AidenChatProgressLifecycleURLProtocol.releaseHeldRequest()
        try await Task.sleep(for: .milliseconds(300))
        XCTAssertEqual(fixture.currentRunRequests, 1, "A stopped lookup does not start another for the queued turn.")
        XCTAssertFalse(model.isLookingForForeignRun)
        XCTAssertTrue(model.liveText.isEmpty)
    }

    @MainActor
    func testTurnsAnnouncedDuringAnInFlightLookupAreLookedUpOnceItFindsNothing() async throws {
        defer { AidenChatProgressLifecycleURLProtocol.reset() }
        let fixture = AidenAnnouncedRunFixture(scenario: .live)
        let model = try await makeProgressLifecycleModel(
            mode: .denied,
            responseOverride: { fixture.response($0) },
            extraCapabilities: [.runsObserve, .runsControl]
        )
        // The opening lookup is answered "no run" but held in flight.
        let lookupHeld = expectation(description: "opening lookup held")
        AidenChatProgressLifecycleURLProtocol.holdNextRequest(endingIn: "/runs/current/events") { lookupHeld.fulfill() }
        await model.load(observeProgress: true)
        await fulfillment(of: [lookupHeld], timeout: 3)
        try await waitForCondition("open progress stream") { AidenChatProgressLifecycleURLProtocol.hasOpenEventStream }
        XCTAssertTrue(model.isLookingForForeignRun)

        // Meanwhile the first roster arrived and a new turn starts on the Mac.
        fixture.startRun()
        AidenChatProgressLifecycleURLProtocol.pushEvent(AidenAnnouncedRunFixture.rosterFrame(turnId: "turn-new", revision: 2))
        try await waitForCondition("turn announced") { model.currentAgentTurnId == "turn-new" }
        XCTAssertEqual(fixture.currentRunRequests, 1, "No second lookup runs alongside the first.")

        AidenChatProgressLifecycleURLProtocol.releaseHeldRequest()
        try await waitForCondition("live foreign output") { model.liveText == "Hello from the Mac" }
        XCTAssertTrue(model.isObservingForeignRun)
        XCTAssertEqual(fixture.currentRunRequests, 2, "Both announcements are looked up once, together.")
    }

    @MainActor
    func testThisPhonesOwnTurnAnnouncedAfterItsStreamEndedIsNotLookedUp() async throws {
        defer { AidenChatProgressLifecycleURLProtocol.reset() }
        let fixture = AidenAnnouncedRunFixture(scenario: .endedBeforeAttach)
        let model = try await makeAnnouncedRunModel(fixture)

        // This phone sends a turn; its run streams here and finishes.
        model.draft = "Hello"
        await model.send()
        try await waitForCondition("own reply in transcript") { model.chat.messages.contains { $0.id == "reply-mac" } }
        model.draft = "Next"
        try await waitForCondition("own stream finished") { model.canSend }
        let reads = fixture.chatReads
        let lookups = fixture.currentRunRequests

        // The roster announces this phone's turn only after its stream ended.
        AidenChatProgressLifecycleURLProtocol.pushEvent(AidenAnnouncedRunFixture.rosterFrame(turnId: "turn-own", revision: 2))
        try await waitForCondition("own turn announced") { model.currentAgentTurnId == "turn-own" }
        XCTAssertFalse(model.isLookingForForeignRun, "The phone's own turn is not looked up as another device's run.")
        XCTAssertEqual(fixture.currentRunRequests, lookups)
        XCTAssertEqual(fixture.chatReads, reads, "The phone's own run is not read from the transcript again.")
        XCTAssertTrue(model.liveText.isEmpty)
        XCTAssertFalse(model.isObservingForeignRun)
    }

    @MainActor
    func testThisPhonesOwnTurnAnnouncedWhileItsStreamIsRestoredIsShownOnce() async throws {
        defer { AidenChatProgressLifecycleURLProtocol.reset() }
        // On a cold launch this phone's own run is still going on the Mac, and
        // the first roster names its turn.
        let fixture = AidenAnnouncedRunFixture(scenario: .live, firstRosterTurnId: "turn-own")
        fixture.startRun()
        let model = try await makeProgressLifecycleModel(
            mode: .denied,
            responseOverride: { fixture.restoredOwnRunResponse($0) ?? fixture.response($0) },
            extraCapabilities: [.runsObserve, .runsControl]
        )
        try await testCache.saveActiveStream(
            .init(deviceId: "device-progress-lifecycle", streamId: "run-mac", turnId: "turn-own", lastSequence: 0),
            instanceId: "instance-progress-lifecycle", chatId: model.chat.id, chatWriteToken: testCache.reserveChatWrite()
        )
        // The status read that restores the stream is held while progress
        // observation, started alongside the load, delivers that roster.
        let statusHeld = expectation(description: "stream status read held")
        AidenChatProgressLifecycleURLProtocol.holdNextRequest(endingIn: "/streams/run-mac") { statusHeld.fulfill() }
        let loading = Task { await model.load(observeProgress: true) }
        await fulfillment(of: [statusHeld], timeout: 3)
        model.startProgressObservation()
        try await waitForCondition("own turn announced") { model.currentAgentTurnId == "turn-own" }
        // A lookup started for that turn would find the run and show it live.
        try await waitForCondition("announcement handled") { !model.isLookingForForeignRun || model.isObservingForeignRun }
        AidenChatProgressLifecycleURLProtocol.releaseHeldRequest()
        await loading.value

        try await waitForCondition("own replay applied") { model.tools.count == 1 }
        XCTAssertEqual(model.liveText, "Hello from the Mac", "The restored reply is shown once.")
        XCTAssertFalse(model.isObservingForeignRun)
        XCTAssertEqual(fixture.currentRunRequests, 0, "The phone's own run is not looked up as another device's.")
    }

    @MainActor
    func testAnOwnStreamTakingOverALiveForeignRunShowsItsReplayOnce() async throws {
        defer { AidenChatProgressLifecycleURLProtocol.reset() }
        let fixture = AidenAnnouncedRunFixture(scenario: .live)
        let model = try await makeAnnouncedRunModel(
            fixture,
            responseOverride: { fixture.restoredOwnRunResponse($0) ?? fixture.response($0) }
        )
        fixture.startRun()
        AidenChatProgressLifecycleURLProtocol.pushEvent(AidenAnnouncedRunFixture.rosterFrame(turnId: "turn-own", revision: 2))
        try await waitForCondition("live foreign output") { model.liveText == "Hello from the Mac" }

        // A reload restores this phone's stream for the run shown live.
        try await testCache.saveActiveStream(
            .init(deviceId: "device-progress-lifecycle", streamId: "run-mac", turnId: "turn-own", lastSequence: 0),
            instanceId: "instance-progress-lifecycle", chatId: model.chat.id, chatWriteToken: testCache.reserveChatWrite()
        )
        await model.load(observeProgress: true)

        try await waitForCondition("own replay applied") { model.tools.count == 1 }
        XCTAssertEqual(model.liveText, "Hello from the Mac", "The replay replaces the live run's copy.")
        XCTAssertFalse(model.isObservingForeignRun)
    }

    @MainActor
    func testStoppingProgressWhileLoadIsSuspendedKeepsTheProbeStopped() async throws {
        defer { AidenChatProgressLifecycleURLProtocol.reset() }
        let fixture = AidenAnnouncedRunFixture(scenario: .live, rosterReadable: false)
        let model = try await makeProgressLifecycleModel(
            mode: .denied,
            responseOverride: { fixture.response($0) },
            extraCapabilities: [.runsObserve, .runsControl]
        )
        let readHeld = expectation(description: "transcript read held")
        AidenChatProgressLifecycleURLProtocol.holdNextRequest(endingIn: "/chats/chat-progress-lifecycle") { readHeld.fulfill() }
        let loading = Task { await model.load(observeProgress: true) }
        await fulfillment(of: [readHeld], timeout: 3)
        // The chat leaves the foreground while its load waits on the network.
        model.stopProgressObservation()
        AidenChatProgressLifecycleURLProtocol.releaseHeldRequest()
        await loading.value

        XCTAssertFalse(model.isProbingForForeignRuns, "A load resumed in the background does not start the probe.")
        XCTAssertFalse(model.isProgressObservationRunning)
    }

    @MainActor
    func testForegroundProbeFindsRunsWithoutTheRosterAndStopsInTheBackground() async throws {
        defer { AidenChatProgressLifecycleURLProtocol.reset() }
        let fixture = AidenAnnouncedRunFixture(scenario: .live, rosterReadable: false)
        let model = try await makeProgressLifecycleModel(
            mode: .denied,
            responseOverride: { fixture.response($0) },
            extraCapabilities: [.runsObserve, .runsControl]
        )
        let delays = AidenProbeDelayRecorder()
        model.foreignRunProbeSleep = { delay in
            delays.record(delay)
            // The third check stays asleep, so no request is on its way when the
            // chat stops. One already sent can't be called back.
            try await Task.sleep(for: delay == .seconds(20) ? .seconds(60) : .milliseconds(10))
        }
        XCTAssertFalse(model.canReadAgentRoster)

        await model.load(observeProgress: true)
        // The load's attach plus two probes find nothing, backing off.
        try await waitForCondition("idle probes") { delays.values.contains(.seconds(20)) }
        XCTAssertEqual(fixture.currentRunRequests, 3)
        model.stopProgressObservation()
        XCTAssertFalse(model.isProbingForForeignRuns, "Leaving the foreground stops the probe.")
        let requestsWhenSuspended = fixture.currentRunRequests
        // Checks start at 5s and back off once one finds nothing.
        XCTAssertEqual(delays.values.first, .seconds(5))
        XCTAssertEqual(delays.values.first { $0 != .seconds(5) }, .seconds(10))
        try await Task.sleep(for: .milliseconds(200))
        XCTAssertEqual(fixture.currentRunRequests, requestsWhenSuspended, "No probe runs in the background.")

        // Back in the foreground, the probe starts again from its shortest delay
        // and attaches once a run has started on the Mac.
        delays.reset()
        fixture.startRun()
        model.startProgressObservation()
        XCTAssertTrue(model.isProbingForForeignRuns)
        try await waitForCondition("live foreign output") { model.liveText == "Hello from the Mac" }
        XCTAssertEqual(delays.values.first, .seconds(5))
        model.stopProgressObservation()
        XCTAssertTrue(model.isObservingForeignRun, "A run the probe found isn't the probe's to end")
    }

    @MainActor
    func testLeavingTheForegroundEndsTheProbesOwnLookup() async throws {
        defer { AidenChatProgressLifecycleURLProtocol.reset() }
        let fixture = AidenAnnouncedRunFixture(scenario: .live, rosterReadable: false)
        let model = try await makeProgressLifecycleModel(
            mode: .denied,
            responseOverride: { request in
                let response = fixture.response(request)
                // The load's lookup finds nothing. The probe's can't get through,
                // so it stays open, trying again.
                guard request.url!.path.hasSuffix("/runs/current/events"), fixture.currentRunRequests > 1 else {
                    return response
                }
                return (503, "application/json", Data(
                    #"{"error":{"code":"internal_error","message":"Try again.","requestId":"r","retryable":true}}"#.utf8
                ))
            },
            extraCapabilities: [.runsObserve, .runsControl]
        )
        model.foreignRunProbeSleep = { _ in try await Task.sleep(for: .milliseconds(10)) }

        await model.load(observeProgress: true)
        try await waitForCondition("the probe's lookup") { fixture.currentRunRequests >= 2 }
        XCTAssertTrue(model.isLookingForForeignRun)

        model.stopProgressObservation()

        XCTAssertFalse(model.isLookingForForeignRun, "The probe stopped and left its lookup running")
    }

    @MainActor
    func testForegroundProbeBacksOffFromFiveToThirtySeconds() {
        let delays = (0..<6).map { AidenChatViewModel.foreignRunProbeDelay(afterIdleProbes: $0) }
        XCTAssertEqual(delays, [.seconds(5), .seconds(10), .seconds(20), .seconds(30), .seconds(30), .seconds(30)])
    }

    @MainActor
    func testAMacRunsTextWaitsForTheRevealTickUntilAToolStarts() async throws {
        defer { AidenChatProgressLifecycleURLProtocol.reset() }
        let ticks = AidenManualRevealTicks()
        defer { ticks.releaseAll() }
        let fixture = AidenLiveForeignRunFixture()
        let model = try await makeProgressLifecycleModel(
            mode: .denied,
            responseOverride: { fixture.response($0) },
            extraCapabilities: [.runsObserve, .runsControl],
            streamingRevealTick: { await ticks.tick() }
        )
        await model.load(observeProgress: false)
        try await waitUntil { model.streamState == .running && ticks.pending == 1 }
        XCTAssertEqual(model.liveText, "", "the Mac's text waits for the next reveal tick")

        AidenChatProgressLifecycleURLProtocol.pushEvent(AidenLiveForeignRunFixture.frame(3, "text_delta", #"{"text":"ld, "}"#))
        try await Task.sleep(for: .milliseconds(50))
        XCTAssertEqual(model.liveText, "", "more text still waits for the tick")

        AidenChatProgressLifecycleURLProtocol.pushEvent(AidenLiveForeignRunFixture.frame(
            4, "tool_started", #"{"toolId":"tool-1","name":"read_file"}"#
        ))
        try await waitUntil { !model.tools.isEmpty }
        XCTAssertEqual(model.liveText, "Hello world, ", "text received before the tool shows before it")
    }

    @MainActor
    func testAMacRunsTimelineReachesTheLiveTranscriptAndImageProgress() async throws {
        defer { AidenChatProgressLifecycleURLProtocol.reset() }
        let ticks = AidenManualRevealTicks()
        defer { ticks.releaseAll() }
        let fixture = AidenLiveForeignRunFixture()
        let model = try await makeProgressLifecycleModel(
            mode: .denied, responseOverride: { fixture.response($0) },
            extraCapabilities: [.runsObserve, .runsControl],
            streamingRevealTick: { await ticks.tick() }
        )
        await model.load(observeProgress: false)
        try await waitUntil { model.streamState == .running && ticks.pending == 1 }
        let timeline = #"{"timeline":{"version":3,"generationId":"generation-image","status":"running","startedAt":1000,"steps":[{"id":"tool-1","order":0,"kind":"tool","toolCallId":"call-1","toolName":"generate_image","label":"Create image","status":"running","startedAt":1000,"updatedAt":1000,"contentOffset":8}]}}"#
        AidenChatProgressLifecycleURLProtocol.pushEvent(AidenLiveForeignRunFixture.frame(3, "timeline", timeline))
        try await waitUntil { model.activityTimeline != nil }
        XCTAssertEqual(model.liveText, "Hello wor", "the timeline must flush preceding buffered text")
        XCTAssertEqual(model.activityTimeline?.steps.first?.toolName, "generate_image")
        XCTAssertEqual(AidenImageGenerationPlaceholderState.items(model.activityTimeline).count, 1)
        XCTAssertNotNil(AidenChronologicalProjection.rows(text: model.liveText, reasoning: "", timeline: model.activityTimeline))
        let completed = timeline.replacingOccurrences(of: "\"status\":\"running\",\"startedAt\":1000,\"updatedAt\":1000", with: "\"status\":\"completed\",\"startedAt\":1000,\"updatedAt\":2000,\"finishedAt\":2000")
        AidenChatProgressLifecycleURLProtocol.pushEvent(AidenLiveForeignRunFixture.frame(4, "timeline", completed))
        try await waitUntil { model.imageArrivalRevealGenerationIDs.contains("generation-image") }
    }

    @MainActor
    func testAMacRunsRetainedTextShowsWithTheToolThatFollowedItWhenThePhoneAttaches() async throws {
        defer { AidenChatProgressLifecycleURLProtocol.reset() }
        let ticks = AidenManualRevealTicks()
        defer { ticks.releaseAll() }
        let fixture = AidenLiveForeignRunFixture(
            replay: AidenLiveForeignRunFixture.frame(2, "text_delta", #"{"text":"Checking the file"}"#)
                + AidenLiveForeignRunFixture.frame(3, "tool_started", #"{"toolId":"tool-1","name":"read_file"}"#)
        )
        let model = try await makeProgressLifecycleModel(
            mode: .denied,
            responseOverride: { fixture.response($0) },
            extraCapabilities: [.runsObserve, .runsControl],
            streamingRevealTick: { await ticks.tick() }
        )
        await model.load(observeProgress: false)
        try await waitUntil { !model.tools.isEmpty }
        XCTAssertEqual(model.liveText, "Checking the file", "the text before the tool shows with it, without waiting for a tick")
    }

    @MainActor
    func testHeldCatalogCannotPublishAfterRemovalOrUnpair() async throws {
        for unpair in [false, true] {
            let root = FileManager.default.temporaryDirectory.appending(path: "aiden-catalog-invalidation-\(UUID())")
            defer { try? FileManager.default.removeItem(at: root); AidenChatProgressLifecycleURLProtocol.reset() }
            let cache = AidenChatCache(root: root)
            var coordinator: AidenRemoteCoordinator!
            let published = expectation(description: "transcript published")
            let model = try await makeProgressLifecycleModel(mode: .denied, cache: cache,
                onCoordinator: { coordinator = $0 }, onChatUpdated: { _ in published.fulfill() })
            let fixture = AidenStreamRecoveryFixture(chat: model.chat)
            AidenChatProgressLifecycleURLProtocol.setResponseOverride { fixture.response($0) }
            let held = expectation(description: "catalog held")
            AidenChatProgressLifecycleURLProtocol.holdNextRequest(endingIn: "/models") { held.fulfill() }
            let loading = Task { await model.load(observeProgress: false) }
            await fulfillment(of: [held, published], timeout: 3)
            if unpair {
                let installation = try XCTUnwrap(coordinator.installationStore.activeInstallation)
                await coordinator.removeInstallation(installation.id)
            } else {
                await cache.removeChat(instanceId: "instance-progress-lifecycle", chatId: model.chat.id)
            }
            AidenChatProgressLifecycleURLProtocol.releaseHeldRequest()
            await loading.value
            XCTAssertNil(model.catalog)
            XCTAssertFalse(model.canSend)
            let persisted = await cache.loadChat(instanceId: "instance-progress-lifecycle", chatId: model.chat.id)
            XCTAssertNil(persisted)
        }
    }

    @MainActor
    func testCatalogRevocationRedactsPublishedTranscriptBeforePurgeCompletes() async throws {
        let root = FileManager.default.temporaryDirectory.appending(path: "aiden-published-revocation-\(UUID())")
        defer { try? FileManager.default.removeItem(at: root); AidenChatProgressLifecycleURLProtocol.reset() }
        let cache = AidenChatCache(root: root)
        let cleanup = AidenChatWriteTestGate()
        var coordinator: AidenRemoteCoordinator!
        let published = expectation(description: "fresh transcript published")
        let model = try await makeProgressLifecycleModel(mode: .denied, cache: cache,
            onCoordinator: { coordinator = $0 }, onChatUpdated: { _ in published.fulfill() })
        var remote = model.chat
        remote.messages = [AidenChatMessage(id: "private", role: .assistant, text: "Published private transcript", createdAt: Date())]
        let fixture = AidenStreamRecoveryFixture(chat: remote)
        AidenChatProgressLifecycleURLProtocol.setResponseOverride { request in
            if request.url?.path.hasSuffix("/models") == true {
                return (401, "application/json", Data(#"{"error":{"code":"credential_revoked","message":"Pair again","requestId":"catalog","retryable":false}}"#.utf8))
            }
            return fixture.response(request)
        }
        model.beforeRemovalAttachmentCleanup = { await cleanup.waitIfArmed() }
        await cleanup.arm()
        let held = expectation(description: "catalog revocation held")
        AidenChatProgressLifecycleURLProtocol.holdNextRequest(endingIn: "/models") { held.fulfill() }
        let loading = Task { await model.load(observeProgress: false) }
        await fulfillment(of: [held, published], timeout: 3)
        XCTAssertEqual(model.chat.messages.map(\.text), ["Published private transcript"])
        AidenChatProgressLifecycleURLProtocol.releaseHeldRequest()
        await waitForChatWrite(cleanup)
        // The shell has not switched to pairing and disk cleanup is suspended.
        // The still-mounted model must already have redacted its transcript.
        XCTAssertEqual(coordinator.connectionState, .connected)
        let beforePurge = await AidenChatCache(root: root).loadChat(instanceId: "instance-progress-lifecycle", chatId: model.chat.id)
        XCTAssertEqual(beforePurge?.messages.map(\.text), ["Published private transcript"])
        XCTAssertTrue(model.chat.messages.isEmpty)
        XCTAssertFalse(model.canSend)
        await cleanup.release()
        await loading.value
        XCTAssertTrue(model.chat.messages.isEmpty)
        XCTAssertEqual(coordinator.connectionState, .needsPairing)
        let afterPurge = await AidenChatCache(root: root).loadChat(instanceId: "instance-progress-lifecycle", chatId: model.chat.id)
        XCTAssertNil(afterPurge)
    }

    @MainActor
    func testCatalogRevocationFencesHeldTranscript() async throws {
        let root = FileManager.default.temporaryDirectory.appending(path: "aiden-catalog-revocation-\(UUID())")
        defer { try? FileManager.default.removeItem(at: root); AidenChatProgressLifecycleURLProtocol.reset() }
        let cache = AidenChatCache(root: root)
        var coordinator: AidenRemoteCoordinator!
        var publications = 0
        let model = try await makeProgressLifecycleModel(mode: .denied, cache: cache,
            onCoordinator: { coordinator = $0 }, onChatUpdated: { _ in publications += 1 })
        let fixture = AidenStreamRecoveryFixture(chat: model.chat)
        AidenChatProgressLifecycleURLProtocol.setResponseOverride { request in
            if request.url?.path.hasSuffix("/models") == true {
                return (401, "application/json", Data(#"{"error":{"code":"credential_revoked","message":"Pair again","requestId":"catalog","retryable":false}}"#.utf8))
            }
            return fixture.response(request)
        }
        let held = expectation(description: "transcript held")
        AidenChatProgressLifecycleURLProtocol.holdNextRequest(endingIn: "/chats/" + model.chat.id) { held.fulfill() }
        let loading = Task { await model.load(observeProgress: false) }
        await fulfillment(of: [held], timeout: 3)
        for _ in 0..<300 where coordinator.installationStore.activeInstallation != nil {
            try await Task.sleep(for: .milliseconds(10))
        }
        XCTAssertNil(coordinator.installationStore.activeInstallation)
        AidenChatProgressLifecycleURLProtocol.releaseHeldRequest()
        await loading.value
        XCTAssertEqual(publications, 0)
        XCTAssertNil(model.catalog)
        XCTAssertFalse(model.canSend)
    }

    @MainActor
    func testRejectedDetailLoadDoesNotMutateOrPublish() async throws {
        let root = FileManager.default.temporaryDirectory.appending(path: "aiden-rejected-load-\(UUID())")
        defer { try? FileManager.default.removeItem(at: root) }
        let gate = AidenChatWriteTestGate()
        let cache = AidenChatCache(root: root, beforeChatWrite: { await gate.waitIfArmed() })
        var publications: [AidenChat] = []
        let model = try await makeProgressLifecycleModel(
            mode: .denied,
            cache: cache,
            onChatUpdated: { publications.append($0) }
        )
        let originalTitle = model.chat.title
        var remote = model.chat
        remote.title = "Rejected remote title"
        let fixture = AidenStreamRecoveryFixture(chat: remote)
        AidenChatProgressLifecycleURLProtocol.setResponseOverride { fixture.response($0) }
        await gate.arm()
        let loading = Task { await model.load() }
        await waitForChatWrite(gate)
        await cache.removeChat(instanceId: "instance-progress-lifecycle", chatId: model.chat.id)
        await gate.release()
        await loading.value
        XCTAssertEqual(model.chat.title, originalTitle)
        XCTAssertTrue(publications.isEmpty)
        let persisted = await cache.loadChat(instanceId: "instance-progress-lifecycle", chatId: model.chat.id)
        XCTAssertNil(persisted)
        model.stopProgressObservation()
    }

    @MainActor
    func testRejectedAcceptedTurnDoesNotRecreateStreamOrStartConsumer() async throws {
        let root = FileManager.default.temporaryDirectory.appending(path: "aiden-rejected-turn-\(UUID())")
        defer { try? FileManager.default.removeItem(at: root) }
        let gate = AidenChatWriteTestGate()
        let cache = AidenChatCache(root: root, beforeChatWrite: { await gate.waitIfArmed() })
        let model = try await makeProgressLifecycleModel(mode: .denied, cache: cache)
        let fixture = AidenStreamRecoveryFixture(chat: model.chat)
        AidenChatProgressLifecycleURLProtocol.setResponseOverride { request in
            if request.url?.path.hasSuffix("/turns") == true {
                return (202, "application/json", Data(#"{"turnId":"turn-recovery","streamId":"stream-recovery","status":"queued","message":{"id":"accepted-message","role":"user","text":"Hello","createdAt":"2026-09-22T00:00:00Z"}}"#.utf8))
            }
            return fixture.response(request)
        }
        await model.load()
        model.draft = "Hello"
        XCTAssertTrue(model.canSend)
        await gate.arm()
        let sending = Task { await model.send() }
        await waitForChatWrite(gate)
        await cache.removeChat(instanceId: "instance-progress-lifecycle", chatId: model.chat.id)
        await gate.release()
        await sending.value
        let stream = await cache.loadActiveStream(instanceId: "instance-progress-lifecycle", chatId: model.chat.id)
        let persisted = await cache.loadChat(instanceId: "instance-progress-lifecycle", chatId: model.chat.id)
        XCTAssertNil(stream)
        XCTAssertNil(persisted)
        XCTAssertTrue(fixture.eventCursors.isEmpty)
        XCTAssertFalse(model.chat.messages.contains { $0.id == "accepted-message" })
        XCTAssertNil(model.streamState)
        model.stopProgressObservation()
    }

    @MainActor
    func testRemovalBetweenChatAndStreamWritesDoesNotStartConsumer() async throws {
        let root = FileManager.default.temporaryDirectory.appending(path: "aiden-stream-companion-\(UUID())")
        defer { try? FileManager.default.removeItem(at: root) }
        let gate = AidenChatWriteTestGate()
        let cache = AidenChatCache(root: root, beforeActiveStreamWrite: { await gate.waitIfArmed() })
        let model = try await makeProgressLifecycleModel(mode: .denied, cache: cache)
        let fixture = AidenStreamRecoveryFixture(chat: model.chat)
        AidenChatProgressLifecycleURLProtocol.setResponseOverride { request in
            if request.url?.path.hasSuffix("/turns") == true {
                return (202, "application/json", Data(#"{"turnId":"turn-recovery","streamId":"stream-recovery","status":"queued","message":{"id":"accepted-message","role":"user","text":"Hello","createdAt":"2026-09-22T00:00:00Z"}}"#.utf8))
            }
            return fixture.response(request)
        }
        await model.load()
        model.draft = "Hello"
        XCTAssertTrue(model.canSend)
        await gate.arm()
        let sending = Task { await model.send() }
        await waitForChatWrite(gate)
        let admitted = await cache.loadChat(instanceId: "instance-progress-lifecycle", chatId: model.chat.id)
        XCTAssertTrue(admitted?.messages.contains { $0.id == "accepted-message" } == true)
        await cache.removeChat(instanceId: "instance-progress-lifecycle", chatId: model.chat.id)
        await gate.release()
        await sending.value
        let stream = await cache.loadActiveStream(instanceId: "instance-progress-lifecycle", chatId: model.chat.id)
        let persisted = await cache.loadChat(instanceId: "instance-progress-lifecycle", chatId: model.chat.id)
        XCTAssertNil(stream)
        XCTAssertNil(persisted)
        XCTAssertTrue(fixture.eventCursors.isEmpty)
        XCTAssertFalse(model.chat.messages.contains { $0.id == "accepted-message" })
        XCTAssertNil(model.streamState)
        model.stopProgressObservation()
    }

    @MainActor
    func testRemovalAfterFinalRetentionCheckDoesNotAdmitConsumer() async throws {
        let root = FileManager.default.temporaryDirectory.appending(path: "aiden-stream-companion-\(UUID())")
        defer { try? FileManager.default.removeItem(at: root) }
        let gate = AidenChatWriteTestGate()
        let cache = AidenChatCache(root: root)
        let model = try await makeProgressLifecycleModel(mode: .denied, cache: cache)
        model.beforeConsumerAdmission = { await gate.waitIfArmed() }
        let fixture = AidenStreamRecoveryFixture(chat: model.chat)
        AidenChatProgressLifecycleURLProtocol.setResponseOverride { request in
            if request.url?.path.hasSuffix("/turns") == true {
                return (202, "application/json", Data(#"{"turnId":"turn-recovery","streamId":"stream-recovery","status":"queued","message":{"id":"accepted-message","role":"user","text":"Hello","createdAt":"2026-09-22T00:00:00Z"}}"#.utf8))
            }
            return fixture.response(request)
        }
        await model.load()
        model.draft = "Hello"
        XCTAssertTrue(model.canSend)
        await gate.arm()
        let sending = Task { await model.send() }
        await waitForChatWrite(gate)
        let admitted = await cache.loadChat(instanceId: "instance-progress-lifecycle", chatId: model.chat.id)
        XCTAssertTrue(admitted?.messages.contains { $0.id == "accepted-message" } == true)
        await cache.removeChat(instanceId: "instance-progress-lifecycle", chatId: model.chat.id)
        await gate.release()
        await sending.value
        let stream = await cache.loadActiveStream(instanceId: "instance-progress-lifecycle", chatId: model.chat.id)
        let persisted = await cache.loadChat(instanceId: "instance-progress-lifecycle", chatId: model.chat.id)
        XCTAssertNil(stream)
        XCTAssertNil(persisted)
        XCTAssertTrue(fixture.eventCursors.isEmpty)
        XCTAssertFalse(model.chat.messages.contains { $0.id == "accepted-message" })
        XCTAssertNil(model.streamState)
        model.stopProgressObservation()
    }

    @MainActor
    func testRemovalWhileTurnResponseIsHeldDoesNotReviveDetail() async throws {
        let root = FileManager.default.temporaryDirectory.appending(path: "aiden-stream-companion-\(UUID())")
        defer { try? FileManager.default.removeItem(at: root) }
        let cache = AidenChatCache(root: root)
        let model = try await makeProgressLifecycleModel(mode: .denied, cache: cache)
        let fixture = AidenStreamRecoveryFixture(chat: model.chat)
        AidenChatProgressLifecycleURLProtocol.setResponseOverride { request in
            if request.url?.path.hasSuffix("/turns") == true {
                return (202, "application/json", Data(#"{"turnId":"turn-recovery","streamId":"stream-recovery","status":"queued","message":{"id":"accepted-message","role":"user","text":"Hello","createdAt":"2026-09-22T00:00:00Z"}}"#.utf8))
            }
            return fixture.response(request)
        }
        await model.load()
        model.draft = "Hello"
        XCTAssertTrue(model.canSend)
        let arrived = expectation(description: "turn response held")
        AidenChatProgressLifecycleURLProtocol.holdNextRequest(endingIn: "/turns") { arrived.fulfill() }
        defer { AidenChatProgressLifecycleURLProtocol.releaseHeldRequest() }
        let sending = Task { await model.send() }
        await fulfillment(of: [arrived], timeout: 2)
        await cache.removeChat(instanceId: "instance-progress-lifecycle", chatId: model.chat.id)
        AidenChatProgressLifecycleURLProtocol.releaseHeldRequest()
        await sending.value
        let stream = await cache.loadActiveStream(instanceId: "instance-progress-lifecycle", chatId: model.chat.id)
        let persisted = await cache.loadChat(instanceId: "instance-progress-lifecycle", chatId: model.chat.id)
        XCTAssertNil(stream)
        XCTAssertNil(persisted)
        XCTAssertTrue(fixture.eventCursors.isEmpty)
        XCTAssertFalse(model.chat.messages.contains { $0.id == "accepted-message" })
        XCTAssertNil(model.streamState)
        model.stopProgressObservation()
    }

    @MainActor
    func testRemovalCancelsAdmittedConsumerBeforeHeldEventsPublish() async throws {
        let root = FileManager.default.temporaryDirectory.appending(path: "aiden-stream-companion-\(UUID())")
        defer { try? FileManager.default.removeItem(at: root) }
        let cache = AidenChatCache(root: root)
        let model = try await makeProgressLifecycleModel(mode: .denied, cache: cache)
        let fixture = AidenStreamRecoveryFixture(chat: model.chat)
        AidenChatProgressLifecycleURLProtocol.setResponseOverride { request in
            if request.url?.path.hasSuffix("/turns") == true {
                return (202, "application/json", Data(#"{"turnId":"turn-recovery","streamId":"stream-recovery","status":"queued","message":{"id":"accepted-message","role":"user","text":"Hello","createdAt":"2026-09-22T00:00:00Z"}}"#.utf8))
            }
            return fixture.response(request)
        }
        await model.load(observeProgress: false)
        model.draft = "Hello"
        XCTAssertTrue(model.canSend)
        let arrived = expectation(description: "consumer events held")
        AidenChatProgressLifecycleURLProtocol.holdNextRequest(endingIn: "/streams/stream-recovery/events") { arrived.fulfill() }
        defer { AidenChatProgressLifecycleURLProtocol.releaseHeldRequest() }
        // The chat's unrelated progress stream also ends in `/events`. Exercise
        // it while the stream-consumer hold is armed to prove it cannot steal
        // the intended gate.
        model.startProgressObservation()
        await model.waitForProgressObservation()
        XCTAssertFalse(model.isProgressObservationRunning)
        XCTAssertEqual(AidenChatProgressLifecycleURLProtocol.progressRequestCount, 1)
        await model.send()
        await fulfillment(of: [arrived], timeout: 2)
        let admitted = await cache.loadChat(instanceId: "instance-progress-lifecycle", chatId: model.chat.id)
        XCTAssertTrue(admitted?.messages.contains { $0.id == "accepted-message" } == true)
        await cache.removeChat(instanceId: "instance-progress-lifecycle", chatId: model.chat.id)
        AidenChatProgressLifecycleURLProtocol.releaseHeldRequest()
        for _ in 0..<10 { await Task.yield() }
        let stream = await cache.loadActiveStream(instanceId: "instance-progress-lifecycle", chatId: model.chat.id)
        let persisted = await cache.loadChat(instanceId: "instance-progress-lifecycle", chatId: model.chat.id)
        XCTAssertNil(stream)
        XCTAssertNil(persisted)
        XCTAssertEqual(fixture.eventCursors, [0])
        XCTAssertEqual(model.liveText, "")
        XCTAssertFalse(model.canSend)
        XCTAssertNil(model.streamState)
        model.stopProgressObservation()
    }

    @MainActor
    func testSupersededAcceptedTurnRetainsReceiptWithoutAnotherNetworkRead() async throws {
        let root = FileManager.default.temporaryDirectory.appending(path: "aiden-superseded-turn-\(UUID())")
        defer { try? FileManager.default.removeItem(at: root) }
        let gate = AidenChatWriteTestGate()
        let cache = AidenChatCache(root: root, beforeChatWrite: { await gate.waitIfArmed() })
        let model = try await makeProgressLifecycleModel(mode: .denied, cache: cache)
        let fixture = AidenStreamRecoveryFixture(chat: model.chat)
        AidenChatProgressLifecycleURLProtocol.setResponseOverride { request in
            if request.url?.path.hasSuffix("/turns") == true {
                return (202, "application/json", Data(#"{"turnId":"turn-recovery","streamId":"stream-recovery","status":"queued","message":{"id":"accepted-message","role":"user","text":"Hello","createdAt":"2026-09-22T00:00:00Z"}}"#.utf8))
            }
            return fixture.response(request)
        }
        await model.load()
        model.draft = "Hello"
        XCTAssertTrue(model.canSend)
        await gate.arm()
        let sending = Task { await model.send() }
        await waitForChatWrite(gate)
        var newer = model.chat
        newer.title = "Newer snapshot"
        try await cache.saveChat(newer, instanceId: "instance-progress-lifecycle", writeToken: cache.reserveChatWrite())
        await gate.release()
        await sending.value
        for _ in 0..<200 {
            if !fixture.eventCursors.isEmpty { break }
            try await Task.sleep(for: .milliseconds(10))
        }
        let stream = await cache.loadActiveStream(instanceId: "instance-progress-lifecycle", chatId: model.chat.id)
        let persisted = await cache.loadChat(instanceId: "instance-progress-lifecycle", chatId: model.chat.id)
        XCTAssertEqual(stream?.streamId, "stream-recovery")
        XCTAssertEqual(persisted?.title, "Newer snapshot")
        XCTAssertFalse(fixture.eventCursors.isEmpty)
        XCTAssertTrue(model.chat.messages.contains { $0.id == "accepted-message" })
        fixture.allowReconciliation = true
        for _ in 0..<200 {
            if await cache.loadActiveStream(instanceId: "instance-progress-lifecycle", chatId: model.chat.id) == nil { break }
            try await Task.sleep(for: .milliseconds(10))
        }
        model.stopProgressObservation()
    }

    /// Makes the winner's chat file write fail after its memory admission:
    /// "missing" leaves no readable file, "stale" leaves an older snapshot.
    private func failWinnerDiskWrite(root: URL, mode: String) throws {
        let chats = root.appending(path: "chats")
        if mode == "missing" {
            try FileManager.default.createDirectory(at: root, withIntermediateDirectories: true)
            try? FileManager.default.removeItem(at: chats)
            try Data("blocked directory".utf8).write(to: chats)
        } else {
            try FileManager.default.setAttributes([.posixPermissions: 0o555], ofItemAtPath: chats.path(percentEncoded: false))
        }
    }

    private func restoreChatsDirectory(root: URL) {
        try? FileManager.default.setAttributes([.posixPermissions: 0o755], ofItemAtPath: root.appending(path: "chats").path(percentEncoded: false))
    }

    @MainActor
    func testSupersededSendRebasesOnAdmittedWinnerWhenItsDiskWriteFails() async throws {
        for mode in ["missing", "stale"] {
            let root = FileManager.default.temporaryDirectory.appending(path: "aiden-superseded-turn-io-\(UUID())")
            defer { restoreChatsDirectory(root: root); try? FileManager.default.removeItem(at: root) }
            let gate = AidenChatWriteTestGate()
            let cache = AidenChatCache(root: root, beforeChatWrite: { await gate.waitIfArmed() })
            let model = try await makeProgressLifecycleModel(mode: .denied, cache: cache)
            let fixture = AidenStreamRecoveryFixture(chat: model.chat)
            AidenChatProgressLifecycleURLProtocol.setResponseOverride { request in
                if request.url?.path.hasSuffix("/turns") == true {
                    return (202, "application/json", Data(#"{"turnId":"turn-recovery","streamId":"stream-recovery","status":"queued","message":{"id":"accepted-message","role":"user","text":"Hello","createdAt":"2026-09-22T00:00:00Z"}}"#.utf8))
                }
                return fixture.response(request)
            }
            await model.load()
            let instance = "instance-progress-lifecycle"
            if mode == "stale" {
                var older = model.chat
                older.title = "Older disk snapshot"
                try await cache.saveChat(older, instanceId: instance, writeToken: cache.reserveChatWrite())
            }
            model.draft = "Hello"
            XCTAssertTrue(model.canSend, mode)
            await gate.arm()
            let sending = Task { await model.send() }
            await waitForChatWrite(gate)
            try failWinnerDiskWrite(root: root, mode: mode)
            var newer = model.chat
            newer.title = "Newer snapshot"
            do {
                try await cache.saveChat(newer, instanceId: instance, writeToken: cache.reserveChatWrite())
                XCTFail("The winner's disk write must fail (\(mode))")
            } catch {}
            let disk = await cache.loadChat(instanceId: instance, chatId: model.chat.id)
            XCTAssertEqual(disk?.title, mode == "stale" ? "Older disk snapshot" : nil, mode)
            await gate.release()
            await sending.value
            let stream = await cache.loadActiveStream(instanceId: instance, chatId: model.chat.id)
            XCTAssertEqual(stream?.streamId, "stream-recovery", mode)
            let admitted = await cache.admittedChat(instanceId: instance, chatId: model.chat.id)
            XCTAssertEqual(admitted?.title, "Newer snapshot", mode)
            XCTAssertTrue(admitted?.messages.contains { $0.id == "accepted-message" } == true, mode)
            XCTAssertTrue(model.chat.messages.contains { $0.id == "accepted-message" }, mode)
            fixture.allowReconciliation = true
            for _ in 0..<200 {
                if await cache.loadActiveStream(instanceId: instance, chatId: model.chat.id) == nil { break }
                try await Task.sleep(for: .milliseconds(10))
            }
            model.stopProgressObservation()
        }
    }

    @MainActor
    func testSupersededCreateKeepsAdmittedWinnerRowWhenItsDiskWriteFails() async throws {
        // "own": the create's own detail write fails (no winner).
        // "omitted": a list admitted after the winner omits the chat and wins.
        for mode in ["missing", "stale", "own", "omitted"] {
            let root = FileManager.default.temporaryDirectory.appending(path: "aiden-superseded-create-io-\(UUID())")
            defer { restoreChatsDirectory(root: root); try? FileManager.default.removeItem(at: root) }
            let gate = AidenChatWriteTestGate()
            let cache = AidenChatCache(root: root, beforeChatWrite: { await gate.waitIfArmed() })
            var workspace: AidenWorkspaceChatsModel!
            var publications: [AidenChat] = []
            var removals: [String] = []
            let detail = try await makeProgressLifecycleModel(mode: .denied, cache: cache, onCoordinator: { coordinator in
                workspace = AidenWorkspaceChatsModel(coordinator: coordinator, owner: try coordinator.ownerContext(for: "instance-progress-lifecycle"), workspaceId: "workspace-1", cache: cache, onChatUpdated: { publications.append($0) }, onChatRemoved: { removals.append($0) })
            })
            let instance = "instance-progress-lifecycle"
            if mode == "stale" {
                var older = detail.chat
                older.title = "Older disk snapshot"
                try await cache.saveChat(older, instanceId: instance, writeToken: cache.reserveChatWrite())
            }
            let encoder = JSONEncoder()
            encoder.dateEncodingStrategy = .iso8601
            let data = try encoder.encode(detail.chat)
            AidenChatProgressLifecycleURLProtocol.setResponseOverride { request in
                guard request.url?.path.hasSuffix("/chats") == true, request.httpMethod == "POST" else { return nil }
                return (201, "application/json", data)
            }
            await gate.arm()
            let creating = Task { await workspace.create() }
            await waitForChatWrite(gate)
            try failWinnerDiskWrite(root: root, mode: mode == "stale" ? "stale" : "missing")
            var newer = detail.chat
            if mode != "own" {
                newer.title = "Newer snapshot"
                do {
                    try await cache.saveChat(newer, instanceId: instance, writeToken: cache.reserveChatWrite())
                    XCTFail("The winner's disk write must fail (\(mode))")
                } catch {}
            }
            if mode == "omitted" {
                let listed = try await cache.saveChats([], instanceId: instance, workspaceId: "workspace-1", writeToken: cache.reserveChatWrite())
                XCTAssertTrue(listed, mode)
            }
            await gate.release()
            let created = await creating.value
            XCTAssertEqual(created?.title, newer.title, mode)
            XCTAssertEqual(workspace.chats.first { $0.id == newer.id }?.title, newer.title, mode)
            XCTAssertEqual(publications.map(\.title), [newer.title], mode)
            XCTAssertEqual(removals, [], mode)
            // Offline cold reopen: the list cache stayed writable even though
            // the detail file did not, so the created row must be durable.
            let reopened = AidenChatCache(root: root)
            let rows = await reopened.loadChats(instanceId: instance, workspaceId: "workspace-1")
            if mode == "omitted" {
                XCTAssertFalse(rows?.contains { $0.id == newer.id } == true, mode)
            } else {
                XCTAssertEqual(rows?.first { $0.id == newer.id }?.title, newer.title, mode)
            }
        }
    }

    @MainActor
    func testAcceptedCreateSurvivesUnrelatedRowAndEmptyListUpdates() async throws {
        for refresh in [false, true] {
            let root = FileManager.default.temporaryDirectory.appending(path: "aiden-create-interleaving-\(UUID())")
            defer { try? FileManager.default.removeItem(at: root) }
            let gate = AidenChatWriteTestGate()
            let cache = AidenChatCache(root: root, beforeChatWrite: { await gate.waitIfArmed() })
            var workspace: AidenWorkspaceChatsModel!
            var publications: [AidenChat] = []
            let detail = try await makeProgressLifecycleModel(mode: .denied, cache: cache, onCoordinator: { coordinator in
                workspace = AidenWorkspaceChatsModel(coordinator: coordinator, owner: try coordinator.ownerContext(for: "instance-progress-lifecycle"), workspaceId: "workspace-1", cache: cache, onChatUpdated: { publications.append($0) })
            })
            let encoder = JSONEncoder()
            encoder.dateEncodingStrategy = .iso8601
            let data = try encoder.encode(detail.chat)
            AidenChatProgressLifecycleURLProtocol.setResponseOverride { request in
                guard request.url?.path.hasSuffix("/chats") == true else { return nil }
                return request.httpMethod == "POST" ? (201, "application/json", data) : (200, "application/json", Data(#"{"chats":[]}"#.utf8))
            }
            await gate.arm()
            let creating = Task { await workspace.create() }
            await waitForChatWrite(gate)
            if refresh { await workspace.load() } else { workspace.accept(sampleChat()) }
            await gate.release()
            let created = await creating.value
            XCTAssertEqual(created?.id, detail.chat.id)
            XCTAssertTrue(workspace.chats.contains { $0.id == detail.chat.id })
            XCTAssertEqual(publications.map(\.id), [detail.chat.id])
            let list = await cache.loadChats(instanceId: "instance-progress-lifecycle", workspaceId: "workspace-1")
            XCTAssertTrue(list?.contains { $0.id == detail.chat.id } == true)
        }
    }

    @MainActor
    func testAcceptedRenameSurvivesUnrelatedRowButHonorsNewerListOmission() async throws {
        for refresh in [false, true] {
            let root = FileManager.default.temporaryDirectory.appending(path: "aiden-rename-interleaving-\(UUID())")
            defer { try? FileManager.default.removeItem(at: root) }
            let gate = AidenChatWriteTestGate()
            let cache = AidenChatCache(root: root, beforeChatWrite: { await gate.waitIfArmed() })
            var workspace: AidenWorkspaceChatsModel!
            var publications: [AidenChat] = []
            let detail = try await makeProgressLifecycleModel(mode: .denied, cache: cache, onCoordinator: { coordinator in
                workspace = AidenWorkspaceChatsModel(coordinator: coordinator, owner: try coordinator.ownerContext(for: "instance-progress-lifecycle"), workspaceId: "workspace-1", cache: cache, onChatUpdated: { publications.append($0) })
            })
            let encoder = JSONEncoder()
            encoder.dateEncodingStrategy = .iso8601
            var renamed = detail.chat
            renamed.title = "Renamed successfully"
            let data = try encoder.encode(renamed)
            AidenChatProgressLifecycleURLProtocol.setResponseOverride { request in
                guard request.url?.path.contains("/chats") == true else { return nil }
                return request.httpMethod == "PATCH" ? (200, "application/json", data) : (200, "application/json", Data(#"{"chats":[]}"#.utf8))
            }
            await gate.arm()
            let creating = Task { await workspace.rename(detail.chat, to: "Renamed successfully") }
            await waitForChatWrite(gate)
            if refresh { await workspace.load() } else { workspace.accept(sampleChat()) }
            await gate.release()
            await creating.value
            XCTAssertEqual(workspace.chats.first { $0.id == detail.chat.id }?.displayTitle, refresh ? nil : "Renamed successfully")
            XCTAssertEqual(workspace.chats.contains { $0.id == detail.chat.id }, !refresh)
            XCTAssertEqual(publications.map(\.id), refresh ? [] : [detail.chat.id])
            let list = await cache.loadChats(instanceId: "instance-progress-lifecycle", workspaceId: "workspace-1")
            XCTAssertEqual(list?.contains { $0.id == detail.chat.id }, !refresh)
        }
    }

    @MainActor
    func testRejectedWorkspaceMutationDoesNotPublishOrReplaceNewerList() async throws {
        for creating in [false, true] {
            let root = FileManager.default.temporaryDirectory.appending(path: "aiden-rejected-workspace-\(UUID())")
            defer { try? FileManager.default.removeItem(at: root) }
            let gate = AidenChatWriteTestGate()
            let cache = AidenChatCache(root: root, beforeChatWrite: { await gate.waitIfArmed() })
            var workspace: AidenWorkspaceChatsModel!
            var publications: [AidenChat] = []
            let detail = try await makeProgressLifecycleModel(mode: .denied, cache: cache, onCoordinator: { coordinator in
                workspace = AidenWorkspaceChatsModel(coordinator: coordinator, owner: try coordinator.ownerContext(for: "instance-progress-lifecycle"), workspaceId: "workspace-1", cache: cache, onChatUpdated: { publications.append($0) })
            })
            var remote = detail.chat
            remote.title = "Rejected mutation"
            let encoder = JSONEncoder()
            encoder.dateEncodingStrategy = .iso8601
            let data = try encoder.encode(remote)
            let detailID = detail.chat.id
            AidenChatProgressLifecycleURLProtocol.setResponseOverride { request in
                if request.httpMethod == "GET", request.url?.path.hasSuffix("/chats/" + detailID) == true {
                    return (503, "application/json", Data("{}".utf8))
                }
                guard request.httpMethod == "POST" || request.httpMethod == "PATCH" else { return nil }
                return (request.httpMethod == "POST" ? 201 : 200, "application/json", data)
            }
            await gate.arm()
            let mutation = Task { () -> AidenChat? in
                if creating { return await workspace.create() }
                await workspace.rename(detail.chat, to: "Requested title")
                return nil
            }
            await waitForChatWrite(gate)
            var newer = detail.chat
            newer.title = "Newer owner"
            workspace.accept(newer)
            try await cache.saveChat(newer, instanceId: "instance-progress-lifecycle", writeToken: cache.reserveChatWrite())
            await gate.release()
            let result = await mutation.value
            XCTAssertEqual(result?.title, creating ? "Newer owner" : nil)
            XCTAssertEqual(publications.map(\.title), ["Newer owner"])
            XCTAssertEqual(workspace.chats.first?.title, "Newer owner")
            let persisted = await cache.loadChat(instanceId: "instance-progress-lifecycle", chatId: detail.chat.id)
            XCTAssertEqual(persisted?.title, "Newer owner")
        }
    }

    @MainActor
    func testFailedDetailReadmissionKeepsDeletedChatOutOfOfflineLists() async throws {
        let root = FileManager.default.temporaryDirectory.appending(path: "aiden-failed-readmission-\(UUID())")
        defer { try? FileManager.default.removeItem(at: root) }
        let cache = AidenChatCache(root: root)
        let model = try await makeProgressLifecycleModel(mode: .denied, cache: cache)
        let instanceId = "instance-progress-lifecycle"
        try await cache.saveChats([model.chat], instanceId: instanceId, workspaceId: "workspace-1", writeToken: cache.reserveChatWrite())
        await cache.removeChat(instanceId: instanceId, chatId: model.chat.id)
        // Make only detailed persistence fail; workspace list storage remains writable.
        let chatsDirectory = root.appending(path: "chats")
        try? FileManager.default.removeItem(at: chatsDirectory)
        try Data("not a directory".utf8).write(to: chatsDirectory)
        do {
            try await cache.saveChat(model.chat, instanceId: instanceId, writeToken: cache.reserveChatWrite())
            XCTFail("The detail write must fail")
        } catch {}
        try await cache.saveChats([model.chat], instanceId: instanceId, workspaceId: "workspace-1", writeToken: cache.reserveChatWrite())
        let reopened = AidenChatCache(root: root)
        let offline = await reopened.loadChats(instanceId: instanceId, workspaceId: "workspace-1")
        XCTAssertEqual(offline?.count, 0)
    }

    @MainActor
    func testRemovedWorkspaceMutationDoesNotPublishOrKeepOptimisticRow() async throws {
        for creating in [false, true] {
            let root = FileManager.default.temporaryDirectory.appending(path: "aiden-rejected-workspace-\(UUID())")
            defer { try? FileManager.default.removeItem(at: root) }
            let gate = AidenChatWriteTestGate()
            let cache = AidenChatCache(root: root, beforeChatWrite: { await gate.waitIfArmed() })
            var workspace: AidenWorkspaceChatsModel!
            var publications: [AidenChat] = []
            var removals: [String] = []
            let detail = try await makeProgressLifecycleModel(mode: .denied, cache: cache, onCoordinator: { coordinator in
                workspace = AidenWorkspaceChatsModel(coordinator: coordinator, owner: try coordinator.ownerContext(for: "instance-progress-lifecycle"), workspaceId: "workspace-1", cache: cache, onChatUpdated: { publications.append($0) }, onChatRemoved: { removals.append($0) })
            })
            var remote = detail.chat
            remote.title = "Rejected mutation"
            let encoder = JSONEncoder()
            encoder.dateEncodingStrategy = .iso8601
            let data = try encoder.encode(remote)
            AidenChatProgressLifecycleURLProtocol.setResponseOverride { request in
                guard request.httpMethod == "POST" || request.httpMethod == "PATCH" else { return nil }
                return (request.httpMethod == "POST" ? 201 : 200, "application/json", data)
            }
            try await cache.saveChats([detail.chat], instanceId: "instance-progress-lifecycle", workspaceId: "workspace-1", writeToken: cache.reserveChatWrite())
            await gate.arm()
            let mutation = Task { () -> AidenChat? in
                if creating { return await workspace.create() }
                await workspace.rename(detail.chat, to: "Requested title")
                return nil
            }
            await waitForChatWrite(gate)
            await cache.removeChat(instanceId: "instance-progress-lifecycle", chatId: detail.chat.id)
            await gate.release()
            let result = await mutation.value
            XCTAssertNil(result)
            XCTAssertTrue(publications.isEmpty)
            XCTAssertTrue(workspace.chats.isEmpty)
            XCTAssertEqual(removals, [detail.chat.id])
            let persisted = await cache.loadChat(instanceId: "instance-progress-lifecycle", chatId: detail.chat.id)
            XCTAssertNil(persisted)
            // A delayed list producer cannot put the removed identity back.
            try await cache.saveChats([remote], instanceId: "instance-progress-lifecycle", workspaceId: "workspace-1", writeToken: cache.reserveChatWrite())
            let reopened = AidenChatCache(root: root)
            let offline = await reopened.loadChats(instanceId: "instance-progress-lifecycle", workspaceId: "workspace-1")
            XCTAssertEqual(offline?.count, 0)
        }
    }

    @MainActor
    func testRejectedOldWorkspaceMutationCannotRemoveNewerParentRow() async throws {
        for creating in [false, true] {
            let root = FileManager.default.temporaryDirectory.appending(path: "aiden-superseded-removal-\(UUID())")
            defer { try? FileManager.default.removeItem(at: root) }
            let gate = AidenChatWriteTestGate()
            let cache = AidenChatCache(root: root, beforeChatWrite: { await gate.waitIfArmed() })
            var workspace: AidenWorkspaceChatsModel!
            var publications: [AidenChat] = []
            var removals: [String] = []
            let detail = try await makeProgressLifecycleModel(mode: .denied, cache: cache, onCoordinator: { coordinator in
                workspace = AidenWorkspaceChatsModel(coordinator: coordinator, owner: try coordinator.ownerContext(for: "instance-progress-lifecycle"), workspaceId: "workspace-1", cache: cache, onChatUpdated: { publications.append($0) }, onChatRemoved: { removals.append($0) })
            })
            var remote = detail.chat
            remote.title = "Rejected mutation"
            let encoder = JSONEncoder()
            encoder.dateEncodingStrategy = .iso8601
            let data = try encoder.encode(remote)
            AidenChatProgressLifecycleURLProtocol.setResponseOverride { request in
                guard request.httpMethod == "POST" || request.httpMethod == "PATCH" else { return nil }
                return (request.httpMethod == "POST" ? 201 : 200, "application/json", data)
            }
            await gate.arm()
            let mutation = Task { () -> AidenChat? in
                if creating { return await workspace.create() }
                await workspace.rename(detail.chat, to: "Requested title")
                return nil
            }
            await waitForChatWrite(gate)
            var newer = detail.chat
            newer.title = "Newer presentation"
            workspace.accept(newer)
            await cache.removeChat(instanceId: "instance-progress-lifecycle", chatId: detail.chat.id)
            await gate.release()
            let result = await mutation.value
            XCTAssertNil(result)
            XCTAssertTrue(publications.isEmpty)
            XCTAssertEqual(workspace.chats.first?.title, "Newer presentation")
            XCTAssertTrue(removals.isEmpty)
            let persisted = await cache.loadChat(instanceId: "instance-progress-lifecycle", chatId: detail.chat.id)
            XCTAssertNil(persisted)
        }
    }

    @MainActor
    func testRejectedBotPresentationUsesNewerCacheAndHonorsRemoval() async throws {
        for removed in [false, true] {
            let root = FileManager.default.temporaryDirectory.appending(path: "aiden-rejected-bot-\(UUID())")
            defer { try? FileManager.default.removeItem(at: root) }
            let gate = AidenChatWriteTestGate()
            let cache = AidenChatCache(root: root, beforeChatWrite: { await gate.waitIfArmed() })
            var coordinator: AidenRemoteCoordinator!
            let detail = try await makeProgressLifecycleModel(mode: .denied, cache: cache, onCoordinator: { coordinator = $0 })
            var remote = detail.chat
            remote.botId = "bot-test"
            remote.title = "Rejected response"
            let context = try coordinator.requestContext()
            await gate.arm()
            let presenting = Task { await aidenPersistBotChatForPresentation(remote, context: context, coordinator: coordinator, cache: cache) }
            await waitForChatWrite(gate)
            if removed {
                await cache.removeChat(instanceId: context.instanceId, chatId: remote.id)
            } else {
                var newer = remote
                newer.title = "Newer owner"
                try await cache.saveChat(newer, instanceId: context.instanceId, writeToken: cache.reserveChatWrite())
            }
            await gate.release()
            let admitted = await presenting.value
            XCTAssertEqual(admitted?.title, removed ? nil : "Newer owner")
            let persisted = await cache.loadChat(instanceId: context.instanceId, chatId: remote.id)
            XCTAssertEqual(persisted?.title, removed ? nil : "Newer owner")
        }
    }

    func testListTitleBeforeRenameActorEntrySurvivesLocalListOverwrite() async throws {
        let root = FileManager.default.temporaryDirectory.appending(path: "aiden-list-title-mailbox-\(UUID())")
        defer { try? FileManager.default.removeItem(at: root) }
        let cache = AidenChatCache(root: root)
        var receipt = sampleChat()
        receipt.title = "Receipt B"
        let origin = cache.reserveChatWrite()
        let cutoff = cache.reserveChatWrite()
        var remote = receipt
        remote.title = "Authoritative C"
        try await cache.saveChats([remote], instanceId: "title-mailbox", workspaceId: remote.workspaceId, writeToken: cache.reserveChatWrite(), isAuthoritativeFetch: true)
        // A local snapshot cannot rewrite the recorded HTTP title provenance.
        try await cache.saveChats([receipt], instanceId: "title-mailbox", workspaceId: receipt.workspaceId, writeToken: cache.reserveChatWrite())
        let presented = await cache.acceptRename(receipt, instanceId: "title-mailbox", origin: origin, cutoff: cutoff)
        XCTAssertEqual(presented?.displayTitle, remote.title)
        XCTAssertEqual(presented?.title, receipt.title)
        XCTAssertEqual(presented?.revision, receipt.revision)
        let reopened = AidenChatCache(root: root)
        let disk = await reopened.loadChat(instanceId: "title-mailbox", chatId: receipt.id)
        let restored = await reopened.presenting(try XCTUnwrap(disk), instanceId: "title-mailbox")
        XCTAssertEqual(restored.displayTitle, remote.title)
    }

    func testAuthoritativeListTitleSurvivesDetailHydrationWithOrWithoutListDiskFailure() async throws {
        for authoritativeTitle in ["Coherent list C", ""] {
            for failListWrite in [false, true] {
                for authoritative in [false, true] {
                    for requestedAfterReceipt in [false, true] {
                        let root = FileManager.default.temporaryDirectory.appending(path: "aiden-list-rename-disk-\(UUID())")
                        defer { try? FileManager.default.removeItem(at: root) }
                        let cache = AidenChatCache(root: root)
                        var receipt = sampleChat()
                        receipt.title = "Accepted rename B"
                        let origin = cache.reserveChatWrite()
                        let earlyListToken = cache.reserveChatWrite()
                        _ = await cache.acceptRename(receipt, instanceId: "list-disk", origin: origin, cutoff: cache.reserveChatWrite())
                        let listToken = requestedAfterReceipt ? cache.reserveChatWrite() : earlyListToken
                        if failListWrite {
                            let directory = root.appending(path: "lists")
                            try? FileManager.default.removeItem(at: directory)
                            try Data("blocked list directory".utf8).write(to: directory)
                        }
                        var latest = receipt
                        latest.title = authoritativeTitle
                        latest.revision = "list-C"
                        do {
                            try await cache.saveChats([latest], instanceId: "list-disk", workspaceId: latest.workspaceId, writeToken: listToken, isAuthoritativeFetch: authoritative)
                            XCTAssertFalse(failListWrite)
                        } catch { XCTAssertTrue(failListWrite) }
                        let shouldSupersede = authoritative && requestedAfterReceipt
                        let expectedTitle = shouldSupersede ? latest.title : receipt.title
                        let rows = await cache.admittedWorkspaceChats(instanceId: "list-disk", workspaceId: latest.workspaceId)
                        let admitted = try XCTUnwrap(rows?.first)
                        let presented = await cache.presenting(admitted, instanceId: "list-disk")
                        XCTAssertEqual(presented.displayTitle, expectedTitle)
                        XCTAssertEqual(presented.revision, latest.revision)
                        let detailed = await cache.admittedChat(instanceId: "list-disk", chatId: latest.id)
                        let canonical = try XCTUnwrap(detailed)
                        let hydrated = await cache.presenting(canonical, instanceId: "list-disk")
                        XCTAssertEqual(hydrated.displayTitle, expectedTitle)
                        XCTAssertEqual(hydrated.title, receipt.title)
                        XCTAssertEqual(hydrated.revision, receipt.revision)
                        let pending = await cache.needsRenameRefresh(instanceId: "list-disk", chatId: latest.id)
                        XCTAssertTrue(pending, "An older canonical detail still requires a coherent read before mutation")
                        let reopened = AidenChatCache(root: root)
                        let disk = await reopened.loadChat(instanceId: "list-disk", chatId: receipt.id)
                        let restored = await reopened.presenting(try XCTUnwrap(disk), instanceId: "list-disk")
                        XCTAssertEqual(restored.displayTitle, expectedTitle)
                        XCTAssertEqual(restored.title, receipt.title)
                        XCTAssertEqual(restored.revision, receipt.revision)
                        if shouldSupersede {
                            try await cache.saveFetchedChat(latest, instanceId: "list-disk", writeToken: cache.reserveChatWrite())
                            let retired = await cache.needsRenameRefresh(instanceId: "list-disk", chatId: latest.id)
                            XCTAssertFalse(retired)
                        }
                    }
                }
            }
        }
    }

    @MainActor
    func testRenamePublishesNewerListRowInsteadOfOlderDetailReceipt() async throws {
        let root = FileManager.default.temporaryDirectory.appending(path: "aiden-rename-list-row-\(UUID())")
        defer { try? FileManager.default.removeItem(at: root) }
        let gate = AidenChatWriteTestGate()
        let cache = AidenChatCache(root: root, beforeChatWrite: { await gate.waitIfArmed() })
        var workspace: AidenWorkspaceChatsModel!
        var publications: [AidenChat] = []
        let detail = try await makeProgressLifecycleModel(mode: .denied, cache: cache, onCoordinator: { coordinator in
            workspace = AidenWorkspaceChatsModel(coordinator: coordinator, owner: try coordinator.ownerContext(for: "instance-progress-lifecycle"), workspaceId: "workspace-1", cache: cache, onChatUpdated: { publications.append($0) })
        })
        var receipt = detail.chat
        receipt.title = "PATCH title"
        var newer = receipt
        newer.title = "Later list title"
        newer.revision = "newer-list-revision"
        // Whole seconds: the wire and cache encode ISO 8601 without fractions.
        newer.messages.append(AidenChatMessage(id: "newer-list-reply", role: .assistant, text: "Keep list winner", createdAt: Date(timeIntervalSince1970: Date().timeIntervalSince1970.rounded(.down))))
        let encoder = JSONEncoder()
        encoder.dateEncodingStrategy = .iso8601
        let receiptData = try encoder.encode(receipt)
        let listData = try encoder.encode(["chats": [newer]])
        AidenChatProgressLifecycleURLProtocol.setResponseOverride { request in
            if request.httpMethod == "PATCH" { return (200, "application/json", receiptData) }
            if request.url?.path.hasSuffix("/chats") == true { return (200, "application/json", listData) }
            return (503, "application/json", Data("{}".utf8))
        }
        await gate.arm()
        let renaming = Task { await workspace.rename(receipt, to: receipt.title) }
        await waitForChatWrite(gate)
        await workspace.load()
        await gate.release()
        await renaming.value
        XCTAssertEqual(workspace.chats.first?.revision, newer.revision)
        XCTAssertEqual(workspace.chats.first?.messages, newer.messages)
        XCTAssertEqual(publications.last?.displayTitle, newer.title)
        XCTAssertEqual(publications.last?.revision, newer.revision)
        let reopened = AidenChatCache(root: root)
        let restored = await reopened.presentedWorkspaceChat(instanceId: "instance-progress-lifecycle", workspaceId: newer.workspaceId, chatId: newer.id)
        XCTAssertEqual(restored?.displayTitle, newer.title)
        XCTAssertEqual(restored?.messages, newer.messages)
        let summaries = await reopened.loadChatSummaries(instanceId: "instance-progress-lifecycle")
        XCTAssertEqual(summaries?.summaries.first?.title, newer.title)
        XCTAssertEqual(summaries?.summaries.first?.revision, newer.revision)
    }

    @MainActor
    func testHeldRenamePreservesCanonicalWinnerAndDurableTitleOnRefreshFailure() async throws {
        for mode in ["settled", "unrelated", "remove", "purge"] {
            let root = FileManager.default.temporaryDirectory.appending(path: "aiden-rename-response-\(UUID())")
            defer { try? FileManager.default.removeItem(at: root) }
            let cache = AidenChatCache(root: root)
            var workspace: AidenWorkspaceChatsModel!
            let detail = try await makeProgressLifecycleModel(mode: .denied, cache: cache, onCoordinator: { coordinator in
                workspace = AidenWorkspaceChatsModel(coordinator: coordinator, owner: try coordinator.ownerContext(for: "instance-progress-lifecycle"), workspaceId: "workspace-1", cache: cache)
            })
            let instance = "instance-progress-lifecycle"
            let old = detail.chat
            var receipt = old
            receipt.title = "Accepted rename"
            receipt.revision = "opaque-rename"
            let encoder = JSONEncoder()
            encoder.dateEncodingStrategy = .iso8601
            let receiptData = try encoder.encode(receipt)
            let requests = AidenRenameRequestLog()
            AidenChatProgressLifecycleURLProtocol.setResponseOverride { request in
                requests.record(request)
                guard request.url?.path.hasSuffix("/chats/" + old.id) == true else { return nil }
                return request.httpMethod == "PATCH" ? (200, "application/json", receiptData) : (503, "application/json", Data("{}".utf8))
            }
            let arrived = expectation(description: "PATCH held")
            AidenChatProgressLifecycleURLProtocol.holdNextRequest(endingIn: "/chats/" + old.id) { arrived.fulfill() }
            let renaming = Task { await workspace.rename(old, to: receipt.title) }
            await fulfillment(of: [arrived], timeout: 2)
            var settled = old
            settled.title = "Canonical settled title"
            settled.revision = "opaque-settled"
            settled.messages.append(AidenChatMessage(id: "rename-final", role: .assistant, text: "Retain settled transcript", createdAt: Date()))
            try await cache.saveFetchedChat(settled, instanceId: instance, writeToken: cache.reserveChatWrite())
            if mode == "unrelated" { await cache.removeChat(instanceId: instance, chatId: "unrelated-deleted-chat") }
            if mode == "remove" { await cache.removeChat(instanceId: instance, chatId: old.id) }
            if mode == "purge" { await cache.purge(instanceId: instance) }
            AidenChatProgressLifecycleURLProtocol.releaseHeldRequest()
            await renaming.value
            let canonical = await cache.admittedChat(instanceId: instance, chatId: old.id)
            if ["settled", "unrelated"].contains(mode) {
                XCTAssertEqual(canonical?.title, settled.title)
                XCTAssertEqual(canonical?.revision, settled.revision)
                XCTAssertEqual(canonical?.messages, settled.messages)
                XCTAssertEqual(workspace.chats.first?.displayTitle, receipt.title)
                XCTAssertEqual(workspace.chats.first?.revision, settled.revision)
                XCTAssertEqual(AidenChatSummary(chat: try XCTUnwrap(workspace.chats.first)).title, receipt.title)
                let reopened = AidenChatCache(root: root)
                let stored = await reopened.loadChat(instanceId: instance, chatId: old.id)
                let disk = try XCTUnwrap(stored)
                let presented = await reopened.presenting(disk, instanceId: instance)
                XCTAssertEqual(presented.displayTitle, receipt.title)
                XCTAssertEqual(presented.title, settled.title)
                let wire = try JSONSerialization.jsonObject(with: encoder.encode(presented)) as? [String: Any]
                XCTAssertEqual(wire?["title"] as? String, settled.title)
                XCTAssertNil(wire?["localTitleOverride"])
                // Offline next mutation must fail its read prerequisite, not submit another PATCH.
                await workspace.rename(presented, to: "Must wait for refresh")
                XCTAssertEqual(workspace.chats.first?.displayTitle, receipt.title)
                XCTAssertEqual(requests.count("PATCH"), 1)
                await workspace.remove(presented)
                XCTAssertEqual(requests.count("DELETE"), 0)
                var coherent = settled
                coherent.title = receipt.title
                coherent.revision = "fresh-prerequisite"
                let coherentData = try encoder.encode(coherent)
                var secondReceipt = coherent
                secondReceipt.title = "Second accepted title"
                secondReceipt.revision = "second-receipt"
                let secondData = try encoder.encode(secondReceipt)
                AidenChatProgressLifecycleURLProtocol.setResponseOverride { request in
                    requests.record(request)
                    guard request.url?.path.hasSuffix("/chats/" + old.id) == true else { return nil }
                    if request.httpMethod == "PATCH" { return (200, "application/json", secondData) }
                    return (200, "application/json", requests.count("PATCH") >= 2 ? secondData : coherentData)
                }
                await workspace.rename(presented, to: secondReceipt.title)
                XCTAssertEqual(requests.count("PATCH"), 2)
                XCTAssertEqual(requests.lastRevision(), coherent.revision)
                XCTAssertEqual(workspace.chats.first?.displayTitle, secondReceipt.title)
                let afterSuccess = AidenChatCache(root: root)
                let list = await afterSuccess.loadChats(instanceId: instance, workspaceId: old.workspaceId)
                let summaries = await afterSuccess.loadChatSummaries(instanceId: instance)
                XCTAssertEqual(list?.first?.title, secondReceipt.title)
                XCTAssertEqual(summaries?.summaries.first?.title, secondReceipt.title)
            } else {
                XCTAssertNil(canonical)
                XCTAssertTrue(workspace.chats.isEmpty)
                let pending = await cache.needsRenameRefresh(instanceId: instance, chatId: old.id)
                XCTAssertFalse(pending)
            }
        }
    }

    func testRenameRetirementSurvivesFailedUnlinkAndFreshFetchDiskFailure() async throws {
        for failDetailWrite in [false, true] {
            let root = FileManager.default.temporaryDirectory.appending(path: "aiden-rename-retire-\(UUID())")
            defer { try? FileManager.default.removeItem(at: root) }
            let cache = AidenChatCache(root: root, fileManager: AidenFailedRemovalFileManager())
            var chat = sampleChat()
            _ = await cache.acceptRename(chat, instanceId: "retirement", origin: cache.reserveChatWrite(), cutoff: cache.reserveChatWrite())
            if failDetailWrite {
                let directory = root.appending(path: "chats")
                try FileManager.default.removeItem(at: directory)
                try Data("blocked".utf8).write(to: directory)
            }
            chat.title = "Later coherent title"
            do {
                try await cache.saveFetchedChat(chat, instanceId: "retirement", writeToken: cache.reserveChatWrite())
                XCTAssertFalse(failDetailWrite)
            } catch { XCTAssertTrue(failDetailWrite) }
            let pending = await cache.needsRenameRefresh(instanceId: "retirement", chatId: chat.id)
            XCTAssertFalse(pending)
            let memory = await cache.presenting(chat, instanceId: "retirement")
            XCTAssertNil(memory.localTitleOverride)
            let reopened = AidenChatCache(root: root)
            let restored = await reopened.presenting(chat, instanceId: "retirement")
            XCTAssertEqual(restored.displayTitle, chat.title)
            if !failDetailWrite { XCTAssertNil(restored.localTitleOverride) }
        }
    }

    @MainActor
    func testFreshFetchRetiresRenameWhileReceiptPersistenceIsHeld() async throws {
        let root = FileManager.default.temporaryDirectory.appending(path: "aiden-rename-cache-await-\(UUID())")
        defer { try? FileManager.default.removeItem(at: root) }
        let gate = AidenChatWriteTestGate()
        let cache = AidenChatCache(root: root, beforeChatWrite: { await gate.waitIfArmed() })
        var receipt = sampleChat()
        receipt.title = "Older accepted rename"
        let origin = cache.reserveChatWrite()
        await gate.arm()
        let accepting = Task { await cache.acceptRename(receipt, instanceId: "rename-await", origin: origin, cutoff: cache.reserveChatWrite()) }
        await waitForChatWrite(gate)
        var fresh = receipt
        fresh.title = "Later coherent title"
        fresh.revision = "later-fetch"
        try await cache.saveFetchedChat(fresh, instanceId: "rename-await", writeToken: cache.reserveChatWrite())
        await gate.release()
        let presented = await accepting.value
        XCTAssertEqual(presented?.displayTitle, fresh.title)
        XCTAssertNil(presented?.localTitleOverride)
        let pending = await cache.needsRenameRefresh(instanceId: "rename-await", chatId: receipt.id)
        XCTAssertFalse(pending)
    }

    @MainActor
    func testRenameCompanionReadsCanonicalAfterMetadataSuspension() async throws {
        let root = FileManager.default.temporaryDirectory.appending(path: "aiden-rename-companion-\(UUID())")
        defer { try? FileManager.default.removeItem(at: root) }
        let gate = AidenChatWriteTestGate()
        let cache = AidenChatCache(root: root, beforeMetadataWrite: { await gate.waitIfArmed() })
        let receipt = sampleChat()
        let origin = cache.reserveChatWrite()
        let heldGet = cache.reserveChatWrite()
        let cutoff = cache.reserveChatWrite()
        let presented = await cache.acceptRename(receipt, instanceId: "companion", origin: origin, cutoff: cutoff)
        await gate.arm()
        let writing = Task { await cache.reconcileWorkspaceChat(presented ?? receipt, instanceId: "companion", authority: origin, cutoff: cutoff) }
        await waitForChatWrite(gate)
        var final = receipt
        final.revision = "settled-during-metadata-await"
        // Whole seconds: the cache persists ISO 8601 dates without fractions.
        final.messages.append(AidenChatMessage(id: "metadata-final", role: .assistant, text: "Retain this final reply", createdAt: Date(timeIntervalSince1970: Date().timeIntervalSince1970.rounded(.down))))
        try await cache.saveFetchedChat(final, instanceId: "companion", writeToken: heldGet)
        await gate.release()
        await writing.value
        let disk = await AidenChatCache(root: root).loadChats(instanceId: "companion", workspaceId: final.workspaceId)
        XCTAssertEqual(disk?.first?.revision, final.revision)
        XCTAssertEqual(disk?.first?.messages, final.messages)
    }

    @MainActor
    func testRenameSummaryCarriesWinningListAuthorityPastHeldOlderSummary() async throws {
        let root = FileManager.default.temporaryDirectory.appending(path: "aiden-rename-summary-order-\(UUID())")
        defer { try? FileManager.default.removeItem(at: root) }
        let gate = AidenChatWriteTestGate()
        let cache = AidenChatCache(root: root, beforeMetadataWrite: { await gate.waitIfArmed() })
        let receipt = sampleChat()
        let origin = cache.reserveChatWrite()
        let cutoff = cache.reserveChatWrite()
        _ = await cache.acceptRename(receipt, instanceId: "summary-order", origin: origin, cutoff: cutoff)
        let staleToken = cache.reserveChatWrite()
        await gate.arm()
        let stale = Task { try await cache.saveChatSummaries(.init(summaries: [], nextCursor: nil), instanceId: "summary-order", writeToken: staleToken) }
        await waitForChatWrite(gate)
        var winner = receipt
        winner.title = "Authoritative list title"
        winner.revision = "list-winner"
        try await cache.saveChats([winner], instanceId: "summary-order", workspaceId: winner.workspaceId, writeToken: cache.reserveChatWrite(), isAuthoritativeFetch: true)
        _ = await cache.reconcileWorkspaceChat(receipt, instanceId: "summary-order", authority: origin, cutoff: cutoff)
        await gate.release()
        try await stale.value
        let summary = await AidenChatCache(root: root).loadChatSummaries(instanceId: "summary-order")
        XCTAssertEqual(summary?.summaries.first?.title, winner.title)
        XCTAssertEqual(summary?.summaries.first?.revision, winner.revision)
    }

    @MainActor
    func testRenameCompanionCannotRevivePostReceiptListOrSummaryOmission() async throws {
        let root = FileManager.default.temporaryDirectory.appending(path: "aiden-rename-new-list-\(UUID())")
        defer { try? FileManager.default.removeItem(at: root) }
        let gate = AidenChatWriteTestGate()
        let cache = AidenChatCache(root: root, beforeMetadataWrite: { await gate.waitIfArmed() })
        let receipt = sampleChat()
        let origin = cache.reserveChatWrite()
        let cutoff = cache.reserveChatWrite()
        _ = await cache.acceptRename(receipt, instanceId: "omission", origin: origin, cutoff: cutoff)
        await gate.arm()
        let writing = Task { await cache.reconcileWorkspaceChat(receipt, instanceId: "omission", authority: origin, cutoff: cutoff) }
        await waitForChatWrite(gate)
        let listToken = cache.reserveChatWrite()
        try await cache.saveChats([], instanceId: "omission", workspaceId: receipt.workspaceId, writeToken: listToken)
        try await cache.saveChatSummaries(.init(summaries: [], nextCursor: nil), instanceId: "omission", writeToken: listToken)
        await gate.release()
        let published = await writing.value
        XCTAssertFalse(published)
        let reopened = AidenChatCache(root: root)
        let list = await reopened.loadChats(instanceId: "omission", workspaceId: receipt.workspaceId)
        let summary = await reopened.loadChatSummaries(instanceId: "omission")
        XCTAssertEqual(list?.count, 0)
        XCTAssertEqual(summary?.summaries.count, 0)
    }

    func testOlderRenameCannotOverlayNewerReceiptSupersededByFetch() async throws {
        let root = FileManager.default.temporaryDirectory.appending(path: "aiden-rename-two-receipts-\(UUID())")
        defer { try? FileManager.default.removeItem(at: root) }
        let cache = AidenChatCache(root: root)
        let older = sampleChat()
        let firstOrigin = cache.reserveChatWrite()
        let secondOrigin = cache.reserveChatWrite()
        let secondCutoff = cache.reserveChatWrite()
        var newer = older
        newer.title = "Latest coherent title"
        try await cache.saveFetchedChat(newer, instanceId: "two-renames", writeToken: cache.reserveChatWrite())
        _ = await cache.acceptRename(newer, instanceId: "two-renames", origin: secondOrigin, cutoff: secondCutoff)
        let result = await cache.acceptRename(older, instanceId: "two-renames", origin: firstOrigin, cutoff: cache.reserveChatWrite())
        XCTAssertEqual(result?.displayTitle, newer.title)
        XCTAssertNil(result?.localTitleOverride)
    }

    func testPostReceiptFetchWinsBeforeRenameActorAdmission() async throws {
        let root = FileManager.default.temporaryDirectory.appending(path: "aiden-rename-mailbox-\(UUID())")
        defer { try? FileManager.default.removeItem(at: root) }
        let cache = AidenChatCache(root: root)
        let receipt = sampleChat()
        let origin = cache.reserveChatWrite()
        let cutoff = cache.reserveChatWrite()
        var fresh = receipt
        fresh.title = "Post-receipt GET"
        let fetchToken = cache.reserveChatWrite()
        try await cache.saveFetchedChat(fresh, instanceId: "mailbox", writeToken: fetchToken)
        let presented = await cache.acceptRename(receipt, instanceId: "mailbox", origin: origin, cutoff: cutoff)
        XCTAssertEqual(presented?.title, fresh.title)
        XCTAssertNil(presented?.localTitleOverride)
    }

    func testRenameOverlaySurvivesPreReceiptFetchAndRetiresOnLaterFetch() async throws {
        for receiptFirst in [false, true] {
            let root = FileManager.default.temporaryDirectory.appending(path: "aiden-rename-orders-\(UUID())")
            defer { try? FileManager.default.removeItem(at: root) }
            let cache = AidenChatCache(root: root)
            var chat = sampleChat()
            let origin = cache.reserveChatWrite()
            let olderFetch = cache.reserveChatWrite()
            var receipt = chat
            receipt.title = "Successful title"
            receipt.revision = "opaque-receipt"
            chat.messages.append(AidenChatMessage(id: "rename-orders-final", role: .assistant, text: "Newer messages", createdAt: Date()))
            chat.revision = "opaque-get"
            if receiptFirst { _ = await cache.acceptRename(receipt, instanceId: "orders", origin: origin, cutoff: cache.reserveChatWrite()) }
            try await cache.saveFetchedChat(chat, instanceId: "orders", writeToken: olderFetch)
            if !receiptFirst { _ = await cache.acceptRename(receipt, instanceId: "orders", origin: origin, cutoff: cache.reserveChatWrite()) }
            let canonical = await cache.admittedChat(instanceId: "orders", chatId: chat.id)
            XCTAssertEqual(canonical?.revision, chat.revision)
            XCTAssertEqual(canonical?.messages, chat.messages)
            let pending = await cache.presenting(chat, instanceId: "orders")
            XCTAssertEqual(pending.displayTitle, receipt.title)
            var fresh = chat
            fresh.title = receipt.title
            fresh.revision = "coherent-refresh"
            try await cache.saveFetchedChat(fresh, instanceId: "orders", writeToken: cache.reserveChatWrite())
            let retired = await cache.needsRenameRefresh(instanceId: "orders", chatId: chat.id)
            XCTAssertFalse(retired)
            let reopened = AidenChatCache(root: root)
            let restored = await reopened.presenting(fresh, instanceId: "orders")
            XCTAssertNil(restored.localTitleOverride)
        }
    }

    @MainActor
    func testWorkspacePurgeRejectsStaleDiskFallbackAndAllowsFreshList() async throws {
        let root = FileManager.default.temporaryDirectory.appending(path: "aiden-workspace-purge-disk-\(UUID())")
        defer { try? FileManager.default.removeItem(at: root) }
        let cache = AidenChatCache(root: root, fileManager: AidenFailedRemovalFileManager())
        let chat = sampleChat()
        try await cache.saveChats([chat], instanceId: "instance-list", workspaceId: chat.workspaceId, writeToken: cache.reserveChatWrite())
        await cache.purge(instanceId: "instance-list")
        let stale = await AidenChatCache(root: root).loadChats(instanceId: "instance-list", workspaceId: chat.workspaceId)
        XCTAssertEqual(stale?.map(\.id), [chat.id], "The injected failed delete must leave disk evidence.")
        let rejected = await cache.admittedWorkspaceChats(instanceId: "instance-list", workspaceId: chat.workspaceId)
        XCTAssertNil(rejected)
        var fresh = chat
        fresh.title = "Fresh post-purge list"
        try await cache.saveChats([fresh], instanceId: "instance-list", workspaceId: chat.workspaceId, writeToken: cache.reserveChatWrite())
        let admitted = await cache.admittedWorkspaceChats(instanceId: "instance-list", workspaceId: chat.workspaceId)
        XCTAssertEqual(admitted?.map(\.title), [fresh.title])
    }

    @MainActor
    func testWorkspaceHeldListAdoptsNewerDetailAndDeletionOwners() async throws {
        for mode in ["detail", "omitted", "disk", "remove", "purge", "new-list"] {
            let root = FileManager.default.temporaryDirectory.appending(path: "aiden-workspace-list-owner-\(UUID())")
            defer { try? FileManager.default.removeItem(at: root) }
            let cache = AidenChatCache(root: root)
            var workspace: AidenWorkspaceChatsModel!
            let detail = try await makeProgressLifecycleModel(mode: .denied, cache: cache, onCoordinator: { coordinator in
                workspace = AidenWorkspaceChatsModel(coordinator: coordinator, owner: try coordinator.ownerContext(for: "instance-progress-lifecycle"), workspaceId: "workspace-1", cache: cache)
            })
            let instance = "instance-progress-lifecycle"
            let old = detail.chat
            let encoder = JSONEncoder()
            encoder.dateEncodingStrategy = .iso8601
            let data = try encoder.encode(["chats": mode == "omitted" ? [] : [old]])
            AidenChatProgressLifecycleURLProtocol.setResponseOverride { request in
                request.url?.path.hasSuffix("/chats") == true ? (200, "application/json", data) : nil
            }
            let arrived = expectation(description: "workspace list held")
            AidenChatProgressLifecycleURLProtocol.holdNextRequest(endingIn: "/chats") { arrived.fulfill() }
            let loading = Task { await workspace.load() }
            await fulfillment(of: [arrived], timeout: 2)
            var winner = old
            winner.title = "Settled title"
            winner.messages.append(AidenChatMessage(id: "settled-list", role: .assistant, text: "Settled transcript", createdAt: Date()))
            try await cache.saveChat(winner, instanceId: instance, writeToken: cache.reserveChatWrite())
            if mode == "remove" { await cache.removeChat(instanceId: instance, chatId: old.id) }
            if mode == "purge" { await cache.purge(instanceId: instance) }
            if mode == "new-list" {
                try await cache.saveChats([], instanceId: instance, workspaceId: old.workspaceId, writeToken: cache.reserveChatWrite())
            }
            if mode == "disk" {
                let lists = root.appending(path: "lists")
                try? FileManager.default.removeItem(at: lists)
                try Data("blocked directory".utf8).write(to: lists)
            }
            AidenChatProgressLifecycleURLProtocol.releaseHeldRequest()
            await loading.value
            let removed = ["remove", "purge", "new-list"].contains(mode)
            XCTAssertEqual(workspace.chats.map(\.title), removed ? [] : [winner.title])
            XCTAssertEqual(workspace.chats.first?.messages.last?.text, removed ? nil : "Settled transcript")
            if mode != "disk" {
                let reopened = await AidenChatCache(root: root).loadChats(instanceId: instance, workspaceId: old.workspaceId)
                XCTAssertEqual(reopened?.map(\.title) ?? [], removed ? [] : [winner.title])
            }
        }
    }

    @MainActor
    func testAHeldBotGETCannotOverwriteANewerSave() async throws {
        for mode in ["newer", "disk", "remove", "purge"] {
            let root = FileManager.default.temporaryDirectory.appending(path: "aiden-bot-get-owner-\(UUID())")
            defer { try? FileManager.default.removeItem(at: root) }
            let cache = AidenChatCache(root: root)
            var coordinator: AidenRemoteCoordinator!
            let detail = try await makeProgressLifecycleModel(mode: .denied, cache: cache, onCoordinator: { coordinator = $0 })
            var old = detail.chat
            old.botId = "bot-test"
            old.title = "Held old GET"
            var newer = old
            newer.title = "Newer settled owner"
            let encoder = JSONEncoder()
            encoder.dateEncodingStrategy = .iso8601
            let oldData = try encoder.encode(old)
            let newData = try encoder.encode(newer)
            let context = try coordinator.requestContext()
            let client = try coordinator.remoteClient(for: context)
            let firstToken = cache.reserveChatWrite()
            let oldPath = "/chats/" + old.id
            AidenChatProgressLifecycleURLProtocol.setResponseOverride { request in request.url?.path.hasSuffix(oldPath) == true ? (200, "application/json", oldData) : nil }
            let arrived = expectation(description: "old Bot GET held")
            AidenChatProgressLifecycleURLProtocol.holdNextRequest(endingIn: "/chats/" + old.id) { arrived.fulfill() }
            let oldID = old.id
            let loading = Task {
                let response = try await client.chat(id: oldID)
                return await aidenPersistBotChatForPresentation(response, context: context, coordinator: coordinator, cache: cache, writeToken: firstToken)
            }
            await fulfillment(of: [arrived], timeout: 2)
            let secondToken = cache.reserveChatWrite()
            AidenChatProgressLifecycleURLProtocol.setResponseOverride { request in request.url?.path.hasSuffix("/chats/" + oldID) == true ? (200, "application/json", newData) : nil }
            let settled = try await client.chat(id: old.id)
            if mode == "disk" {
                let chats = root.appending(path: "chats")
                // Nothing has been persisted yet, so create the cache root
                // before replacing its chats directory with a blocking file.
                try FileManager.default.createDirectory(at: root, withIntermediateDirectories: true)
                try? FileManager.default.removeItem(at: chats)
                try Data("blocked directory".utf8).write(to: chats)
            }
            let accepted = await aidenPersistBotChatForPresentation(settled, context: context, coordinator: coordinator, cache: cache, writeToken: secondToken)
            XCTAssertEqual(accepted?.title, newer.title)
            if mode == "remove" { await cache.removeChat(instanceId: context.instanceId, chatId: old.id) }
            if mode == "purge" { await cache.purge(instanceId: context.instanceId) }
            AidenChatProgressLifecycleURLProtocol.releaseHeldRequest()
            let result = try await loading.value
            XCTAssertEqual(result?.title, ["remove", "purge"].contains(mode) ? nil : newer.title)
            let memory = await cache.admittedChat(instanceId: context.instanceId, chatId: old.id)
            XCTAssertEqual(memory?.title, result?.title)
            if mode == "newer" {
                let disk = await AidenChatCache(root: root).loadChat(instanceId: context.instanceId, chatId: old.id)
                XCTAssertEqual(disk?.title, newer.title)
            }
        }
    }

    @MainActor
    private func waitForChatWrite(_ gate: AidenChatWriteTestGate) async {
        // Wakes as soon as the caller parks on the gate; the timer only bounds
        // a caller that never arrives, so a slow simulator does not fail it.
        let deadline = Task {
            try? await Task.sleep(for: .seconds(10))
            await gate.stopWaitingForHold()
        }
        let reached = await gate.untilHolding()
        deadline.cancel()
        if !reached { XCTFail("Expected caller to reach held chat write") }
    }

    @MainActor
    func testHeldRecoveryStatusOwnsSendBeforeStreamConsumerStarts() async throws {
        let root = FileManager.default.temporaryDirectory.appending(path: "aiden-held-status-\(UUID())")
        defer { try? FileManager.default.removeItem(at: root) }
        let cache = AidenChatCache(root: root)
        let drafts = AidenChatDraftStore(root: root.appending(path: "drafts"))
        let session = await drafts.beginSession(instanceId: "instance-progress-lifecycle", chatId: "chat-progress-lifecycle")
        _ = try await drafts.save("Visible while offline", session: session)
        let model = try await makeProgressLifecycleModel(mode: .denied, cache: cache, draftStore: drafts)
        let fixture = AidenStreamRecoveryFixture(chat: model.chat)
        fixture.allowReconciliation = true
        AidenChatProgressLifecycleURLProtocol.setResponseOverride { fixture.response($0) }
        try await cache.saveActiveStream(
            .init(deviceId: "device-progress-lifecycle", streamId: "stream-recovery", turnId: "turn-recovery", lastSequence: 27),
            instanceId: "instance-progress-lifecycle", chatId: model.chat.id, chatWriteToken: cache.reserveChatWrite()
        )
        let arrived = expectation(description: "recovery status held")
        AidenChatProgressLifecycleURLProtocol.holdNextRequest(endingIn: "/streams/stream-recovery") { arrived.fulfill() }
        defer { AidenChatProgressLifecycleURLProtocol.releaseHeldRequest() }
        let load = Task { await model.load(observeProgress: false) }
        await fulfillment(of: [arrived], timeout: 5)
        XCTAssertEqual(model.draft, "Visible while offline")
        model.draft = "Must wait for recovery"
        XCTAssertFalse(model.canSend)
        await model.send()
        XCTAssertEqual(AidenChatProgressLifecycleURLProtocol.turnRequestCount, 0)
        let retained = await cache.loadActiveStream(instanceId: "instance-progress-lifecycle", chatId: model.chat.id)
        XCTAssertEqual(retained?.streamId, "stream-recovery")
        AidenChatProgressLifecycleURLProtocol.releaseHeldRequest()
        await load.value
        for _ in 0..<200 {
            if await cache.loadActiveStream(instanceId: "instance-progress-lifecycle", chatId: model.chat.id) == nil { break }
            try await Task.sleep(for: .milliseconds(20))
        }
        XCTAssertFalse(fixture.eventCursors.isEmpty)
    }

    @MainActor
    func testCacheWriteCannotPublishPreSendSnapshotAfterSendStarts() async throws {
        let root = FileManager.default.temporaryDirectory.appending(path: "aiden-held-cache-write-\(UUID())")
        defer { try? FileManager.default.removeItem(at: root) }
        let files = AidenHeldChatCacheFileManager()
        let cache = AidenChatCache(root: root, fileManager: files)
        var publications: [AidenChat] = []
        let model = try await makeProgressLifecycleModel(
            mode: .denied,
            cache: cache,
            onChatUpdated: { publications.append($0) }
        )
        let fixture = AidenStreamRecoveryFixture(chat: model.chat)
        AidenChatProgressLifecycleURLProtocol.setResponseOverride { fixture.response($0) }
        let writing = expectation(description: "chat cache write held")
        files.holdNextChatWrite { writing.fulfill() }
        defer { files.releaseWrite() }
        let reading = expectation(description: "old GET held while empty recovery probe settles")
        AidenChatProgressLifecycleURLProtocol.holdNextRequest(endingIn: "/chats/" + model.chat.id) { reading.fulfill() }
        let load = Task { await model.load(observeProgress: false) }
        await fulfillment(of: [reading], timeout: 5)
        model.draft = "New optimistic message"
        for _ in 0..<100 {
            if model.canSend { break }
            try await Task.sleep(for: .milliseconds(10))
        }
        XCTAssertTrue(model.canSend)
        AidenChatProgressLifecycleURLProtocol.releaseHeldRequest()
        await fulfillment(of: [writing], timeout: 5)
        let sending = expectation(description: "send held across old publication")
        AidenChatProgressLifecycleURLProtocol.holdNextRequest(endingIn: "/turns") { sending.fulfill() }
        defer { AidenChatProgressLifecycleURLProtocol.releaseHeldRequest() }
        model.draft = "New optimistic message"
        XCTAssertTrue(model.canSend)
        let send = Task { await model.send() }
        await fulfillment(of: [sending], timeout: 5)
        files.releaseWrite()
        await load.value
        XCTAssertTrue(publications.isEmpty)
        XCTAssertEqual(model.chat.messages.last?.text, "New optimistic message")
        AidenChatProgressLifecycleURLProtocol.releaseHeldRequest()
        await send.value
        XCTAssertFalse(files.didTimeOut)
    }

    @MainActor
    func testHeldLoadCannotOverwriteTerminalTranscriptOrCache() async throws {
        let root = FileManager.default.temporaryDirectory.appending(path: "aiden-held-terminal-load-\(UUID())")
        defer { try? FileManager.default.removeItem(at: root) }
        let cache = AidenChatCache(root: root)
        let drafts = AidenChatDraftStore(root: root.appending(path: "drafts"))
        let session = await drafts.beginSession(instanceId: "instance-progress-lifecycle", chatId: "chat-progress-lifecycle")
        _ = try await drafts.save("Saved composer", session: session)
        let model = try await makeProgressLifecycleModel(mode: .denied, cache: cache, draftStore: drafts)
        var final = model.chat
        final.messages.append(AidenChatMessage(id: "final-reply", role: .assistant, text: "Authoritative final", createdAt: Date()))
        let staleSnapshot = model.chat
        let staleWriteToken = cache.reserveChatWrite()
        let fixture = AidenStreamRecoveryFixture(chat: model.chat, finalChat: final)
        fixture.allowReconciliation = true
        fixture.allowTerminal = false
        AidenChatProgressLifecycleURLProtocol.setResponseOverride { fixture.response($0) }
        try await cache.saveActiveStream(
            .init(deviceId: "device-progress-lifecycle", streamId: "stream-recovery", turnId: "turn-recovery", lastSequence: 27),
            instanceId: "instance-progress-lifecycle", chatId: model.chat.id, chatWriteToken: cache.reserveChatWrite()
        )
        let arrived = expectation(description: "old transcript GET held")
        AidenChatProgressLifecycleURLProtocol.holdNextRequest(endingIn: "/chats/" + model.chat.id) { arrived.fulfill() }
        defer { AidenChatProgressLifecycleURLProtocol.releaseHeldRequest() }
        let load = Task { await model.load() }
        await fulfillment(of: [arrived], timeout: 5)
        fixture.allowTerminal = true
        for _ in 0..<200 {
            if await cache.loadActiveStream(instanceId: "instance-progress-lifecycle", chatId: model.chat.id) == nil { break }
            try await Task.sleep(for: .milliseconds(20))
        }
        XCTAssertEqual(model.chat.messages.last?.id, "final-reply")
        AidenChatProgressLifecycleURLProtocol.releaseHeldRequest()
        await load.value
        XCTAssertEqual(model.chat.messages.last?.id, "final-reply")
        // Deliver an already-admitted old write after the terminal write. This
        // deterministically models actor mailbox reordering, not a held GET.
        try await cache.saveChat(staleSnapshot, instanceId: "instance-progress-lifecycle", writeToken: staleWriteToken)
        let reopenedCache = AidenChatCache(root: root)
        let persisted = await reopenedCache.loadChat(instanceId: "instance-progress-lifecycle", chatId: model.chat.id)
        XCTAssertEqual(persisted?.messages.last?.id, "final-reply")
        XCTAssertEqual(model.draft, "Saved composer")
        XCTAssertNotNil(model.catalog)
        await waitForProgressRequestCount(1)
        XCTAssertGreaterThan(AidenChatProgressLifecycleURLProtocol.progressRequestCount, 0)
        model.stopProgressObservation()
    }

    @MainActor
    func testColdStreamReplayKeepsWarmCursorWithoutPerEventPersistence() async throws {
        let root = FileManager.default.temporaryDirectory.appending(path: "aiden-recovery-\(UUID())")
        defer { try? FileManager.default.removeItem(at: root) }
        let cache = AidenChatCache(root: root)
        let model = try await makeProgressLifecycleModel(mode: .denied, cache: cache)
        let fixture = AidenStreamRecoveryFixture(chat: model.chat)
        AidenChatProgressLifecycleURLProtocol.setResponseOverride { fixture.response($0) }
        try await cache.saveActiveStream(
            .init(deviceId: "device-progress-lifecycle", streamId: "stream-recovery", turnId: "turn-recovery", lastSequence: 27),
            instanceId: "instance-progress-lifecycle", chatId: model.chat.id, chatWriteToken: cache.reserveChatWrite()
        )
        await model.load(observeProgress: false)
        // `done` drains the rest of the reply over a few reveal ticks.
        for _ in 0..<200 {
            if model.streamState == .done, fixture.chatReads >= 2, model.liveText == "prefix suffix" { break }
            try await Task.sleep(for: .milliseconds(20))
        }
        XCTAssertEqual(model.streamState, .done)
        model.draft = "Next turn"
        XCTAssertFalse(model.canSend)
        XCTAssertEqual(model.liveText, "prefix suffix")
        XCTAssertEqual(fixture.eventCursors, [0, 1])
        let persisted = await cache.loadActiveStream(instanceId: "instance-progress-lifecycle", chatId: model.chat.id)
        XCTAssertEqual(persisted?.lastSequence, 27)
        XCTAssertEqual(AidenChatProgressLifecycleURLProtocol.turnRequestCount, 0)
        // A warm foreground load must not restart from the cold cache cursor.
        await model.load(observeProgress: false)
        XCTAssertEqual(fixture.eventCursors, [0, 1])
        XCTAssertEqual(model.liveText, "prefix suffix")
        fixture.allowReconciliation = true
        for _ in 0..<200 {
            if await cache.loadActiveStream(instanceId: "instance-progress-lifecycle", chatId: model.chat.id) == nil { break }
            try await Task.sleep(for: .milliseconds(20))
        }
        let finished = await cache.loadActiveStream(instanceId: "instance-progress-lifecycle", chatId: model.chat.id)
        XCTAssertNil(finished)
        XCTAssertTrue(model.canSend)
    }

    @MainActor
    func testStreamLostOfflineWaitsForNetworkWithoutProbingThenResumesOnceFromLastSequence() async throws {
        let root = FileManager.default.temporaryDirectory.appending(path: "aiden-network-wait-\(UUID())")
        defer { try? FileManager.default.removeItem(at: root) }
        let cache = AidenChatCache(root: root)
        let path = AidenNetworkAvailability(isNetworkAvailable: false)
        let model = try await makeProgressLifecycleModel(mode: .denied, cache: cache, networkPath: path)
        var final = model.chat
        final.messages.append(AidenChatMessage(id: "final-reply", role: .assistant, text: "prefix suffix", createdAt: Date()))
        let fixture = AidenNetworkWaitFixture(chat: model.chat, finalChat: final)
        AidenChatProgressLifecycleURLProtocol.setResponseOverride { fixture.response($0) }
        try await cache.saveActiveStream(
            .init(deviceId: "device-progress-lifecycle", streamId: "stream-network", turnId: "turn-network", lastSequence: 0),
            instanceId: "instance-progress-lifecycle", chatId: model.chat.id, chatWriteToken: cache.reserveChatWrite()
        )

        // The first stream delivers sequence 1 and ends without a terminal
        // frame while the device is offline.
        await model.load(observeProgress: false)
        for _ in 0..<400 {
            if model.isWaitingForNetwork { break }
            try await Task.sleep(for: .milliseconds(5))
        }
        XCTAssertTrue(model.isWaitingForNetwork)
        XCTAssertTrue(model.isStreaming)
        XCTAssertEqual(model.liveText, "prefix ")
        XCTAssertNil(model.presentedError, "losing the network is not an error")
        let restorationProbes = try XCTUnwrap(fixture.statusReadsBeforeFirstEvents)
        XCTAssertEqual(fixture.statusReads, restorationProbes, "the stream ending offline parks before any status probe")
        try await Task.sleep(for: .milliseconds(300))
        XCTAssertEqual(fixture.statusReads, restorationProbes, "no status probe is spent while offline")
        XCTAssertEqual(fixture.eventCursors, [0], "no reconnect is attempted while offline")
        XCTAssertNil(model.presentedError)

        // A flapping return wakes the one parked consumer exactly once.
        path.setAvailable(true)
        path.setAvailable(false)
        path.setAvailable(true)
        for _ in 0..<400 {
            if model.chat.messages.last?.id == "final-reply" && !model.isStreaming { break }
            try await Task.sleep(for: .milliseconds(5))
        }
        XCTAssertEqual(model.chat.messages.last?.id, "final-reply")
        XCTAssertFalse(model.isStreaming)
        XCTAssertFalse(model.isWaitingForNetwork)
        XCTAssertNil(model.presentedError)
        XCTAssertEqual(fixture.eventCursors, [0, 1], "one reconnect, resumed after the last applied sequence")
    }

    // MARK: - Streaming reveal gate

    @MainActor
    private func makeRevealModel(
        ticks: AidenManualRevealTicks,
        initialChat: AidenChat? = nil
    ) async throws -> (AidenChatViewModel, AidenRevealStreamFixture) {
        let model = try await makeProgressLifecycleModel(
            mode: .denied,
            initialChat: initialChat,
            streamingRevealTick: { await ticks.tick() }
        )
        let fixture = AidenRevealStreamFixture(chat: model.chat)
        AidenChatProgressLifecycleURLProtocol.setResponseOverride { fixture.response($0) }
        try await testCache!.saveActiveStream(
            .init(deviceId: "device-progress-lifecycle", streamId: "stream-reveal", turnId: "turn-reveal", lastSequence: 0),
            instanceId: "instance-progress-lifecycle", chatId: model.chat.id, chatWriteToken: testCache!.reserveChatWrite()
        )
        await model.load(observeProgress: false)
        try await waitUntil { AidenChatProgressLifecycleURLProtocol.hasOpenEventStream }
        return (model, fixture)
    }

    /// Releases reveal ticks one at a time until `condition` holds, since a
    /// paced reveal shows a burst over several ticks. Returns the ticks used.
    @MainActor
    @discardableResult
    private func releaseRevealTicks(
        _ ticks: AidenManualRevealTicks,
        until condition: @MainActor () -> Bool,
        file: StaticString = #filePath,
        line: UInt = #line
    ) async throws -> Int {
        var released = 0
        while !condition() {
            guard released < 40 else {
                XCTFail("The reveal never reached the condition.", file: file, line: line)
                return released
            }
            try await waitUntil({ ticks.pending > 0 || condition() }, file: file, line: line)
            guard ticks.pending > 0 else { continue }
            ticks.releaseAll()
            released += 1
            // Let the released tick run before the condition is checked.
            try await waitUntil({ ticks.pending > 0 || condition() }, file: file, line: line)
        }
        return released
    }

    @MainActor
    func testRevealTicksShowWholeWordsAndReleaseAHeldFragmentOnTheNextTick() async throws {
        defer { AidenChatProgressLifecycleURLProtocol.reset() }
        let ticks = AidenManualRevealTicks()
        let (model, _) = try await makeRevealModel(ticks: ticks)

        AidenChatProgressLifecycleURLProtocol.pushEvent(AidenRevealStreamFixture.frame(1, "text_delta", #"{"text":"Hello wor"}"#))
        try await waitUntil { ticks.pending == 1 && model.streamState == .running }
        XCTAssertEqual(model.liveText, "", "received text waits for the next reveal tick")

        ticks.releaseAll()
        try await waitUntil { !model.liveText.isEmpty }
        XCTAssertEqual(model.liveText, "Hello ", "a tick shows whole words and holds the partial one")

        // No whitespace arrives: the held fragment is released one tick later
        // rather than stalling until the word completes.
        try await waitUntil { ticks.pending == 1 }
        ticks.releaseAll()
        try await waitUntil { model.liveText == "Hello wor" }

        // A burst of tokens between ticks is paced out over several ticks,
        // a whole word or more at a time, rather than landing at once.
        for (offset, token) in ["ld, ", "how ", "are ", "you?"].enumerated() {
            AidenChatProgressLifecycleURLProtocol.pushEvent(
                AidenRevealStreamFixture.frame(2 + offset, "text_delta", #"{"text":"\#(token)"}"#)
            )
        }
        try await waitUntil { ticks.pending == 1 }
        try await Task.sleep(for: .milliseconds(50))
        XCTAssertEqual(model.liveText, "Hello wor")
        var revealed = [model.liveText]
        while model.liveText != "Hello world, how are you?" {
            try await waitUntil { ticks.pending == 1 }
            ticks.releaseAll()
            try await waitUntil { model.liveText != revealed.last }
            revealed.append(model.liveText)
            XCTAssertLessThan(revealed.count, 20, "the burst drains in a few ticks")
        }
        XCTAssertGreaterThan(revealed.count, 2, "the burst is paced over more than one tick")
        for step in revealed.dropFirst().dropLast() {
            XCTAssertEqual(step.last?.isWhitespace, true, "a paced tick ends on a word boundary: \(step)")
        }
    }

    @MainActor
    func testTheSettledReplyReplacesTheLiveReplyInOneUpdate() async throws {
        defer { AidenChatProgressLifecycleURLProtocol.reset() }
        let ticks = AidenManualRevealTicks()
        defer { ticks.releaseAll() }
        let (model, fixture) = try await makeRevealModel(ticks: ticks)
        AidenChatProgressLifecycleURLProtocol.pushEvent(AidenRevealStreamFixture.frame(1, "text_delta", #"{"text":"Hello world"}"#))
        try await waitUntil { ticks.pending == 1 }
        ticks.releaseAll()
        try await waitUntil { !model.liveText.isEmpty }
        fixture.commit(AidenChatMessage(id: "reply", role: .assistant, text: "Hello world", createdAt: Date()))

        // Every main-actor suspension is a chance to draw a frame. None may
        // draw the settled reply while the live copy is still up.
        let framesShowingBoth = AidenMainActorCounter()
        let sampler = Task { @MainActor in
            while !Task.isCancelled {
                if model.showsLiveResponse, model.chat.messages.contains(where: { $0.id == "reply" }) {
                    framesShowingBoth.value += 1
                }
                await Task.yield()
            }
        }
        AidenChatProgressLifecycleURLProtocol.pushEvent(
            AidenRevealStreamFixture.frame(2, "done", #"{"messageId":"reply"}"#, terminal: true)
        )
        try await waitUntil { model.chat.messages.contains(where: { $0.id == "reply" }) && !model.showsLiveResponse }
        sampler.cancel()
        XCTAssertEqual(framesShowingBoth.value, 0, "the reply was drawn twice during the hand-off")
        XCTAssertEqual(model.liveText, "")
    }

    @MainActor
    func testAReplyWithOnlyToolsStaysOnScreenUntilTheSettledTranscriptArrives() async throws {
        defer { AidenChatProgressLifecycleURLProtocol.reset() }
        let ticks = AidenManualRevealTicks()
        defer { ticks.releaseAll() }
        let (model, fixture) = try await makeRevealModel(ticks: ticks)
        AidenChatProgressLifecycleURLProtocol.pushEvent(
            AidenRevealStreamFixture.frame(1, "tool_started", #"{"toolId":"tool-1","name":"read_file"}"#)
        )
        try await waitUntil { !model.tools.isEmpty }
        fixture.commit(AidenChatMessage(id: "reply", role: .assistant, text: "Read the file.", createdAt: Date()))
        let held = expectation(description: "settled transcript read held")
        AidenChatProgressLifecycleURLProtocol.holdNextRequest(endingIn: "/chats/" + model.chat.id) { held.fulfill() }
        AidenChatProgressLifecycleURLProtocol.pushEvent(
            AidenRevealStreamFixture.frame(2, "done", #"{"messageId":"reply"}"#, terminal: true)
        )
        await fulfillment(of: [held], timeout: 5)
        XCTAssertFalse(model.isStreaming)
        XCTAssertTrue(model.showsLiveResponse, "the tool rows stay until the transcript that holds them is read")
        AidenChatProgressLifecycleURLProtocol.releaseHeldRequest()
        try await waitUntil { model.chat.messages.contains(where: { $0.id == "reply" }) }
        XCTAssertFalse(model.showsLiveResponse)
    }

    @MainActor
    func testDoneKeepsRevealingBufferedTextInsteadOfDumpingIt() async throws {
        defer { AidenChatProgressLifecycleURLProtocol.reset() }
        let ticks = AidenManualRevealTicks()
        defer { ticks.releaseAll() }
        let (model, fixture) = try await makeRevealModel(ticks: ticks)
        let words = (0..<60).map { "word\($0)" }.joined(separator: " ")
        AidenChatProgressLifecycleURLProtocol.pushEvent(
            AidenRevealStreamFixture.frame(1, "text_delta", #"{"text":"\#(words)"}"#)
        )
        try await waitUntil { ticks.pending == 1 }
        let readsBeforeTerminal = fixture.chatReads
        let held = expectation(description: "done transcript read held")
        AidenChatProgressLifecycleURLProtocol.holdNextRequest(endingIn: "/chats/" + model.chat.id) { held.fulfill() }
        AidenChatProgressLifecycleURLProtocol.pushEvent(
            AidenRevealStreamFixture.frame(2, "done", #"{"messageId":"reply"}"#, terminal: true)
        )
        await fulfillment(of: [held], timeout: 5)
        XCTAssertEqual(model.streamState, .done)
        XCTAssertEqual(fixture.chatReads, readsBeforeTerminal + 1, "done reads the transcript without waiting for the reveal")
        XCTAssertEqual(model.liveText, "", "done does not dump the buffered text in one frame")
        // While the transcript is read, ticks drain what is left, faster:
        // each tick shows a growing prefix of the reply, never all of it.
        var revealed = [model.liveText]
        let used = try await releaseRevealTicks(ticks) {
            if revealed.last != model.liveText { revealed.append(model.liveText) }
            return model.liveText == words
        }
        XCTAssertGreaterThan(used, 1, "the end of a reply is not shown in one tick")
        XCTAssertLessThan(used, 20, "the end of a reply drains within a few ticks")
        XCTAssertEqual(model.liveText, words)
        for (shorter, longer) in zip(revealed, revealed.dropFirst()) {
            XCTAssertTrue(longer.hasPrefix(shorter), "the reveal only appends")
        }
        AidenChatProgressLifecycleURLProtocol.releaseHeldRequest()
    }

    @MainActor
    func testErrorRevealsEverythingBufferedBeforeTheTranscriptIsRead() async throws {
        try await assertTerminalRevealsBufferedText(type: "error", payload: #"{"code":"internal_error","message":"Model failed"}"#, state: .error)
    }

    @MainActor
    func testCancelRevealsEverythingBufferedBeforeTheTranscriptIsRead() async throws {
        try await assertTerminalRevealsBufferedText(type: "cancelled", payload: #"{"source":"server"}"#, state: .cancelled)
    }

    @MainActor
    private func assertTerminalRevealsBufferedText(
        type: String,
        payload: String,
        state: AidenStreamState
    ) async throws {
        defer { AidenChatProgressLifecycleURLProtocol.reset() }
        let ticks = AidenManualRevealTicks()
        defer { ticks.releaseAll() }
        let (model, fixture) = try await makeRevealModel(ticks: ticks)
        AidenChatProgressLifecycleURLProtocol.pushEvent(AidenRevealStreamFixture.frame(1, "text_delta", #"{"text":"Hello wor"}"#))
        AidenChatProgressLifecycleURLProtocol.pushEvent(AidenRevealStreamFixture.frame(2, "text_delta", #"{"text":"ld"}"#))
        try await waitUntil { ticks.pending == 1 }
        XCTAssertEqual(model.liveText, "")
        let readsBeforeTerminal = fixture.chatReads
        let held = expectation(description: "\(type) transcript read held")
        AidenChatProgressLifecycleURLProtocol.holdNextRequest(endingIn: "/chats/" + model.chat.id) { held.fulfill() }
        AidenChatProgressLifecycleURLProtocol.pushEvent(AidenRevealStreamFixture.frame(3, type, payload, terminal: true))
        await fulfillment(of: [held], timeout: 5)
        XCTAssertEqual(model.streamState, state)
        XCTAssertEqual(model.liveText, "Hello world", "\(type) shows the whole reply without waiting for a tick")
        XCTAssertEqual(fixture.chatReads, readsBeforeTerminal + 1)
    }

    @MainActor
    func testABotChatSnapshotDropsRevealedBufferedAndReasoningText() async throws {
        defer { AidenChatProgressLifecycleURLProtocol.reset() }
        let ticks = AidenManualRevealTicks()
        defer { ticks.releaseAll() }
        let botChat = try AidenRemoteJSONDecoder.decode(AidenChat.self, from: Data(
            #"{"id":"chat-progress-lifecycle","workspaceId":"managed-home","botId":"bot-1","title":"Bot","messages":[],"createdAt":"2026-09-14T12:00:00Z","updatedAt":"2026-09-14T12:00:01Z","revision":"revision-1"}"#.utf8
        ))
        let (model, _) = try await makeRevealModel(ticks: ticks, initialChat: botChat)
        XCTAssertTrue(model.chat.isBotChat)

        AidenChatProgressLifecycleURLProtocol.pushEvent(AidenRevealStreamFixture.frame(1, "text_delta", #"{"text":"Old shown "}"#))
        try await releaseRevealTicks(ticks) { model.liveText == "Old shown " }
        // Reasoning, then reply text received but not yet revealed.
        AidenChatProgressLifecycleURLProtocol.pushEvent(AidenRevealStreamFixture.frame(2, "reasoning_delta", #"{"text":"Thinking"}"#))
        AidenChatProgressLifecycleURLProtocol.pushEvent(AidenRevealStreamFixture.frame(3, "text_delta", #"{"text":"old buffered "}"#))
        try await waitUntil { ticks.pending == 1 && model.reasoning == "Thinking" }
        XCTAssertEqual(model.liveText, "Old shown ")

        let held = expectation(description: "snapshot transcript read held")
        AidenChatProgressLifecycleURLProtocol.holdNextRequest(endingIn: "/chats/" + model.chat.id) { held.fulfill() }
        AidenChatProgressLifecycleURLProtocol.pushEvent(AidenRevealStreamFixture.frame(
            4, "snapshot", #"{"chatId":"chat-progress-lifecycle","turnId":"turn-reveal","reason":"reset","nextSequence":5}"#
        ))
        await fulfillment(of: [held], timeout: 5)
        XCTAssertEqual(model.liveText, "")
        XCTAssertEqual(model.reasoning, "")
        // The tick that was waiting when the snapshot landed reveals nothing.
        ticks.releaseAll()
        try await Task.sleep(for: .milliseconds(50))
        XCTAssertEqual(model.liveText, "", "the buffered text was dropped with the old copy")

        // The cumulative replacement after the reset starts from empty.
        AidenChatProgressLifecycleURLProtocol.releaseHeldRequest()
        AidenChatProgressLifecycleURLProtocol.pushEvent(AidenRevealStreamFixture.frame(5, "text_delta", #"{"text":"Fresh copy "}"#))
        try await releaseRevealTicks(ticks) { model.liveText.count >= "Fresh copy ".count }
        XCTAssertEqual(model.liveText, "Fresh copy ")
    }

    @MainActor
    func testWorkspaceSnapshotResetDropsBufferedTextAndGapSnapshotSuppressesDuplicateReplay() async throws {
        // 1. Workspace chat: live provider reset (`reason: "reset"`) clears revealed, buffered, and reasoning text,
        // reconciles once, and streams the replacement reply normally.
        do {
            defer { AidenChatProgressLifecycleURLProtocol.reset() }
            let ticks = AidenManualRevealTicks()
            defer { ticks.releaseAll() }
            let (model, fixture) = try await makeRevealModel(ticks: ticks)
            XCTAssertFalse(model.chat.isBotChat)

            AidenChatProgressLifecycleURLProtocol.pushEvent(AidenRevealStreamFixture.frame(1, "text_delta", #"{"text":"Draft shown "}"#))
            try await releaseRevealTicks(ticks) { model.liveText == "Draft shown " }
            AidenChatProgressLifecycleURLProtocol.pushEvent(AidenRevealStreamFixture.frame(2, "reasoning_delta", #"{"text":"Draft thought"}"#))
            AidenChatProgressLifecycleURLProtocol.pushEvent(AidenRevealStreamFixture.frame(3, "text_delta", #"{"text":"draft buffered "}"#))
            try await waitUntil { ticks.pending == 1 && model.reasoning == "Draft thought" }

            let readsBeforeReset = fixture.chatReads
            AidenChatProgressLifecycleURLProtocol.pushEvent(AidenRevealStreamFixture.frame(
                4, "snapshot", #"{"chatId":"chat-progress-lifecycle","turnId":"turn-reveal","reason":"reset","nextSequence":5}"#
            ))
            try await waitUntil { fixture.chatReads == readsBeforeReset + 1 }
            ticks.releaseAll()
            try await Task.sleep(for: .milliseconds(30))
            XCTAssertEqual(model.liveText, "")
            XCTAssertEqual(model.reasoning, "")

            AidenChatProgressLifecycleURLProtocol.pushEvent(AidenRevealStreamFixture.frame(5, "text_delta", #"{"text":"Replacement reply"}"#))
            try await releaseRevealTicks(ticks) { model.liveText == "Replacement reply" }
            XCTAssertEqual(model.liveText, "Replacement reply")
        }

        // 2. Gap recovery (`reason: "gap"` and legacy reason-less `snapshot` across a sequence jump):
        // triggers only 1 authoritative chat GET on the snapshot boundary, suppresses replayed deltas and
        // historical reset snapshots so the settled answer is never shown twice, and settles cleanly on `done`.
        for snapshotPayload in [
            #"{"chatId":"chat-progress-lifecycle","turnId":"turn-reveal","reason":"gap","nextSequence":4098}"#,
            #"{"chatId":"chat-progress-lifecycle","turnId":"turn-reveal","nextSequence":4098}"#,
        ] {
            defer { AidenChatProgressLifecycleURLProtocol.reset() }
            let ticks = AidenManualRevealTicks()
            defer { ticks.releaseAll() }
            let (model, fixture) = try await makeRevealModel(ticks: ticks)

            AidenChatProgressLifecycleURLProtocol.pushEvent(AidenRevealStreamFixture.frame(1, "text_delta", #"{"text":"Stale partial "}"#))
            try await releaseRevealTicks(ticks) { model.liveText == "Stale partial " }
            AidenChatProgressLifecycleURLProtocol.pushEvent(AidenRevealStreamFixture.frame(2, "reasoning_delta", #"{"text":"Stale reasoning"}"#))
            try await waitUntil { model.reasoning == "Stale reasoning" }

            fixture.commit(AidenChatMessage(id: "reply-gap", role: .assistant, text: "Authoritative final answer", createdAt: Date()))
            let readsBeforeGap = fixture.chatReads

            // Jump from sequence 2 -> 4097 snapshot: must trigger 1 chat read, not 2!
            AidenChatProgressLifecycleURLProtocol.pushEvent(AidenRevealStreamFixture.frame(4097, "snapshot", snapshotPayload))
            try await waitUntil { model.chat.messages.contains(where: { $0.id == "reply-gap" }) }
            XCTAssertEqual(fixture.chatReads, readsBeforeGap + 1, "sequence jump onto snapshot reconciles once, not twice")
            XCTAssertEqual(model.liveText, "")
            XCTAssertEqual(model.reasoning, "")

            // Retained tail replays historical reasoning, deltas, and even an earlier provider reset.
            AidenChatProgressLifecycleURLProtocol.pushEvent(AidenRevealStreamFixture.frame(4098, "reasoning_delta", #"{"text":"Replayed reasoning"}"#))
            AidenChatProgressLifecycleURLProtocol.pushEvent(AidenRevealStreamFixture.frame(4099, "text_delta", #"{"text":"Authoritative "}"#))
            AidenChatProgressLifecycleURLProtocol.pushEvent(AidenRevealStreamFixture.frame(
                4100, "snapshot", #"{"chatId":"chat-progress-lifecycle","turnId":"turn-reveal","reason":"reset","nextSequence":4101}"#
            ))
            AidenChatProgressLifecycleURLProtocol.pushEvent(AidenRevealStreamFixture.frame(4101, "text_delta", #"{"text":"Authoritative final answer"}"#))
            ticks.releaseAll()
            try await Task.sleep(for: .milliseconds(40))
            XCTAssertEqual(model.liveText, "", "replayed deltas during gap recovery never duplicate the settled message")
            XCTAssertEqual(model.reasoning, "")

            AidenChatProgressLifecycleURLProtocol.pushEvent(
                AidenRevealStreamFixture.frame(4102, "done", #"{"messageId":"reply-gap"}"#, terminal: true)
            )
            try await waitUntil { !model.isStreaming && !model.showsLiveResponse }
            XCTAssertEqual(model.liveText, "")
            XCTAssertEqual(model.chat.messages.map(\.id), ["reply-gap"])
        }
    }

    @MainActor
    func testTextBeforeAToolStartIsShownBeforeTheToolRow() async throws {
        defer { AidenChatProgressLifecycleURLProtocol.reset() }
        let ticks = AidenManualRevealTicks()
        let (model, _) = try await makeRevealModel(ticks: ticks)
        AidenChatProgressLifecycleURLProtocol.pushEvent(AidenRevealStreamFixture.frame(1, "text_delta", #"{"text":"Checking the bui"}"#))
        AidenChatProgressLifecycleURLProtocol.pushEvent(
            AidenRevealStreamFixture.frame(2, "tool_started", #"{"toolId":"tool-1","name":"bash"}"#)
        )
        try await waitUntil { !model.tools.isEmpty }
        XCTAssertEqual(model.liveText, "Checking the bui")
        XCTAssertEqual(model.tools.map(\.name), ["bash"])
    }

    @MainActor
    func testStopStillCancelsAnInMemoryRecoveredStream() async throws {
        let root = FileManager.default.temporaryDirectory.appending(path: "aiden-recovery-stop-\(UUID())")
        defer { try? FileManager.default.removeItem(at: root) }
        let cache = AidenChatCache(root: root)
        let model = try await makeProgressLifecycleModel(mode: .denied, cache: cache)
        let fixture = AidenStreamRecoveryFixture(chat: model.chat)
        AidenChatProgressLifecycleURLProtocol.setResponseOverride { fixture.response($0) }
        try await cache.saveActiveStream(
            .init(deviceId: "device-progress-lifecycle", streamId: "stream-recovery", turnId: "turn-recovery", lastSequence: 27),
            instanceId: "instance-progress-lifecycle", chatId: model.chat.id, chatWriteToken: cache.reserveChatWrite()
        )
        await model.load(observeProgress: false)
        for _ in 0..<100 {
            if !model.liveText.isEmpty { break }
            try await Task.sleep(for: .milliseconds(2))
        }
        XCTAssertTrue(model.isStreaming)
        await model.stop()
        XCTAssertEqual(fixture.cancelReads, 1)
        fixture.allowReconciliation = true
        for _ in 0..<200 {
            if await cache.loadActiveStream(instanceId: "instance-progress-lifecycle", chatId: model.chat.id) == nil { break }
            try await Task.sleep(for: .milliseconds(20))
        }
    }

    @MainActor
    func testReloadCannotRemovePendingOptimisticMessage() async throws {
        let root = FileManager.default.temporaryDirectory.appending(path: "aiden-send-reload-\(UUID())")
        defer { try? FileManager.default.removeItem(at: root) }
        let model = try await makeProgressLifecycleModel(mode: .denied, cache: AidenChatCache(root: root))
        let fixture = AidenStreamRecoveryFixture(chat: model.chat)
        AidenChatProgressLifecycleURLProtocol.setResponseOverride { fixture.response($0) }
        await model.load(observeProgress: false)
        let arrived = expectation(description: "turn POST pending")
        AidenChatProgressLifecycleURLProtocol.holdNextRequest(endingIn: "/turns") { arrived.fulfill() }
        defer { AidenChatProgressLifecycleURLProtocol.releaseHeldRequest() }
        model.draft = "Optimistic message"
        XCTAssertTrue(model.canSend)
        let send = Task { await model.send() }
        await fulfillment(of: [arrived], timeout: 5)
        await model.load(observeProgress: false)
        XCTAssertEqual(model.chat.messages.last?.text, "Optimistic message")
        XCTAssertTrue(model.chat.messages.last?.id.hasPrefix("local-") == true)
        AidenChatProgressLifecycleURLProtocol.releaseHeldRequest()
        await send.value
        XCTAssertTrue(model.chat.messages.isEmpty)
        XCTAssertEqual(model.draft, "Optimistic message")
    }

    @MainActor
    func testDraftRestorationPreservesTypingDuringDiskRead() async throws {
        try await assertDraftRestoration(edit: "New message", expected: "New message")
    }

    @MainActor
    func testDraftRestorationPreservesAnIntentionalClearDuringDiskRead() async throws {
        try await assertDraftRestoration(edit: "", expected: "")
    }

    @MainActor
    func testDraftRestorationStillLoadsAnUntouchedComposer() async throws {
        try await assertDraftRestoration(edit: nil, expected: "Previously saved draft")
    }

    @MainActor
    func testDraftRestorationDoesNotAddOldTextToAnUploadedAttachment() async throws {
        try await assertDraftRestoration(edit: nil, expected: "") { model in
            let failures = await model.upload(.text(name: "fixture.txt", mimeType: "text/plain", text: "fixture"))
            XCTAssertEqual(failures, 0)
            XCTAssertEqual(model.pendingAttachments.count, 1)
            return nil
        }
    }

    @MainActor
    func testDraftRestorationStillLoadsAfterAnEmptyUploadSelection() async throws {
        try await assertDraftRestoration(edit: nil, expected: "Previously saved draft") { model in
            let failures = await model.upload([])
            XCTAssertEqual(failures, 0)
            return nil
        }
    }

    @MainActor
    func testDraftRestorationDoesNotResumeAfterRemovingAnUploadedAttachment() async throws {
        try await assertDraftRestoration(edit: nil, expected: "") { model in
            let failures = await model.upload(.text(name: "fixture.txt", mimeType: "text/plain", text: "fixture"))
            XCTAssertEqual(failures, 0)
            await model.removeAttachment(try XCTUnwrap(model.pendingAttachments.first))
            XCTAssertTrue(model.pendingAttachments.isEmpty)
            return nil
        }
    }

    @MainActor
    func testDraftRestorationDoesNotAddOldTextWhileAnUploadIsPending() async throws {
        try await assertDraftRestoration(edit: nil, expected: "") { model in
            let requested = self.expectation(description: "Attachment upload reached the server")
            AidenChatProgressLifecycleURLProtocol.holdNextRequest(endingIn: "/attachments") { requested.fulfill() }
            let upload = Task {
                let failures = await model.upload(.text(name: "fixture.txt", mimeType: "text/plain", text: "fixture"))
                XCTAssertEqual(failures, 0)
            }
            await self.fulfillment(of: [requested], timeout: 5)
            XCTAssertTrue(model.isUploadingAttachment)
            XCTAssertTrue(model.pendingAttachments.isEmpty)
            return upload
        }
    }

    @MainActor
    func testDraftRestorationDoesNotResumeAfterAnAttachmentOnlySend() async throws {
        try await assertDraftRestoration(edit: nil, expected: "") { model in
            let failures = await model.upload(.text(name: "fixture.txt", mimeType: "text/plain", text: "fixture"))
            XCTAssertEqual(failures, 0)
            XCTAssertTrue(model.canSend)
            let send = Task { await model.send() }
            await Task.yield()
            XCTAssertEqual(AidenChatProgressLifecycleURLProtocol.turnRequestCount, 0,
                "The request waits for durable attempt storage while the draft actor is reading.")
            XCTAssertTrue(model.isStarting)
            XCTAssertTrue(model.draft.isEmpty)
            XCTAssertTrue(model.pendingAttachments.isEmpty)
            return send
        }
    }

    @MainActor
    func testAFailedUploadKeepsTheOtherAttachmentReadyToSend() async throws {
        let model = try await makeProgressLifecycleModel(mode: .denied)
        defer { AidenChatProgressLifecycleURLProtocol.reset() }
        await model.load(observeProgress: false)
        AidenChatProgressLifecycleURLProtocol.setResponseOverride { request in
            // Refuse only the first upload; the second takes the default route.
            guard request.httpMethod == "POST",
                  request.url?.path.hasSuffix("/attachments") == true,
                  AidenChatProgressLifecycleURLProtocol.uploadRequestCount == 1 else { return nil }
            return (413, "application/json", Data(#"{"error":{"code":"payload_too_large","message":"Too large.","requestId":"upload-too-large","retryable":false}}"#.utf8))
        }

        let failures = await model.upload([
            .text(name: "first.txt", mimeType: "text/plain", text: "first"),
            .text(name: "second.txt", mimeType: "text/plain", text: "second"),
        ])

        XCTAssertEqual(failures, 1)
        XCTAssertEqual(AidenChatProgressLifecycleURLProtocol.uploadRequestCount, 2)
        XCTAssertEqual(model.pendingAttachments.count, 1)
        XCTAssertFalse(model.isUploadingAttachment)
        let message = try XCTUnwrap(model.presentedError)
        XCTAssertTrue(message.contains("One attachment could not be uploaded"), message)
        XCTAssertTrue(model.canSend, "The attachment that did upload can still be sent")
        model.setAllowsMutations(false)
    }

    @MainActor
    func testOverlappingPurgeWaitsForAlreadyClaimedLifetimeCleanup() async throws {
        let root = FileManager.default.temporaryDirectory.appending(path: "aiden-overlapping-cleanup-\(UUID())")
        defer { try? FileManager.default.removeItem(at: root) }
        let gate = AidenChatWriteTestGate()
        let cache = AidenChatCache(root: root)
        let lifetime = cache.registerLifetime(instanceId: "instance", chatId: "chat")
        lifetime.onRemovalCleanup = { await gate.waitIfArmed() }
        await gate.arm()
        let removing = Task { await cache.removeChat(instanceId: "instance", chatId: "chat") }
        await waitForChatWrite(gate)
        let returned = expectation(description: "purge cannot return before claimed cleanup")
        returned.isInverted = true
        var cleanupIsHeld = true
        let purgeStarted = expectation(description: "overlapping purge started")
        let purging = Task {
            purgeStarted.fulfill()
            await cache.purge(instanceId: "instance")
            if cleanupIsHeld { returned.fulfill() }
        }
        await fulfillment(of: [purgeStarted], timeout: 2)
        await fulfillment(of: [returned], timeout: 0.1)
        cleanupIsHeld = false
        await gate.release()
        await removing.value
        await purging.value
        XCTAssertTrue(lifetime.isRemoved)
    }

    @MainActor
    func testRemovalCancelsHeldDraftWriteBeforeItCanRecreateDisk() async throws {
        let root = FileManager.default.temporaryDirectory.appending(path: "aiden-held-draft-\(UUID())")
        defer { try? FileManager.default.removeItem(at: root) }
        let gate = AidenChatWriteTestGate()
        let drafts = AidenChatDraftStore(root: root.appending(path: "drafts"), beforeWrite: { await gate.waitIfArmed() })
        let cache = AidenChatCache(root: root.appending(path: "cache"))
        let model = try await makeProgressLifecycleModel(mode: .denied, cache: cache, draftStore: drafts)
        let fixture = AidenStreamRecoveryFixture(chat: model.chat)
        AidenChatProgressLifecycleURLProtocol.setResponseOverride { fixture.response($0) }
        await model.load(observeProgress: false)
        await gate.arm()
        model.draft = "Must not survive removal"
        await waitForChatWrite(gate)
        let started = expectation(description: "capture scheduled draft owner")
        let completion = Task {
            started.fulfill()
            await model.waitForDraftPersistence()
        }
        await fulfillment(of: [started], timeout: 2)
        await cache.removeChat(instanceId: "instance-progress-lifecycle", chatId: model.chat.id)
        await gate.release()
        await completion.value
        let reopened = AidenChatDraftStore(root: root.appending(path: "drafts"))
        let session = await reopened.beginSession(instanceId: "instance-progress-lifecycle", chatId: model.chat.id)
        let persisted = await reopened.load(session: session)
        XCTAssertNil(persisted)
    }

    @MainActor
    func testRemovalRejectsCancellationIgnoringAttachmentPreparation() async throws {
        for fails in [false, true] {
            let root = FileManager.default.temporaryDirectory.appending(path: "aiden-removed-preparation-\(UUID())")
            defer { try? FileManager.default.removeItem(at: root) }
            let cache = AidenChatCache(root: root)
            let model = try await makeProgressLifecycleModel(mode: .denied, cache: cache)
            let preparation = AidenHeldAttachmentPreparation()
            defer { preparation.release() }
            let started = expectation(description: "preparation held")
            let task = try XCTUnwrap(model.prepareAttachments(.success(["selection"])) { _ in
                await preparation.wait { started.fulfill() }
                if fails { throw CocoaError(.fileReadUnknown) }
                return .text(name: "fixture.txt", mimeType: "text/plain", text: "fixture")
            })
            await fulfillment(of: [started], timeout: 2)
            await cache.removeChat(instanceId: "instance-progress-lifecycle", chatId: model.chat.id)
            preparation.release()
            await task.value
            XCTAssertFalse(model.isPreparingAttachments)
            XCTAssertFalse(model.isUploadingAttachment)
            XCTAssertTrue(model.pendingAttachments.isEmpty)
            XCTAssertNil(model.presentedError)
            XCTAssertNil(model.prepareAttachments(.success(["removed"])) { _ in
                XCTFail("Removed detail cannot restart preparation")
                return .text(name: "fixture.txt", mimeType: "text/plain", text: "fixture")
            })
        }
    }

    @MainActor
    func testStopDropsTheUploadInFlightButKeepsWhatAlreadyReachedTheMac() async throws {
        let model = try await makeProgressLifecycleModel(mode: .denied)
        defer { AidenChatProgressLifecycleURLProtocol.reset() }
        await model.load(observeProgress: false)
        let secondArrived = expectation(description: "the second upload reached the Mac")
        AidenChatProgressLifecycleURLProtocol.setResponseOverride { request in
            guard request.httpMethod == "POST", request.url?.path.hasSuffix("/attachments") == true else { return nil }
            let count = AidenChatProgressLifecycleURLProtocol.uploadRequestCount
            // The first upload is staged; the second waits on the Mac until Stop.
            if count == 2 {
                AidenChatProgressLifecycleURLProtocol.holdNextRequest(endingIn: "/attachments") { secondArrived.fulfill() }
            }
            return (201, "application/json", try! JSONSerialization.data(withJSONObject: [
                "id": "att_" + String(repeating: count == 1 ? "a" : "b", count: 43),
                "name": "file-\(count).txt", "mimeType": "text/plain", "kind": "text", "size": 1,
                "expiresAt": ISO8601DateFormatter().string(from: Date().addingTimeInterval(3_600)),
            ]))
        }
        defer { AidenChatProgressLifecycleURLProtocol.releaseHeldRequest() }

        let uploading = Task {
            await model.upload([
                .text(name: "file-1.txt", mimeType: "text/plain", text: "1"),
                .text(name: "file-2.txt", mimeType: "text/plain", text: "2"),
                .text(name: "file-3.txt", mimeType: "text/plain", text: "3"),
            ])
        }
        await fulfillment(of: [secondArrived], timeout: 5)
        XCTAssertEqual(model.uploadProgress?.title, "Sending 2 of 3")
        XCTAssertEqual(model.pendingAttachments.map(\.name), ["file-1.txt"])

        model.cancelUploads()
        _ = await uploading.value

        XCTAssertEqual(model.pendingAttachments.map(\.name), ["file-1.txt"], "what reached the Mac stays ready to send")
        XCTAssertNil(model.uploadProgress, "the bar goes away")
        XCTAssertFalse(model.isUploadingAttachment)
        XCTAssertNil(model.presentedError, "Stop is not a failure")
        XCTAssertEqual(AidenChatProgressLifecycleURLProtocol.uploadRequestCount, 2, "the third file never left the phone")
        XCTAssertEqual(AidenChatProgressLifecycleURLProtocol.attachmentDeleteCount, 0, "Stop doesn't take the staged file off the Mac")
        XCTAssertTrue(model.canSend, "the staged file can still be sent")
        model.setAllowsMutations(false)
    }

    @MainActor
    func testRemovalCancelsOwnedUploadAndRejectsHeldImageCompletion() async throws {
        try await assertRemovalJoinsUploadCleanup()
    }

    @MainActor
    func testPurgeJoinsUploadCleanup() async throws {
        try await assertRemovalJoinsUploadCleanup(purging: true)
    }

    @MainActor
    func testUploadCleanupRevocationDoesNotDeadlockRemoval() async throws {
        try await assertRemovalJoinsUploadCleanup(revokedCleanup: true)
    }

    /// The fixture's release ends a hold whose request has not arrived yet, as
    /// when a slow simulator delivers it after the test has moved on.
    func testAReleasedHoldLetsALateRequestThrough() async throws {
        let arrived = expectation(description: "the hold callback never runs after release")
        arrived.isInverted = true
        AidenChatProgressLifecycleURLProtocol.holdNextRequest(endingIn: "/late-release") { arrived.fulfill() }
        AidenChatProgressLifecycleURLProtocol.releaseHeldRequest()

        let configuration = URLSessionConfiguration.ephemeral
        configuration.protocolClasses = [AidenChatProgressLifecycleURLProtocol.self]
        configuration.httpAdditionalHeaders = [
            AidenChatProgressLifecycleURLProtocol.epochHeader: AidenChatProgressLifecycleURLProtocol.epoch,
        ]
        let session = URLSession(configuration: configuration)
        defer { session.invalidateAndCancel() }
        let answered = expectation(description: "the late request is answered without a second release")
        let task = session.dataTask(with: URL(string: "https://aiden.test/api/aiden/v1/late-release")!) { _, response, error in
            XCTAssertNil(error)
            XCTAssertEqual((response as? HTTPURLResponse)?.statusCode, 404)
            answered.fulfill()
        }
        task.resume()
        await fulfillment(of: [answered], timeout: 5)
        await fulfillment(of: [arrived], timeout: 0.1)
        XCTAssertTrue(AidenChatProgressLifecycleURLProtocol.heldRequestEpochs.isEmpty, "nothing was held")
    }

    @MainActor
    private func assertRemovalJoinsUploadCleanup(purging: Bool = false, revokedCleanup: Bool = false) async throws {
        let root = FileManager.default.temporaryDirectory.appending(path: "aiden-removed-upload-\(UUID())")
        defer { try? FileManager.default.removeItem(at: root) }
        let gate = AidenChatWriteTestGate()
        let cache = AidenChatCache(root: root, beforeAttachmentImageWrite: { await gate.waitIfArmed() })
        var coordinator: AidenRemoteCoordinator!
        let model = try await makeProgressLifecycleModel(mode: .denied, cache: cache, onCoordinator: { coordinator = $0 })
        let png = UIGraphicsImageRenderer(size: CGSize(width: 2, height: 2)).pngData { $0.fill(CGRect(x: 0, y: 0, width: 2, height: 2)) }
        AidenChatProgressLifecycleURLProtocol.setResponseOverride { request in
            if request.httpMethod == "DELETE" {
                if revokedCleanup {
                    return (401, "application/json", Data(#"{"error":{"code":"credential_revoked","message":"Pair again.","requestId":"revoked-cleanup","retryable":false}}"#.utf8))
                }
                return (204, "application/json", Data())
            }
            guard request.httpMethod == "POST" else { return nil }
            return (201, "application/json", try! JSONSerialization.data(withJSONObject: [
                "id": "att_" + String(repeating: "a", count: 43), "name": "fixture.png", "mimeType": "image/png", "kind": "image", "size": png.count,
                "expiresAt": ISO8601DateFormatter().string(from: Date().addingTimeInterval(3600)),
            ]))
        }
        await gate.arm()
        let uploading = Task { await model.upload([.image(name: "fixture.png", mimeType: "image/png", data: png), .text(name: "next.txt", mimeType: "text/plain", text: "next")]) }
        await waitForChatWrite(gate)
        let returned = expectation(description: "removal waits for remote cleanup")
        returned.isInverted = true
        var cleanupHeld = true
        let started = expectation(description: "removal started")
        let removing = Task {
            started.fulfill()
            if purging { await cache.purge(instanceId: "instance-progress-lifecycle") }
            else { await cache.removeChat(instanceId: "instance-progress-lifecycle", chatId: model.chat.id) }
            if cleanupHeld { returned.fulfill() }
        }
        await fulfillment(of: [started], timeout: 2)
        let deleteArrived = expectation(description: "remote DELETE held")
        AidenChatProgressLifecycleURLProtocol.holdNextRequest(endingIn: "/attachments/att_" + String(repeating: "a", count: 43)) { deleteArrived.fulfill() }
        defer { AidenChatProgressLifecycleURLProtocol.releaseHeldRequest() }
        await gate.release()
        await fulfillment(of: [deleteArrived], timeout: 2)
        await fulfillment(of: [returned], timeout: 0.1)
        cleanupHeld = false
        AidenChatProgressLifecycleURLProtocol.releaseHeldRequest()
        let finished = expectation(description: "upload and removal finish without self-await")
        let completion = Task { await removing.value; _ = await uploading.value; finished.fulfill() }
        await fulfillment(of: [finished], timeout: 3)
        await completion.value
        let failures = await uploading.value
        XCTAssertEqual(failures, 2)
        if revokedCleanup {
            // Whichever of upload or removal cleanup claims the revoked DELETE,
            // the installation purge must be finished when the upload returns;
            // the coordinator only reports needsPairing after that purge.
            XCTAssertEqual(coordinator.connectionState, .needsPairing)
        }
        XCTAssertEqual(AidenChatProgressLifecycleURLProtocol.uploadRequestCount, 1)
        XCTAssertEqual(AidenChatProgressLifecycleURLProtocol.attachmentDeleteCount, 1)
        XCTAssertTrue(model.pendingAttachments.isEmpty)
        XCTAssertFalse(model.isUploadingAttachment)
        XCTAssertNil(model.presentedError)
        let image = AidenMessageAttachment(id: "att_" + String(repeating: "a", count: 43), name: "fixture.png", mimeType: "image/png", kind: .image, size: png.count)
        let reopened = AidenChatCache(root: root)
        let persisted = await reopened.attachmentImage(instanceId: "instance-progress-lifecycle", deviceId: "device-progress-lifecycle", chatId: model.chat.id, attachment: image)
        XCTAssertNil(persisted)
    }

    @MainActor
    func testUploadPostRevocationCompletesPurgeWithoutSelfAwait() async throws {
        let root = FileManager.default.temporaryDirectory.appending(path: "aiden-upload-revocation-\(UUID())")
        defer { try? FileManager.default.removeItem(at: root) }
        let cache = AidenChatCache(root: root)
        let model = try await makeProgressLifecycleModel(mode: .denied, cache: cache)
        try await cache.saveChat(model.chat, instanceId: "instance-progress-lifecycle", writeToken: cache.reserveChatWrite())
        AidenChatProgressLifecycleURLProtocol.setResponseOverride { request in
            guard request.httpMethod == "POST" else { return nil }
            return (401, "application/json", Data(#"{"error":{"code":"credential_revoked","message":"Pair again.","requestId":"revoked-upload","retryable":false}}"#.utf8))
        }
        let finished = expectation(description: "revoked upload finishes purge")
        let task = Task {
            let failed = await model.upload([.text(name: "fixture.txt", mimeType: "text/plain", text: "fixture")])
            XCTAssertEqual(failed, 1)
            finished.fulfill()
        }
        await fulfillment(of: [finished], timeout: 3)
        await task.value
        let persisted = await AidenChatCache(root: root).loadChat(instanceId: "instance-progress-lifecycle", chatId: model.chat.id)
        XCTAssertNil(persisted)
        XCTAssertTrue(model.pendingAttachments.isEmpty)
        XCTAssertEqual(AidenChatProgressLifecycleURLProtocol.uploadRequestCount, 1)
    }

    @MainActor
    func testCompletedUploadsRemainOwnedThroughRemovalAndExplicitCleanup() async throws {
        for mode in ["remove", "purge", "explicit", "unpair", "consumed", "failed", "removal_wins", "invalid"] {
            let root = FileManager.default.temporaryDirectory.appending(path: "aiden-completed-upload-\(UUID())")
            defer { try? FileManager.default.removeItem(at: root) }
            let cache = AidenChatCache(root: root)
            var coordinator: AidenRemoteCoordinator!
            let model = try await makeProgressLifecycleModel(mode: .denied, cache: cache, onCoordinator: { coordinator = $0 })
            let fixture = AidenStreamRecoveryFixture(chat: model.chat)
            AidenChatProgressLifecycleURLProtocol.setResponseOverride { request in
                if request.httpMethod == "DELETE" { return (204, "application/json", Data()) }
                if request.url?.path.hasSuffix("/turns") == true {
                    if mode == "consumed" || mode == "removal_wins" {
                        return (202, "application/json", Data(#"{"turnId":"turn-recovery","streamId":"stream-recovery","status":"queued","message":{"id":"accepted-message","role":"user","text":"Hello","createdAt":"2026-09-22T00:00:00Z"}}"#.utf8))
                    }
                    return fixture.response(request)
                }
                guard request.httpMethod == "POST" else { return fixture.response(request) }
                return (201, "application/json", try! JSONSerialization.data(withJSONObject: [
                    "id": "att_" + String(repeating: "b", count: 43), "name": "fixture.txt", "mimeType": "text/plain", "kind": "text", "size": 7,
                    "expiresAt": ISO8601DateFormatter().string(from: Date().addingTimeInterval(mode == "invalid" ? -3600 : 3600)),
                ]))
            }
            let failed = await model.upload(.text(name: "fixture.txt", mimeType: "text/plain", text: "fixture"))
            if mode == "invalid" {
                XCTAssertEqual(failed, 1, mode)
                await cache.removeChat(instanceId: "instance-progress-lifecycle", chatId: model.chat.id)
                XCTAssertEqual(AidenChatProgressLifecycleURLProtocol.attachmentDeleteCount, 0, mode)
                continue
            }
            XCTAssertEqual(failed, 0, mode)
            XCTAssertFalse(model.isUploadingAttachment, mode)
            let reference = try XCTUnwrap(model.pendingAttachments.first, mode)
            if mode == "removal_wins" {
                await model.load(observeProgress: false)
                model.draft = "Hello"
                let turnArrived = expectation(description: "\(mode): turn receipt held")
                AidenChatProgressLifecycleURLProtocol.holdNextRequest(endingIn: "/turns") { turnArrived.fulfill() }
                let sending = Task { await model.send() }
                await fulfillment(of: [turnArrived], timeout: 2)
                let gate = AidenChatWriteTestGate()
                model.beforeRemovalAttachmentCleanup = { await gate.waitIfArmed() }
                await gate.arm()
                let removing = Task { await cache.removeChat(instanceId: "instance-progress-lifecycle", chatId: model.chat.id) }
                await waitForChatWrite(gate)
                AidenChatProgressLifecycleURLProtocol.releaseHeldRequest()
                await sending.value
                await gate.release()
                await removing.value
                XCTAssertEqual(AidenChatProgressLifecycleURLProtocol.attachmentDeleteCount, 1, mode)
                continue
            }
            if mode == "consumed" || mode == "failed" {
                await model.load(observeProgress: false)
                model.draft = "Hello"
                XCTAssertTrue(model.canSend, mode)
                await model.send()
                XCTAssertEqual(AidenChatProgressLifecycleURLProtocol.turnRequestCount, 1, mode)
            }
            if mode == "consumed" {
                await cache.removeChat(instanceId: "instance-progress-lifecycle", chatId: model.chat.id)
                XCTAssertEqual(AidenChatProgressLifecycleURLProtocol.attachmentDeleteCount, 0, mode)
                continue
            }
            let arrived = expectation(description: "\(mode): completed reference DELETE held")
            AidenChatProgressLifecycleURLProtocol.holdNextRequest(endingIn: "/attachments/" + reference.id) { arrived.fulfill() }
            defer { AidenChatProgressLifecycleURLProtocol.releaseHeldRequest() }
            var explicit: Task<Void, Never>?
            if mode == "explicit" {
                explicit = Task { await model.removeAttachment(reference) }
                await fulfillment(of: [arrived], timeout: 2)
            }
            let early = expectation(description: "\(mode): removal waits for completed upload cleanup")
            early.isInverted = true
            var held = true
            let removal = Task {
                if mode == "unpair" { await coordinator.removeInstallation("instance-progress-lifecycle") }
                else if mode == "purge" { await cache.purge(instanceId: "instance-progress-lifecycle") }
                else { await cache.removeChat(instanceId: "instance-progress-lifecycle", chatId: model.chat.id) }
                if held { early.fulfill() }
            }
            if mode != "explicit" { await fulfillment(of: [arrived], timeout: 2) }
            await fulfillment(of: [early], timeout: 0.1)
            held = false
            AidenChatProgressLifecycleURLProtocol.releaseHeldRequest()
            await removal.value
            await explicit?.value
            XCTAssertTrue(model.pendingAttachments.isEmpty, mode)
            XCTAssertEqual(AidenChatProgressLifecycleURLProtocol.uploadRequestCount, 1, mode)
            XCTAssertEqual(AidenChatProgressLifecycleURLProtocol.attachmentDeleteCount, 1, mode)
        }
    }

    @MainActor
    func testCallerCancellationDuringImageCacheWriteCleansAcceptedUploads() async throws {
        let root = FileManager.default.temporaryDirectory.appending(path: "aiden-removed-upload-\(UUID())")
        defer { try? FileManager.default.removeItem(at: root) }
        let gate = AidenChatWriteTestGate()
        let cache = AidenChatCache(root: root, beforeAttachmentImageWrite: { await gate.waitIfArmed() })
        let model = try await makeProgressLifecycleModel(mode: .denied, cache: cache)
        let png = UIGraphicsImageRenderer(size: CGSize(width: 2, height: 2)).pngData { $0.fill(CGRect(x: 0, y: 0, width: 2, height: 2)) }
        AidenChatProgressLifecycleURLProtocol.setResponseOverride { request in
            guard request.httpMethod == "POST" else { return nil }
            return (201, "application/json", try! JSONSerialization.data(withJSONObject: [
                "id": "att_" + String(repeating: "a", count: 43), "name": "fixture.png", "mimeType": "image/png", "kind": "image", "size": png.count,
                "expiresAt": ISO8601DateFormatter().string(from: Date().addingTimeInterval(3600)),
            ]))
        }
        await gate.arm()
        let uploading = Task { await model.upload([.image(name: "fixture.png", mimeType: "image/png", data: png), .text(name: "next.txt", mimeType: "text/plain", text: "next")]) }
        await waitForChatWrite(gate)
        uploading.cancel()
        await gate.release()
        let failures = await uploading.value
        XCTAssertEqual(failures, 2)
        XCTAssertEqual(AidenChatProgressLifecycleURLProtocol.uploadRequestCount, 1)
        XCTAssertEqual(AidenChatProgressLifecycleURLProtocol.attachmentDeleteCount, 1)
        XCTAssertTrue(model.pendingAttachments.isEmpty)
        XCTAssertFalse(model.isUploadingAttachment)
        XCTAssertNil(model.presentedError)
        let image = AidenMessageAttachment(id: "att_" + String(repeating: "a", count: 43), name: "fixture.png", mimeType: "image/png", kind: .image, size: png.count)
        let reopened = AidenChatCache(root: root)
        let persisted = await reopened.attachmentImage(instanceId: "instance-progress-lifecycle", deviceId: "device-progress-lifecycle", chatId: model.chat.id, attachment: image)
        XCTAssertNil(persisted)
    }

    @MainActor
    func testRemovedDetailDoesNotReturnHeldSpeechText() async throws {
        let root = FileManager.default.temporaryDirectory.appending(path: "aiden-removed-speech-\(UUID())")
        defer { try? FileManager.default.removeItem(at: root) }
        let cache = AidenChatCache(root: root)
        let model = try await makeProgressLifecycleModel(mode: .denied, cache: cache)
        AidenChatProgressLifecycleURLProtocol.setResponseOverride { request in
            if request.url?.path.hasSuffix("/speech") == true {
                return (200, "application/json", Data(#"{"engine":{"ready":true,"error":null},"selectedModelId":"parakeet-v3","models":[{"id":"parakeet-v3","name":"Parakeet","description":"Local speech","sizeLabel":"620 MB","quant":"int8","languagesLabel":"25 languages","accuracy":0.8,"speed":0.85,"recommended":true,"installed":true}],"input":{"encoding":"pcm_s16le","sampleRate":16000,"channels":1,"maximumSeconds":60,"partialResults":false}}"#.utf8))
            }
            return (200, "application/json", Data(#"{"text":"late text","modelId":"parakeet-v3","durationSeconds":1}"#.utf8))
        }
        let arrived = expectation(description: "speech result held")
        AidenChatProgressLifecycleURLProtocol.holdNextRequest(endingIn: "/transcriptions") { arrived.fulfill() }
        defer { AidenChatProgressLifecycleURLProtocol.releaseHeldRequest() }
        let speech = Task { try await model.transcribeMacSpeech(Data([0, 0])) }
        await fulfillment(of: [arrived], timeout: 2)
        await cache.removeChat(instanceId: "instance-progress-lifecycle", chatId: model.chat.id)
        AidenChatProgressLifecycleURLProtocol.releaseHeldRequest()
        do { _ = try await speech.value; XCTFail("Removed detail must discard speech text") }
        catch { XCTAssertTrue(error is CancellationError) }
        XCTAssertTrue(model.draft.isEmpty)
    }

    @MainActor
    func testFileSelectionOwnsDraftBeforeDeferredPreparationOrUpload() async throws {
        let file = FileManager.default.temporaryDirectory.appending(path: "selected-\(UUID()).txt")
        try Data("fixture".utf8).write(to: file)
        defer { try? FileManager.default.removeItem(at: file) }
        let preparation = AidenHeldAttachmentPreparation()
        defer { preparation.release() }
        let started = expectation(description: "Selected file preparation is suspended")
        try await assertDraftRestoration(edit: nil, expected: "", afterRestore: { model in
            XCTAssertTrue(model.isPreparingAttachments)
            XCTAssertFalse(model.isUploadingAttachment)
            preparation.release()
        }) { model in
            // This is the exact synchronous entry point used by both picker
            // callbacks, with real file conversion held before its first await.
            let task = try XCTUnwrap(model.prepareAttachments(.success([file])) { url in
                await preparation.wait { started.fulfill() }
                return try await AidenAttachmentPreparation.fileUploadAsync(url: url)
            })
            XCTAssertTrue(model.isPreparingAttachments, "Selection must claim ownership before its task starts")
            await self.fulfillment(of: [started], timeout: 5)
            XCTAssertTrue(model.pendingAttachments.isEmpty)
            return Task {
                await task.value
                XCTAssertFalse(model.isPreparingAttachments)
                XCTAssertEqual(model.pendingAttachments.count, 1)
            }
        }
    }

    @MainActor
    func testSelectedAttachmentPreparationBlocksTextSendUntilItFinishes() async throws {
        let preparation = AidenHeldAttachmentPreparation()
        defer { preparation.release() }
        let started = expectation(description: "Preparation blocks Send")
        try await assertDraftRestoration(edit: "New message", expected: "New message", afterRestore: { _ in
            preparation.release()
        }) { model in
            XCTAssertTrue(model.canSend)
            let task = try XCTUnwrap(model.prepareAttachments(.success(["synthetic selection"])) { _ in
                await preparation.wait { started.fulfill() }
                return .text(name: "fixture.txt", mimeType: "text/plain", text: "fixture")
            })
            await self.fulfillment(of: [started], timeout: 5)
            XCTAssertFalse(model.canSend)
            await model.send()
            XCTAssertEqual(AidenChatProgressLifecycleURLProtocol.turnRequestCount, 0)
            return Task {
                await task.value
                XCTAssertTrue(model.canSend)
            }
        }
    }

    @MainActor
    func testEmptyAndCancelledPickerSelectionsLeaveDraftRestorationUntouched() async throws {
        for selection in [Result<[URL], Error>.success([]), .failure(CancellationError()), .failure(CocoaError(.userCancelled))] {
            try await assertDraftRestoration(edit: nil, expected: "Previously saved draft") { model in
                let task = model.prepareAttachments(selection) { _ in
                    XCTFail("An empty or cancelled picker must not prepare a file")
                    return .text(name: "fixture.txt", mimeType: "text/plain", text: "fixture")
                }
                XCTAssertNil(task)
                XCTAssertFalse(model.isPreparingAttachments)
                XCTAssertNil(model.presentedError)
                return nil
            }
        }
    }

    @MainActor
    func testCancelledPreparationCannotClearTheNextSelectionsSendBlocker() async throws {
        let oldPreparation = AidenHeldAttachmentPreparation()
        let newPreparation = AidenHeldAttachmentPreparation()
        defer { oldPreparation.release(); newPreparation.release() }
        let oldStarted = expectation(description: "Old selection is preparing")
        let newStarted = expectation(description: "New selection is preparing")
        try await assertDraftRestoration(edit: "New message", expected: "New message", afterRestore: { _ in
            newPreparation.release()
        }) { model in
            let oldTask = try XCTUnwrap(model.prepareAttachments(.success(["old selection"])) { _ in
                await oldPreparation.wait { oldStarted.fulfill() }
                return .text(name: "old.txt", mimeType: "text/plain", text: "old")
            })
            await self.fulfillment(of: [oldStarted], timeout: 5)
            model.cancelAttachmentPreparation()
            XCTAssertTrue(model.canSend)
            let newTask = try XCTUnwrap(model.prepareAttachments(.success(["new selection"])) { _ in
                await newPreparation.wait { newStarted.fulfill() }
                return .text(name: "fixture.txt", mimeType: "text/plain", text: "fixture")
            })
            await self.fulfillment(of: [newStarted], timeout: 5)
            oldPreparation.release()
            await oldTask.value
            XCTAssertTrue(model.isPreparingAttachments)
            XCTAssertFalse(model.canSend)
            XCTAssertTrue(model.pendingAttachments.isEmpty, "Cancelled conversion must not upload")
            return Task {
                await newTask.value
                XCTAssertFalse(model.isPreparingAttachments)
                XCTAssertTrue(model.canSend)
            }
        }
    }

    /// The question card's arrival, on the real chat composer: the composer goes
    /// and the conversion it started finishes.
    @MainActor
    func testPreparationSurvivesTheChatComposerGivingWayToAQuestionCard() async throws {
        let preparation = AidenHeldAttachmentPreparation()
        defer { preparation.release() }
        let started = expectation(description: "Preparation is running when the composer goes")
        try await assertDraftRestoration(edit: "New message", expected: "New message", afterRestore: { _ in
            preparation.release()
        }) { model in
            let swap = AidenChatComposerSwap()
            let host = UIHostingController(rootView: AidenChatComposerSwapHost(
                model: model,
                session: AidenComposerSession(draftOwner: model, attachmentOwner: model),
                swap: swap
            ))
            try await self.waitUntil({ !UIApplication.shared.connectedScenes.isEmpty })
            let scene = try XCTUnwrap(UIApplication.shared.connectedScenes.compactMap { $0 as? UIWindowScene }.first)
            let window = UIWindow(windowScene: scene)
            window.frame = CGRect(x: 0, y: 0, width: 390, height: 800)
            window.rootViewController = host
            window.makeKeyAndVisible()
            defer { window.isHidden = true; window.rootViewController = nil }
            try await self.waitUntil({ swap.appearances == 1 })

            let task = try XCTUnwrap(model.prepareAttachments(.success(["synthetic selection"])) { _ in
                await preparation.wait { started.fulfill() }
                return .text(name: "fixture.txt", mimeType: "text/plain", text: "fixture")
            })
            await self.fulfillment(of: [started], timeout: 30)

            swap.showsComposer = false
            try await self.waitUntil({ swap.disappearances == 1 })
            try await Task.sleep(for: .milliseconds(200))

            XCTAssertTrue(model.isPreparingAttachments, "The composer leaving must not cancel preparation")
            return Task {
                await task.value
                XCTAssertFalse(model.isPreparingAttachments)
                XCTAssertEqual(model.pendingAttachments.count, 1)
            }
        }
    }

    /// The model's draft stays the one saved: a restored draft shows through the
    /// session, and typed and dictated words reach the store through the model.
    @MainActor
    func testTheComposerSessionReadsAndFeedsTheSavedDraft() async throws {
        let root = FileManager.default.temporaryDirectory.appending(path: "session-draft-\(UUID().uuidString)")
        let draftStore = AidenChatDraftStore(root: root.appending(path: "drafts"))
        defer {
            try? FileManager.default.removeItem(at: root)
            AidenChatProgressLifecycleURLProtocol.reset()
        }
        let storeSession = await draftStore.beginSession(
            instanceId: "instance-progress-lifecycle", chatId: "chat-progress-lifecycle"
        )
        let saved = try await draftStore.save("Previously saved draft", session: storeSession)
        XCTAssertTrue(saved)
        let model = try await makeProgressLifecycleModel(
            mode: .denied,
            cache: AidenChatCache(root: root.appending(path: "chats")),
            draftStore: draftStore
        )
        let voice = AidenComposerFakeVoice()
        let session = AidenComposerSession(draftOwner: model, attachmentOwner: model, voice: voice)

        await model.load(observeProgress: false)
        XCTAssertEqual(session.text, "Previously saved draft")

        session.text = "Typed"
        XCTAssertEqual(model.draft, "Typed")
        await session.toggleVoice()
        voice.speak("Typed and spoken")
        XCTAssertEqual(model.draft, "Typed and spoken")

        await model.waitForDraftPersistence()
        let readBack = await draftStore.beginSession(
            instanceId: "instance-progress-lifecycle", chatId: "chat-progress-lifecycle"
        )
        let stored = await draftStore.load(session: readBack)
        XCTAssertEqual(stored, "Typed and spoken")
        model.setAllowsMutations(false)
    }

    @MainActor
    private func assertDraftRestoration(
        edit: String?,
        expected: String,
        afterRestore: @MainActor (AidenChatViewModel) -> Void = { _ in },
        whileReading: @MainActor (AidenChatViewModel) async throws -> Task<Void, Never>? = { _ in nil }
    ) async throws {
        let root = FileManager.default.temporaryDirectory.appending(path: "draft-load-\(UUID().uuidString)")
        let fileManager = AidenHeldDraftReadFileManager()
        let draftStore = AidenChatDraftStore(root: root.appending(path: "drafts"), fileManager: fileManager)
        defer {
            fileManager.releaseRead()
            try? FileManager.default.removeItem(at: root)
            AidenChatProgressLifecycleURLProtocol.reset()
        }
        let session = await draftStore.beginSession(
            instanceId: "instance-progress-lifecycle", chatId: "chat-progress-lifecycle"
        )
        let saved = try await draftStore.save("Previously saved draft", session: session)
        XCTAssertTrue(saved)
        let model = try await makeProgressLifecycleModel(
            mode: .denied,
            cache: AidenChatCache(root: root.appending(path: "chats")),
            draftStore: draftStore
        )
        let readStarted = expectation(description: "Draft read is waiting on disk")
        fileManager.holdNextRead { readStarted.fulfill() }
        let load = Task { await model.load(observeProgress: false) }
        await fulfillment(of: [readStarted], timeout: 5)
        if let edit {
            model.draft = "Typing while restoration is pending"
            model.draft = edit
        }
        let pendingAction = try await whileReading(model)
        fileManager.releaseRead()
        await load.value
        XCTAssertFalse(fileManager.didTimeOut, "The held read must be released by the test")
        XCTAssertEqual(model.draft, expected)
        afterRestore(model)
        AidenChatProgressLifecycleURLProtocol.releaseHeldRequest()
        await pendingAction?.value
        XCTAssertEqual(model.draft, expected, "Completing the attachment action must not revive the old draft")
        // Cancel the debounce before removing this test's temporary directory.
        model.setAllowsMutations(false)
    }

    /// Waits for the stream loop and the reconcile that follows it, so a
    /// test's own reconcile is not superseded by the stream's.
    @MainActor
    private func waitForStreamWorkToEnd(
        _ chat: AidenChatViewModel,
        file: StaticString = #filePath,
        line: UInt = #line
    ) async throws {
        var ended = false
        Task { @MainActor in
            await chat.waitForStreamWork()
            ended = true
        }
        try await waitUntil({ ended }, file: file, line: line)
    }

    /// Like `waitForCondition`: the ceiling is wall-clock time, not a count of
    /// main-actor turns, and only bounds a real failure.
    @MainActor
    private func waitUntil(
        _ condition: @MainActor () -> Bool,
        file: StaticString = #filePath,
        line: UInt = #line
    ) async throws {
        let deadline = ContinuousClock.now + .seconds(30)
        while !condition() {
            guard ContinuousClock.now < deadline else {
                return XCTFail("Timed out waiting for condition.", file: file, line: line)
            }
            try await Task.sleep(for: .milliseconds(10))
        }
    }

    /// Resumes when the stub counts the request, however long a loaded
    /// simulator takes to issue it; the ceiling only bounds a real failure.
    @MainActor
    private func waitForRequests(
        _ counter: AidenChatProgressLifecycleURLProtocol.Counter,
        reach expected: Int
    ) async {
        let reached = expectation(description: "\(counter) request \(expected)")
        AidenChatProgressLifecycleURLProtocol.whenRequests(counter, reach: expected) { reached.fulfill() }
        await fulfillment(of: [reached], timeout: 30)
    }

    @MainActor
    private func waitForProgressRequestCount(_ expected: Int) async {
        await waitForRequests(.progress, reach: expected)
    }

    @MainActor
    private func waitForAgentRequestCount(_ expected: Int) async {
        await waitForRequests(.agents, reach: expected)
    }

    func testTranscriptAndTaskListsOpenAtTheLatestContent() {
        XCTAssertEqual(AidenChatScrollPolicy.initialTranscriptAnchor, .bottom)
        XCTAssertEqual(
            AidenChatScrollPolicy.sizeChangeAnchor(shouldFollowLatest: true),
            .bottom
        )
        XCTAssertNil(AidenChatScrollPolicy.sizeChangeAnchor(shouldFollowLatest: false))
        XCTAssertEqual(AidenChatScrollPolicy.transcriptBottomAnchorID, "chat-bottom")
        XCTAssertFalse(
            AidenChatScrollPolicy.shouldTreatAsScrolledAway(
                wasScrolledAway: false,
                isAwayFromLatest: true,
                contentGrew: true
            )
        )
        XCTAssertTrue(
            AidenChatScrollPolicy.shouldTreatAsScrolledAway(
                wasScrolledAway: false,
                isAwayFromLatest: true,
                contentGrew: false
            )
        )
        XCTAssertTrue(AidenChatScrollPolicy.shouldPinTaskListAfterGrowth(wasFollowingLatest: true))
        XCTAssertFalse(AidenChatScrollPolicy.shouldPinTaskListAfterGrowth(wasFollowingLatest: false))
        struct Row: Identifiable { let id: Int }
        XCTAssertEqual(AidenChatScrollPolicy.taskListAnchorID([Row(id: 1), Row(id: 7)]), 7)
        XCTAssertNil(AidenChatScrollPolicy.taskListAnchorID([Row]()))
    }

    func testJumpToLatestThresholdOnlyAppearsWhenTranscriptIsMeaningfullyAboveBottom() {
        XCTAssertFalse(
            aidenChatIsScrolledAwayFromLatest(
                contentOffsetY: 0,
                containerHeight: 700,
                contentHeight: 650,
                bottomInset: 0
            )
        )
        XCTAssertFalse(
            aidenChatIsScrolledAwayFromLatest(
                contentOffsetY: 220,
                containerHeight: 700,
                contentHeight: 980,
                bottomInset: 0
            )
        )
        XCTAssertTrue(
            aidenChatIsScrolledAwayFromLatest(
                contentOffsetY: 100,
                containerHeight: 700,
                contentHeight: 980,
                bottomInset: 0
            )
        )
        XCTAssertTrue(
            aidenChatIsScrolledAwayFromLatest(
                contentOffsetY: 180,
                containerHeight: 700,
                contentHeight: 980,
                bottomInset: 24
            )
        )
    }

    func testBotBubbleIsRoundedWithoutATail() {
        let rect = CGRect(x: 0, y: 0, width: 100, height: 50)
        let bubble = AidenBotMessageBubbleShape().path(in: rect)

        XCTAssertEqual(bubble.boundingRect, rect)
        XCTAssertTrue(bubble.contains(CGPoint(x: 50, y: 25)))
        XCTAssertFalse(bubble.contains(CGPoint(x: 1, y: 1)))
        XCTAssertFalse(bubble.contains(CGPoint(x: 99, y: 49)))
    }

    func testBotMessageGroupingOnlyJoinsNearbyMessagesFromTheSameSpeaker() {
        let start = Date(timeIntervalSince1970: 1_000)
        let first = AidenChatMessage(
            id: "first",
            role: .assistant,
            text: "First",
            createdAt: start
        )
        let nearby = AidenChatMessage(
            id: "nearby",
            role: .assistant,
            text: "Second",
            createdAt: start.addingTimeInterval(30)
        )
        let later = AidenChatMessage(
            id: "later",
            role: .assistant,
            text: "Later",
            createdAt: start.addingTimeInterval(61)
        )
        let reply = AidenChatMessage(
            id: "reply",
            role: .user,
            text: "Reply",
            createdAt: start.addingTimeInterval(15)
        )

        XCTAssertTrue(aidenMessagesJoin(first, nearby))
        XCTAssertFalse(aidenMessagesJoin(first, later))
        XCTAssertFalse(aidenMessagesJoin(first, reply))
        XCTAssertFalse(aidenMessagesJoin(nil, nearby))
    }

    func testFailedSendRestoresSubmittedTextWithoutClobberingTheNextDraft() {
        XCTAssertEqual(AidenDraftSendReconciliation.failedDraft(submitted: "First message", current: "First message\n\nNext message"), "First message\n\nNext message")
        XCTAssertEqual(AidenDraftSendReconciliation.failedDraft(submitted: "First message", current: "First message"), "First message")
        XCTAssertEqual(
            AidenDraftSendReconciliation.failedDraft(submitted: "First message", current: ""),
            "First message"
        )
        XCTAssertEqual(
            AidenDraftSendReconciliation.failedDraft(
                submitted: "First message",
                current: "Next message"
            ),
            "First message\n\nNext message"
        )
    }

    @MainActor
    func testLiveChatMutationAuthorizationCanBeRevokedAndRestored() throws {
        let decoder = JSONDecoder()
        decoder.dateDecodingStrategy = .iso8601
        let chat = try decoder.decode(
            AidenChat.self,
            from: Data(
                #"{"id":"chat-bot","workspaceId":"managed-home","botId":"bot-1","title":"Bot","messages":[],"createdAt":"2026-08-23T12:00:00Z","updatedAt":"2026-08-23T12:00:01Z","revision":"rev-1"}"#.utf8
            )
        )
        let model = AidenChatViewModel(
            coordinator: AidenRemoteCoordinator(),
            chat: chat,
            owner: .noMachine,
            allowsMutations: true
        )

        XCTAssertFalse(model.isReadOnlyPresentation)
        model.setAllowsMutations(false)
        XCTAssertTrue(model.isReadOnlyPresentation)
        model.setAllowsMutations(true)
        XCTAssertFalse(model.isReadOnlyPresentation)
    }

    func testRemoteChatDecodesOptionalBotIdentityAndWorkspaceProjectionStaysDisjoint() throws {
        let decoder = JSONDecoder()
        decoder.dateDecodingStrategy = .iso8601
        let chats = try decoder.decode(
            [AidenChat].self,
            from: Data(
                """
                [{"id":"chat-workspace","workspaceId":"workspace-1","title":"Workspace",
                "messages":[],"createdAt":"2026-08-20T12:00:00Z",
                "updatedAt":"2026-08-20T12:00:01Z","revision":"rev-workspace"},
                {"id":"chat-bot","workspaceId":"managed-bot-home","botId":"bot-1",
                "title":"Bot","messages":[],"createdAt":"2026-08-20T12:00:00Z",
                "updatedAt":"2026-08-20T12:00:01Z","revision":"rev-bot",
                "futurePresentation":{"safe":true}}]
                """.utf8
            )
        )

        XCTAssertNil(chats[0].botId)
        XCTAssertEqual(chats[1].botId, "bot-1")
        XCTAssertFalse(chats[0].isBotChat)
        XCTAssertTrue(chats[1].isBotChat)
        XCTAssertEqual(
            AidenChat.regularWorkspaceChats(from: chats).map(\.id),
            ["chat-workspace"]
        )
    }

    func testRemoteChatRejectsMalformedPresentBotIdentity() throws {
        let decoder = JSONDecoder()
        decoder.dateDecodingStrategy = .iso8601
        for botMember in ["\"botId\":null", "\"botId\":\"\""] {
            let data = Data(
                """
                {"id":"chat-1","workspaceId":"workspace-1",\(botMember),"title":"Bot",
                "messages":[],"createdAt":"2026-08-20T12:00:00Z",
                "updatedAt":"2026-08-20T12:00:01Z","revision":"rev-1"}
                """.utf8
            )
            XCTAssertThrowsError(try decoder.decode(AidenChat.self, from: data))
        }

        let oversizedBotID = String(
            repeating: "b",
            count: AidenRemoteProtocol.maxBotIdentifierLength + 1
        )
        let oversized = Data(
            """
            {"id":"chat-1","workspaceId":"workspace-1","botId":"\(oversizedBotID)",
            "title":"Bot","messages":[],"createdAt":"2026-08-20T12:00:00Z",
            "updatedAt":"2026-08-20T12:00:01Z","revision":"rev-1"}
            """.utf8
        )
        XCTAssertThrowsError(try decoder.decode(AidenChat.self, from: oversized))
    }

    func testRemoteChatDecodesPendingBackgroundTitleAndUsesABoundedRetryWindow() throws {
        let decoder = JSONDecoder()
        decoder.dateDecodingStrategy = .iso8601
        let chat = try decoder.decode(
            AidenChat.self,
            from: Data(
                #"{"id":"chat-1","workspaceId":"workspace-1","title":"Tell me about this repo","messages":[],"createdAt":"2026-08-20T12:00:00Z","updatedAt":"2026-08-20T12:00:01Z","revision":"rev_1","titlePending":true}"#.utf8
            )
        )

        XCTAssertTrue(chat.isTitlePending)
        XCTAssertFalse(AidenChatTitleReconciliation.retryMilliseconds.isEmpty)
        XCTAssertLessThanOrEqual(
            AidenChatTitleReconciliation.retryMilliseconds.reduce(0, +),
            15_000
        )
    }

    func testRemoteChatDecodesAssistantImageAttachmentsForTheSharedGallery() throws {
        let decoder = JSONDecoder()
        decoder.dateDecodingStrategy = .iso8601
        let chat = try decoder.decode(
            AidenChat.self,
            from: Data(
                #"{"id":"chat-1","workspaceId":"workspace-1","title":"Image","messages":[{"id":"message-1","role":"assistant","text":"Here it is.","createdAt":"2026-08-20T12:00:00Z","attachments":[{"id":"attachment-1","name":"Result.png","mimeType":"image/png","kind":"image","size":70}]}],"createdAt":"2026-08-20T12:00:00Z","updatedAt":"2026-08-20T12:00:01Z","revision":"rev_1"}"#.utf8
            )
        )

        XCTAssertEqual(chat.messages.first?.role, .assistant)
        XCTAssertEqual(chat.messages.first?.attachments?.first?.name, "Result.png")
        XCTAssertEqual(AidenMessageMediaEdge.forRole(chat.messages.first?.role ?? .user), .leading)
    }

    func testRemoteChatDecodesHtmlArtifactsWithoutRenderingThem() throws {
        let decoder = JSONDecoder()
        decoder.dateDecodingStrategy = .iso8601
        let chat = try decoder.decode(
            AidenChat.self,
            from: Data(
                #"{"id":"chat-1","workspaceId":"workspace-1","title":"Viz","messages":[{"id":"message-1","role":"assistant","text":"Chart.","createdAt":"2026-08-20T12:00:00Z","htmlArtifacts":[{"id":"html-1","title":"Dependencies"}]}],"createdAt":"2026-08-20T12:00:00Z","updatedAt":"2026-08-20T12:00:01Z","revision":"rev_1"}"#.utf8
            )
        )

        XCTAssertEqual(chat.messages.first?.htmlArtifacts?.first?.id, "html-1")
        XCTAssertEqual(chat.messages.first?.htmlArtifacts?.first?.title, "Dependencies")
        XCTAssertTrue(chat.messages.first?.htmlArtifacts?.first?.isWireSafe ?? false)
    }

    // MARK: Inline visuals (contract revision 28)

    private static let visualFixtureMessageID = "message_fixture_assistant_01"

    private func visualFixtureRoot() throws -> [String: Any] {
        let url = try XCTUnwrap(Bundle(for: Self.self).url(forResource: "contract", withExtension: "json"))
        return try XCTUnwrap(JSONSerialization.jsonObject(with: Data(contentsOf: url)) as? [String: Any])
    }

    /// The shared fixture chat, after `mutate` edits the visual-bearing message's JSON.
    private func visualFixtureChat(
        mutate: (inout [String: Any]) -> Void = { _ in }
    ) throws -> AidenChat {
        var chat = try XCTUnwrap(try visualFixtureRoot()["chat"] as? [String: Any])
        var messages = try XCTUnwrap(chat["messages"] as? [[String: Any]])
        let index = try XCTUnwrap(messages.firstIndex { $0["id"] as? String == Self.visualFixtureMessageID })
        mutate(&messages[index])
        chat["messages"] = messages
        return try AidenRemoteJSONDecoder.decode(
            AidenChat.self,
            from: JSONSerialization.data(withJSONObject: chat, options: [.sortedKeys])
        )
    }

    private func visualFixtureMessage(
        mutate: (inout [String: Any]) -> Void = { _ in }
    ) throws -> AidenChatMessage {
        try XCTUnwrap(try visualFixtureChat(mutate: mutate).messages.first { $0.id == Self.visualFixtureMessageID })
    }

    func testSharedFixtureChatAndMessagesWindowDecodeInlineVisuals() throws {
        struct Fixture: Decodable {
            let chat: AidenChat
            let messagesWindow: AidenChatMessagesWindow
        }
        let url = try XCTUnwrap(Bundle(for: Self.self).url(forResource: "contract", withExtension: "json"))
        let fixture = try AidenRemoteJSONDecoder.decode(Fixture.self, from: Data(contentsOf: url))
        let chatMessage = try XCTUnwrap(fixture.chat.messages.first { $0.id == Self.visualFixtureMessageID })
        let windowMessage = try XCTUnwrap(fixture.messagesWindow.messages.first { $0.id == Self.visualFixtureMessageID })

        for message in [chatMessage, windowMessage] {
            let visuals = try XCTUnwrap(message.visuals)
            XCTAssertEqual(visuals.map(\.id), ["artifact_fixture_01", "ui_fixture_01"])
            XCTAssertEqual(visuals.map(\.kind), [.html, .ui])
            XCTAssertEqual(visuals.map(\.toolCallId), ["call-1", "call-2"])
            XCTAssertEqual(visuals[0].layout, .wide)
            XCTAssertNil(visuals[1].layout)
            XCTAssertNil(visuals[0].fallbackText)
            XCTAssertEqual(visuals[1].fallbackText, "Plan options\nSolo: $12.00\nTeam: $60.00")
            // Every named snapshot resolves to a displayable image on the same message.
            for visual in visuals {
                let snapshot = try XCTUnwrap(AidenChatVisualPresentation.snapshotAttachment(for: visual, in: message))
                XCTAssertEqual(snapshot.id, visual.snapshotAttachmentId)
                XCTAssertEqual(snapshot.kind, .image)
            }
            XCTAssertTrue(message.isWireSafe)
            // The offline transcript cache keeps the visuals.
            XCTAssertEqual(try JSONDecoder().decode(AidenChatMessage.self, from: JSONEncoder().encode(message)), message)
        }
        // A client that ignores visuals still sees the snapshots as ordinary images.
        XCTAssertEqual(chatMessage.attachments?.map(\.kind), [.image, .image])
        XCTAssertEqual(chatMessage.htmlArtifacts?.map(\.id), ["artifact_fixture_01"])
    }

    func testChronologicalRowsPlaceEachVisualAfterTheToolStepThatDrewIt() throws {
        let message = try visualFixtureMessage()
        let rows = try XCTUnwrap(AidenChronologicalProjection.rows(
            text: message.text,
            reasoning: message.reasoning ?? "",
            timeline: message.timeline,
            visuals: message.visuals ?? []
        ))
        func describe(_ row: AidenChronologicalRow) -> String {
            switch row.kind {
            case .text: return "text:\(row.text)"
            case .reasoning: return "reasoning"
            case .tool: return "tool:" + row.steps.compactMap(\.toolCallId).joined(separator: ",")
            case .questionnaire: return "questionnaire"
            case .extraction: return "extraction"
            case .recording: return "recording"
            case .visual(let visual): return "visual:\(visual.id)"
            case .images(let images): return "images:" + images.map(\.id).joined(separator: ",")
            case .imageSlot(let call): return "slot:\(call)"
            }
        }
        XCTAssertEqual(rows.map(describe), [
            "tool:call-1", "visual:artifact_fixture_01",
            "tool:call-2", "visual:ui_fixture_01",
            "text:Starting the review.",
        ])
        XCTAssertEqual(Set(rows.map(\.id)).count, rows.count, "Row identities must stay unique for ForEach.")

        // A visual whose tool call is missing from the timeline (an interrupted
        // run) trails the reply instead of being dropped; visuals between text
        // segments follow their own step.
        let timeline = try JSONDecoder().decode(AidenGenerationTimeline.self, from: Data(
            #"{"version":3,"generationId":"g","status":"completed","startedAt":1000,"finishedAt":2000,"steps":[{"id":"tool-1","order":0,"kind":"tool","toolCallId":"call-1","toolName":"render_ui","label":"Draw visual","status":"completed","startedAt":1000,"updatedAt":1100,"finishedAt":1100,"contentOffset":7}]}"#.utf8
        ))
        let orphan = AidenChatVisual(id: "ui-orphan", kind: .ui, title: "Orphan", toolCallId: "call-9")
        let untied = AidenChatVisual(id: "ui-untied", kind: .ui, title: "Untied")
        let placed = AidenChatVisual(id: "ui-placed", kind: .ui, title: "Placed", toolCallId: "call-1")
        let mixed = try XCTUnwrap(AidenChronologicalProjection.rows(
            text: "Before.After.",
            reasoning: "",
            timeline: timeline,
            visuals: [orphan, placed, untied]
        ))
        XCTAssertEqual(mixed.map(describe), [
            "text:Before.", "tool:call-1", "visual:ui-placed", "text:After.",
            "visual:ui-orphan", "visual:ui-untied",
        ])
        // The live (streaming) projection passes no visuals and is unchanged.
        XCTAssertEqual(
            AidenChronologicalProjection.rows(text: "Before.After.", reasoning: "", timeline: timeline)?.map(describe),
            ["text:Before.", "tool:call-1", "text:After."]
        )
    }

    func testChronologicalRowsDrawEachImageBeneathTheStepThatProducedIt() throws {
        // Revision 44: an assistant image names the step that made it.
        let message = try AidenRemoteJSONDecoder.decode(AidenChatMessage.self, from: Data(#"""
        {"id":"m1","role":"assistant","text":"Before.Middle.After.","createdAt":"2026-08-18T19:00:01.000Z",
         "attachments":[
           {"id":"shared_a","name":"Shared.png","mimeType":"image/png","kind":"image","size":10,"toolCallId":"call-2"},
           {"id":"shown","name":"Shown.png","mimeType":"image/png","kind":"image","size":10,"toolCallId":"call-1"},
           {"id":"loose","name":"Loose.png","mimeType":"image/png","kind":"image","size":10},
           {"id":"odd","name":"Odd.png","mimeType":"image/png","kind":"image","size":10,"toolCallId":"call-0"}],
         "timeline":{"version":3,"generationId":"g","status":"completed","startedAt":1000,"finishedAt":2000,"steps":[
           {"id":"tool-1","order":0,"kind":"tool","toolCallId":"call-1","toolName":"display_image","label":"Display image","status":"completed","startedAt":1000,"updatedAt":1100,"finishedAt":1100,"contentOffset":7},
           {"id":"tool-2","order":1,"kind":"tool","toolCallId":"call-2","toolName":"share_image","label":"Share image","status":"completed","startedAt":1100,"updatedAt":1200,"finishedAt":1200,"contentOffset":14}]}}
        """#.utf8))
        let attachments = try XCTUnwrap(message.attachments)
        XCTAssertEqual(attachments.map(\.toolCallId), ["call-2", "call-1", nil, nil], "a malformed step id is dropped, not the image")

        let images = AidenImageGenerationPlaceholderState.stripImageAttachments(for: message)
        let rows = try XCTUnwrap(AidenChronologicalProjection.rows(
            text: message.text, reasoning: "", timeline: message.timeline, images: images
        ))
        func describe(_ row: AidenChronologicalRow) -> String {
            switch row.kind {
            case .text: return "text:\(row.text)"
            case .tool: return "tool:" + row.steps.compactMap(\.toolCallId).joined(separator: ",")
            case .images(let images): return "images:" + images.map(\.id).joined(separator: ",")
            case .imageSlot(let call): return "slot:\(call)"
            default: return "other"
            }
        }
        XCTAssertEqual(rows.map(describe), [
            "text:Before.", "tool:call-1", "images:shown", "text:Middle.", "tool:call-2", "images:shared_a", "text:After.",
        ])
        XCTAssertEqual(Set(rows.map(\.id)).count, rows.count, "Row identities must stay unique for ForEach.")
        // Only images without a step are left for the strip after the reply.
        XCTAssertEqual(AidenChronologicalProjection.placedImageIDs(in: rows), ["shown", "shared_a"])
        // The offline transcript cache keeps the step.
        XCTAssertEqual(try JSONDecoder().decode(AidenChatMessage.self, from: JSONEncoder().encode(message)), message)

        // While the reply streams, a generate_image placeholder sits beneath its
        // step, split from the next step exactly as its image will be once the
        // reply commits, so nothing moves at the hand-off.
        let live = try JSONDecoder().decode(AidenGenerationTimeline.self, from: Data(
            #"{"version":3,"generationId":"g","status":"running","startedAt":1000,"steps":[{"id":"tool-1","order":0,"kind":"tool","toolCallId":"call-1","toolName":"generate_image","label":"Generate image","status":"completed","startedAt":1000,"updatedAt":1100,"finishedAt":1100,"contentOffset":7},{"id":"tool-2","order":1,"kind":"tool","toolCallId":"call-2","toolName":"web_search","label":"Search","status":"running","startedAt":1100,"updatedAt":1200,"contentOffset":7}]}"#.utf8
        ))
        let liveRows = try XCTUnwrap(AidenChronologicalProjection.rows(
            text: "Before.Here it is.", reasoning: "", timeline: live, imageSlots: ["call-1", "call-7"]
        ))
        XCTAssertEqual(liveRows.map(describe), ["text:Before.", "tool:call-1", "slot:call-1", "tool:call-2", "text:Here it is."])
        XCTAssertEqual(AidenChronologicalProjection.placedImageSlots(in: liveRows), ["call-1"], "a slot without its step stays after the reply")
        let generated = try JSONDecoder().decode(AidenMessageAttachment.self, from: Data(
            #"{"id":"generated","name":"Image.png","mimeType":"image/png","kind":"image","size":10,"toolCallId":"call-1"}"#.utf8
        ))
        let committed = try XCTUnwrap(AidenChronologicalProjection.rows(
            text: "Before.Here it is.", reasoning: "", timeline: live, images: [generated]
        ))
        XCTAssertEqual(committed.map(describe), ["text:Before.", "tool:call-1", "images:generated", "tool:call-2", "text:Here it is."])
    }

    func testAdjacentRecordingAndImageKeepCallOrder() throws {
        for imageFirst in [false, true] {
            let imageCall = imageFirst ? 1 : 2
            let recordingCall = imageFirst ? 2 : 1
            let imageStep = """
            {"id":"tool-\(imageCall)","order":\(imageCall - 1),"kind":"tool","toolCallId":"call-\(imageCall)","toolName":"display_image","label":"Display image","status":"completed","startedAt":1000,"updatedAt":2000,"finishedAt":2000,"contentOffset":0}
            """
            let recordingStep = """
            {"id":"tool-\(recordingCall)","order":\(recordingCall - 1),"kind":"tool","toolCallId":"call-\(recordingCall)","toolName":"browser_recording_stop","label":"Stop recording","status":"completed","startedAt":1000,"updatedAt":2000,"finishedAt":2000,"contentOffset":0,"recording":{"id":"recording-0f1e2d3c-4b5a-4678-9abc-def012345678","mimeType":"video/mp4","sizeBytes":100,"durationMs":2000}}
            """
            let steps = imageFirst ? [imageStep, recordingStep] : [recordingStep, imageStep]
            let timeline = try JSONDecoder().decode(AidenGenerationTimeline.self, from: Data("""
            {"version":3,"generationId":"g","status":"completed","startedAt":1000,"finishedAt":2000,"steps":[\(steps.joined(separator: ","))]}
            """.utf8))
            let photo = AidenMessageAttachment(id: "photo", name: "Photo.png", mimeType: "image/png", kind: .image, size: 10, toolCallId: "call-\(imageCall)")
            let rows = try XCTUnwrap(AidenChronologicalProjection.rows(text: "After.", reasoning: "", timeline: timeline, images: [photo]))
            let media = rows.compactMap { row -> String? in
                switch row.kind {
                case .images: return "photo"
                case .recording: return "recording"
                default: return nil
                }
            }
            XCTAssertEqual(media, imageFirst ? ["photo", "recording"] : ["recording", "photo"])
            XCTAssertEqual(AidenChronologicalProjection.placedImageIDs(in: rows), ["photo"])
        }
    }

    func testMalformedVisualIsDroppedWhileItsMessageAndChatSurvive() throws {
        func editVisual(at index: Int, _ edit: @escaping (inout [String: Any]) -> Void) -> (inout [String: Any]) -> Void {
            { message in
                var visuals = message["visuals"] as? [[String: Any]] ?? []
                edit(&visuals[index])
                message["visuals"] = visuals
            }
        }
        let malformations: [(String, (inout [String: Any]) -> Void)] = [
            ("missing title", editVisual(at: 0) { $0.removeValue(forKey: "title") }),
            ("empty title", editVisual(at: 0) { $0["title"] = "" }),
            ("missing id", editVisual(at: 0) { $0.removeValue(forKey: "id") }),
            ("unsafe tool call", editVisual(at: 0) { $0["toolCallId"] = "call-0" }),
            ("oversized fallback", editVisual(at: 0) { $0["fallbackText"] = String(repeating: "a", count: 4_001) }),
            ("non-object entry", { message in
                var visuals = message["visuals"] as? [Any] ?? []
                visuals[0] = 42
                message["visuals"] = visuals
            }),
        ]
        for (name, malformation) in malformations {
            let message = try visualFixtureMessage(mutate: malformation)
            XCTAssertEqual(message.visuals?.map(\.id), ["ui_fixture_01"], name)
            XCTAssertEqual(message.text, "Starting the review.", name)
        }

        // A visuals value that is not a list leaves the message without visuals.
        let notAList = try visualFixtureMessage { $0["visuals"] = "nope" }
        XCTAssertNil(notAList.visuals)
        XCTAssertEqual(notAList.attachments?.count, 2)

        // A future kind still decodes so its snapshot and text can show.
        let futureKind = try visualFixtureMessage(mutate: editVisual(at: 1) { $0["kind"] = "chart3d" })
        XCTAssertEqual(futureKind.visuals?.map(\.kind), [.html, .other])

        // More than 40 visuals is outside the wire bound.
        let visual = AidenChatVisual(id: "v", kind: .ui, title: "Visual")
        let atBound = AidenChatMessage(id: "m", role: .assistant, text: "", visuals: Array(repeating: visual, count: 40), createdAt: Date())
        let overBound = AidenChatMessage(id: "m", role: .assistant, text: "", visuals: Array(repeating: visual, count: 41), createdAt: Date())
        XCTAssertTrue(atBound.isWireSafe)
        XCTAssertFalse(overBound.isWireSafe)
    }

    func testSnapshotAttachmentsAreHiddenFromTheAttachmentStrip() throws {
        let fixture = try visualFixtureMessage()
        XCTAssertEqual(fixture.attachments?.count, 2)
        XCTAssertEqual(AidenChatVisualPresentation.stripAttachments(for: fixture), [])

        // Ordinary images stay. A reserved snapshot id is hidden even when no
        // visual references it, and a referenced id is hidden whatever its name.
        let photo = AidenMessageAttachment(id: "photo-1", name: "Photo.png", mimeType: "image/png", kind: .image, size: 10)
        let orphanSnapshot = AidenMessageAttachment(
            id: "visual-snapshot_\(String(repeating: "3", count: 64))",
            name: "Old.png", mimeType: "image/png", kind: .image, size: 10
        )
        let namedSnapshot = AidenMessageAttachment(id: "custom-snap", name: "Chart.png", mimeType: "image/png", kind: .image, size: 10)
        let message = AidenChatMessage(
            id: "m", role: .assistant, text: "Here.",
            attachments: [photo, orphanSnapshot, namedSnapshot],
            visuals: [AidenChatVisual(id: "ui-1", kind: .ui, title: "Chart", snapshotAttachmentId: "custom-snap")],
            createdAt: Date()
        )
        XCTAssertEqual(AidenChatVisualPresentation.stripAttachments(for: message).map(\.id), ["photo-1"])
        XCTAssertEqual(AidenChatVisualPresentation.snapshotAttachment(for: message.visuals![0], in: message), namedSnapshot)
    }

    func testHtmlArtifactCardIsReplacedOnlyByAVisualWithASnapshot() throws {
        let withSnapshot = try visualFixtureMessage()
        XCTAssertEqual(AidenChatVisualPresentation.unviewableHtmlArtifacts(in: withSnapshot, viewerAvailable: false), [])

        let withoutSnapshot = try visualFixtureMessage { message in
            var visuals = message["visuals"] as? [[String: Any]] ?? []
            visuals[0].removeValue(forKey: "snapshotAttachmentId")
            message["visuals"] = visuals
        }
        XCTAssertNil(withoutSnapshot.visuals?.first?.snapshotAttachmentId)
        XCTAssertEqual(
            AidenChatVisualPresentation.unviewableHtmlArtifacts(in: withoutSnapshot, viewerAvailable: false).map(\.id),
            ["artifact_fixture_01"]
        )

        // A snapshot that names an attachment the message does not carry
        // cannot replace the card.
        let danglingSnapshot = try visualFixtureMessage { message in
            message["attachments"] = [Any]()
        }
        XCTAssertNil(AidenChatVisualPresentation.snapshotAttachment(for: danglingSnapshot.visuals![0], in: danglingSnapshot))
        XCTAssertEqual(
            AidenChatVisualPresentation.unviewableHtmlArtifacts(in: danglingSnapshot, viewerAvailable: false).map(\.id),
            ["artifact_fixture_01"]
        )

        // An older Mac without visuals keeps every card.
        let legacy = try visualFixtureMessage { $0.removeValue(forKey: "visuals") }
        XCTAssertEqual(AidenChatVisualPresentation.unviewableHtmlArtifacts(in: legacy, viewerAvailable: false).map(\.id), ["artifact_fixture_01"])
        XCTAssertEqual(AidenChatVisualPresentation.rowVisuals(in: legacy, viewerAvailable: false), [])
    }

    func testWithTheViewerAnHtmlVisualWithoutASnapshotGetsARowInsteadOfTheCard() throws {
        let withoutSnapshot = try visualFixtureMessage { message in
            var visuals = message["visuals"] as? [[String: Any]] ?? []
            visuals[0].removeValue(forKey: "snapshotAttachmentId")
            message["visuals"] = visuals
        }
        XCTAssertNil(withoutSnapshot.visuals?.first?.snapshotAttachmentId)

        // The Mac offers the viewer: the visual can still be opened, so it gets
        // its row and the "Can't view on this device" card goes away.
        XCTAssertTrue(
            AidenChatVisualPresentation.rowVisuals(in: withoutSnapshot, viewerAvailable: true)
                .map(\.id).contains("artifact_fixture_01")
        )
        XCTAssertEqual(AidenChatVisualPresentation.unviewableHtmlArtifacts(in: withoutSnapshot, viewerAvailable: true), [])

        // Without the viewer nothing can open it: card kept, no row.
        XCTAssertFalse(
            AidenChatVisualPresentation.rowVisuals(in: withoutSnapshot, viewerAvailable: false)
                .map(\.id).contains("artifact_fixture_01")
        )
        XCTAssertEqual(
            AidenChatVisualPresentation.unviewableHtmlArtifacts(in: withoutSnapshot, viewerAvailable: false).map(\.id),
            ["artifact_fixture_01"]
        )

        // An older Mac without visuals has no visual id to open: the card stays either way.
        let legacy = try visualFixtureMessage { $0.removeValue(forKey: "visuals") }
        for viewerAvailable in [true, false] {
            XCTAssertEqual(
                AidenChatVisualPresentation.unviewableHtmlArtifacts(in: legacy, viewerAvailable: viewerAvailable).map(\.id),
                ["artifact_fixture_01"]
            )
            XCTAssertEqual(AidenChatVisualPresentation.rowVisuals(in: legacy, viewerAvailable: viewerAvailable), [])
        }
    }

    func testLateSnapshotRefetchIsBoundedToARecentReplyStillAwaitingSnapshots() throws {
        let settled = try visualFixtureMessage()
        let finishedAt = try XCTUnwrap(settled.timeline?.finishedAt)
        let committed = Date(timeIntervalSince1970: finishedAt / 1_000)
        let soon = committed.addingTimeInterval(5)
        let awaiting = try visualFixtureMessage { message in
            var visuals = message["visuals"] as? [[String: Any]] ?? []
            visuals[1].removeValue(forKey: "snapshotAttachmentId")
            message["visuals"] = visuals
        }
        typealias Reconciliation = AidenVisualSnapshotReconciliation

        // Every visual already has its snapshot: nothing to wait for.
        XCTAssertNil(Reconciliation.nextDelay(for: settled, attempt: 0, now: soon))
        // One snapshot is missing: about 4 s, 10 s and 20 s after settling, then stop.
        XCTAssertEqual(
            (0...3).map { Reconciliation.nextDelay(for: awaiting, attempt: $0, now: soon) },
            [.seconds(4), .seconds(6), .seconds(10), nil]
        )
        // A reply that settled more than two minutes ago is not waited on.
        XCTAssertNil(Reconciliation.nextDelay(for: awaiting, attempt: 0, now: committed.addingTimeInterval(121)))
        XCTAssertNotNil(Reconciliation.nextDelay(for: awaiting, attempt: 0, now: committed.addingTimeInterval(119)))
        // A long reply is recent by when it finished, not when it started.
        let longReply = AidenChatMessage(
            id: "long", role: .assistant, text: "Done.",
            visuals: [AidenChatVisual(id: "ui-1", kind: .ui, title: "Chart")],
            timeline: AidenGenerationTimeline(
                version: 3, generationId: "g", status: .completed,
                startedAt: (soon.timeIntervalSince1970 - 600) * 1_000,
                finishedAt: (soon.timeIntervalSince1970 - 10) * 1_000,
                steps: []
            ),
            createdAt: soon.addingTimeInterval(-600)
        )
        XCTAssertEqual(Reconciliation.nextDelay(for: longReply, attempt: 0, now: soon), .seconds(4))
        // No visuals, or not an assistant reply: nothing to wait for.
        XCTAssertNil(Reconciliation.nextDelay(
            for: AidenChatMessage(id: "plain", role: .assistant, text: "Hi", createdAt: soon), attempt: 0, now: soon
        ))
        XCTAssertNil(Reconciliation.nextDelay(for: nil, attempt: 0, now: soon))

        // Only the newest assistant reply is considered.
        let user = AidenChatMessage(id: "u", role: .user, text: "Next", createdAt: soon)
        XCTAssertEqual(Reconciliation.awaitedMessage(in: [awaiting, user])?.id, awaiting.id)
        let newer = AidenChatMessage(id: "newer", role: .assistant, text: "Later", createdAt: soon)
        XCTAssertEqual(Reconciliation.awaitedMessage(in: [awaiting, user, newer])?.id, "newer")
        XCTAssertNil(Reconciliation.awaitedMessage(in: [user]))
    }

    func testHtmlVisualWithoutAUsableSnapshotLeavesItsCardAsTheOnlyRepresentation() throws {
        func transcriptRowIDs(_ message: AidenChatMessage) throws -> [String] {
            try XCTUnwrap(AidenChronologicalProjection.rows(
                text: message.text,
                reasoning: message.reasoning ?? "",
                timeline: message.timeline,
                visuals: AidenChatVisualPresentation.rowVisuals(in: message, viewerAvailable: false)
            )).compactMap { row in
                if case .visual(let visual) = row.kind { return visual.id }
                return nil
            }
        }

        // With its snapshot, the html visual gets a row and replaces the card.
        let withSnapshot = try visualFixtureMessage()
        XCTAssertEqual(AidenChatVisualPresentation.rowVisuals(in: withSnapshot, viewerAvailable: false).map(\.id), ["artifact_fixture_01", "ui_fixture_01"])
        XCTAssertEqual(try transcriptRowIDs(withSnapshot), ["artifact_fixture_01", "ui_fixture_01"])

        // Without one, the card alone represents it: no row, card kept. The ui
        // visual keeps its row.
        let withoutSnapshot = try visualFixtureMessage { message in
            var visuals = message["visuals"] as? [[String: Any]] ?? []
            visuals[0].removeValue(forKey: "snapshotAttachmentId")
            message["visuals"] = visuals
        }
        XCTAssertEqual(AidenChatVisualPresentation.rowVisuals(in: withoutSnapshot, viewerAvailable: false).map(\.id), ["ui_fixture_01"])
        XCTAssertEqual(try transcriptRowIDs(withoutSnapshot), ["ui_fixture_01"])
        XCTAssertEqual(AidenChatVisualPresentation.unviewableHtmlArtifacts(in: withoutSnapshot, viewerAvailable: false).map(\.id), ["artifact_fixture_01"])

        // A named snapshot the message does not carry is not usable either; the
        // ui visual still falls back to its description, and to its title.
        let danglingSnapshots = try visualFixtureMessage { $0["attachments"] = [Any]() }
        XCTAssertEqual(AidenChatVisualPresentation.rowVisuals(in: danglingSnapshots, viewerAvailable: false).map(\.id), ["ui_fixture_01"])
        let bareUi = AidenChatMessage(
            id: "m", role: .assistant, text: "Here.",
            visuals: [AidenChatVisual(id: "ui-1", kind: .ui, title: "Chart")],
            createdAt: Date()
        )
        XCTAssertEqual(AidenChatVisualPresentation.rowVisuals(in: bareUi, viewerAvailable: false).map(\.id), ["ui-1"])
    }

    func testFormFillActivityDecodesCountOnlyOutcome() throws {
        let step = try JSONDecoder().decode(AidenAgentStep.self, from: Data(
            #"{"id":"tool-1","order":0,"kind":"tool","toolCallId":"call-1","toolName":"form_fill","label":"Form fill","status":"completed","startedAt":1000,"updatedAt":2000,"finishedAt":2000,"contentOffset":0,"detail":"1 filled · 1 not attempted · stopped early"}"#.utf8
        ))
        XCTAssertEqual(AidenAgentActivityPresentation.line(for: step), "Form fill 1 filled · 1 not attempted · stopped early")
    }

    func testRemoteChatDecodesDurableMacActivityAndUsesMacPresentationLanguage() throws {
        let decoder = JSONDecoder()
        decoder.dateDecodingStrategy = .iso8601
        let chat = try decoder.decode(
            AidenChat.self,
            from: Data(
                #"{"id":"chat-1","workspaceId":"workspace-1","title":"Activity","messages":[{"id":"message-1","role":"assistant","text":"Done.","createdAt":"2026-08-20T12:00:00Z","timeline":{"version":3,"generationId":"stream-1","status":"completed","startedAt":1000,"finishedAt":3000,"steps":[{"id":"tool-1","order":0,"kind":"tool","toolCallId":"call-1","toolName":"read_file","label":"Read file","status":"completed","startedAt":1000,"updatedAt":1500,"finishedAt":1500,"contentOffset":0,"target":"README.md"},{"id":"think-1","order":1,"kind":"thinking","startedAt":1500,"updatedAt":2500,"finishedAt":2500,"contentOffset":0,"durationMs":1000},{"id":"tool-2","order":2,"kind":"tool","toolCallId":"call-2","toolName":"run_command","label":"Run command","status":"completed","startedAt":2500,"updatedAt":3000,"finishedAt":3000,"contentOffset":0,"detail":"Run tests"}]}}],"createdAt":"2026-08-20T12:00:00Z","updatedAt":"2026-08-20T12:00:01Z","revision":"rev_1"}"#.utf8
            )
        )

        let timeline = try XCTUnwrap(chat.messages.first?.timeline)
        XCTAssertTrue(timeline.isRendererSafe)
        XCTAssertEqual(AidenAgentActivityPresentation.line(for: timeline.steps[0]), "Read README.md")
        XCTAssertEqual(AidenAgentActivityPresentation.line(for: timeline.steps[1]), "Thought briefly")
        XCTAssertEqual(AidenAgentActivityPresentation.line(for: timeline.steps[2]), "Ran Run tests")
        XCTAssertEqual(AidenAgentActivityPresentation.summary(timeline), "Explored 1 file, ran 1 command")
    }

    func testReasoningActivityUsesOneDisclosureAndSurfacesVisualizationPhase() throws {
        let activeThinking = AidenGenerationTimeline(
            version: 3,
            generationId: "stream-thinking",
            status: .running,
            startedAt: 1_000,
            finishedAt: nil,
            steps: [
                AidenAgentStep(
                    id: "think-1",
                    order: 0,
                    kind: .thinking,
                    toolName: nil,
                    label: nil,
                    status: nil,
                    startedAt: 1_000,
                    updatedAt: 1_500,
                    finishedAt: nil,
                    contentOffset: 0,
                    durationMs: nil,
                    target: nil,
                    detail: nil,
                    lineChanges: nil
                )
            ]
        )
        XCTAssertTrue(AidenAgentActivityPresentation.hasActiveThinkingStep(activeThinking))
        XCTAssertEqual(
            AidenAgentActivityPresentation.reasoningLabel(activeThinking, active: true),
            "Thinking"
        )

        let visualizing = AidenGenerationTimeline(
            version: 3,
            generationId: "stream-visualizing",
            status: .running,
            startedAt: 1_000,
            finishedAt: nil,
            steps: [
                AidenAgentStep(
                    id: "think-1",
                    order: 0,
                    kind: .thinking,
                    toolName: nil,
                    label: nil,
                    status: nil,
                    startedAt: 1_000,
                    updatedAt: 2_000,
                    finishedAt: 2_000,
                    contentOffset: 0,
                    durationMs: 1_000,
                    target: nil,
                    detail: nil,
                    lineChanges: nil
                ),
                AidenAgentStep(
                    id: "tool-1",
                    order: 1,
                    kind: .tool,
                    toolCallId: "call-1",
                    toolName: AidenAgentActivityPresentation.renderArtifactToolName,
                    label: "Render artifact",
                    status: .running,
                    startedAt: 2_000,
                    updatedAt: 2_500,
                    finishedAt: nil,
                    contentOffset: 0,
                    durationMs: nil,
                    target: nil,
                    detail: nil,
                    lineChanges: nil
                )
            ]
        )
        XCTAssertFalse(AidenAgentActivityPresentation.hasActiveThinkingStep(visualizing))
        XCTAssertTrue(
            AidenAgentActivityPresentation.hasActiveToolStep(
                visualizing,
                named: AidenAgentActivityPresentation.renderArtifactToolName
            )
        )
        XCTAssertEqual(AidenAgentActivityPresentation.visualizingLabel(visualizing), "Visualizing")
        XCTAssertEqual(
            AidenAgentActivityPresentation.reasoningLabel(visualizing, active: false),
            "Thought briefly"
        )
        XCTAssertEqual(
            AidenAgentActivityPresentation.activitySteps(visualizing, reasoningVisible: true).map(\.kind),
            [.tool]
        )
        XCTAssertEqual(
            AidenAgentActivityPresentation.activitySteps(visualizing, reasoningVisible: false).map(\.kind),
            [.thinking, .tool]
        )
        XCTAssertNil(AidenAgentActivityPresentation.visualizingLabel(activeThinking))
    }

    func testActivityTimelineRejectsAbsoluteTargetsBeforePresentation() throws {
        let timeline = try JSONDecoder().decode(
            AidenGenerationTimeline.self,
            from: Data(
                #"{"version":3,"generationId":"stream-1","status":"running","startedAt":1000,"steps":[{"id":"tool-1","order":0,"kind":"tool","toolName":"read_file","label":"Read file","status":"running","startedAt":1000,"updatedAt":1000,"contentOffset":0,"target":"/Users/private/secret"}]}"#.utf8
            )
        )
        XCTAssertFalse(timeline.isRendererSafe)
    }

    func testActivityTimelineRejectsWindowsAbsoluteAndTraversalTargets() throws {
        for target in [#"C:\Users\private\secret"#, #"folder\..\secret"#, #"\\server\share\secret"#] {
            let timeline = AidenGenerationTimeline(
                version: 3,
                generationId: "stream-1",
                status: .running,
                startedAt: 1_000,
                finishedAt: nil,
                steps: [
                    AidenAgentStep(
                        id: "tool-1",
                        order: 0,
                        kind: .tool,
                        toolName: "read_file",
                        label: "Read file",
                        status: .running,
                        startedAt: 1_000,
                        updatedAt: 1_000,
                        finishedAt: nil,
                        contentOffset: 0,
                        durationMs: nil,
                        target: target,
                        detail: nil,
                        lineChanges: nil
                    )
                ]
            )
            XCTAssertFalse(timeline.isRendererSafe, "Expected to reject unsafe target: \(target)")
        }
    }

    func testCurrentChatRecallUsesFixedPrivateActivityLabel() {
        let browserLabels = [
            "browser": "Loaded browser tools",
            "browser_status": "Checked browser",
            "browser_open": "Opened browser",
            "browser_navigate": "Navigated browser",
            "browser_resize": "Resized browser",
            "browser_set_appearance": "Set browser appearance",
            "browser_snapshot": "Inspected browser",
            "browser_click": "Clicked in browser",
            "browser_type": "Typed in browser",
            "browser_press": "Pressed browser keys",
            "browser_scroll": "Scrolled browser",
            "browser_evaluate": "Evaluated page",
            "browser_wait_for": "Waited for page",
            "browser_recording_start": "Started browser recording",
            "browser_recording_stop": "Stopped browser recording",
            "device_list": "Listed simulators",
            "device_open": "Opened simulator",
            "device_screenshot": "Took simulator screenshot",
            "device_close": "Closed simulator",
        ]
        for (name, expected) in browserLabels {
            let browserStep = AidenAgentStep(
                id: name, order: 0, kind: .tool, toolName: name,
                label: name, status: .completed, startedAt: 1_000,
                updatedAt: 2_000, finishedAt: 2_000, contentOffset: 0,
                durationMs: 1_000, target: nil, detail: nil, lineChanges: nil
            )
            XCTAssertEqual(AidenAgentActivityPresentation.line(for: browserStep), expected)
        }
        let step = AidenAgentStep(
            id: "recall-1", order: 0, kind: .tool, toolName: "vcc_recall",
            label: "Recall chat history", status: .completed, startedAt: 1_000,
            updatedAt: 2_000, finishedAt: 2_000, contentOffset: 0,
            durationMs: 1_000, target: nil, detail: nil, lineChanges: nil
        )
        XCTAssertEqual(AidenAgentActivityPresentation.line(for: step), "Recalled chat history")
    }

    func testPendingToolCallReadsAsPreparingUntilItRuns() throws {
        var step = AidenAgentStep(
            id: "read-pending", order: 0, kind: .tool, toolName: "read_file",
            label: "Read file", status: .pending, startedAt: 1_000,
            updatedAt: 1_000, finishedAt: nil, contentOffset: 0,
            durationMs: nil, target: "src/app.ts", detail: nil, lineChanges: nil
        )
        XCTAssertEqual(AidenAgentActivityPresentation.line(for: step), "Preparing Read file")
        step = AidenAgentStep(
            id: "read-pending", order: 0, kind: .tool, toolName: "read_file",
            label: "Read file", status: .running, startedAt: 1_000,
            updatedAt: 1_200, finishedAt: nil, contentOffset: 0,
            durationMs: nil, target: "src/app.ts", detail: nil, lineChanges: nil
        )
        XCTAssertEqual(AidenAgentActivityPresentation.line(for: step), "Reading src/app.ts")
    }

    func testCompactionMetricsUseExistingActivityDetail() throws {
        let step = AidenAgentStep(
            id: "compact-1", order: 0, kind: .tool, toolName: "compact_context",
            label: "Compact context", status: .completed, startedAt: 1_000,
            updatedAt: 2_000, finishedAt: 2_000, contentOffset: 0,
            durationMs: 1_000, target: nil, detail: "pi-vcc · 0.4s · ~25900 → 6758 tokens", lineChanges: nil
        )
        XCTAssertEqual(AidenAgentActivityPresentation.line(for: step), "Compacted context pi-vcc · 0.4s · ~25900 → 6758 tokens")
        XCTAssertTrue(AidenAgentActivityPresentation.isCompactContextOnly([step]))
        let read = AidenAgentStep(
            id: "read-1", order: 1, kind: .tool, toolName: "read_file",
            label: "Read file", status: .completed, startedAt: 1_000,
            updatedAt: 2_000, finishedAt: 2_000, contentOffset: 0,
            durationMs: 1_000, target: "README.md", detail: nil, lineChanges: nil
        )
        XCTAssertFalse(AidenAgentActivityPresentation.isCompactContextOnly([step, read]))
        XCTAssertFalse(AidenAgentActivityPresentation.isCompactContextOnly([step, step]))
        XCTAssertFalse(AidenAgentActivityPresentation.isCompactContextOnly([]))
        let decoded = try JSONDecoder().decode(AidenAgentStep.self, from: JSONEncoder().encode(step))
        XCTAssertEqual(decoded.detail, step.detail)
    }

    private func stopTimelineStep(
        _ id: String,
        order: Int,
        toolName: String,
        label: String,
        status: AidenAgentStepStatus,
        stoppedByUser: Bool? = nil
    ) -> AidenAgentStep {
        AidenAgentStep(
            id: id, order: order, kind: .tool,
            toolCallId: "call-" + id.dropFirst("tool-".count), toolName: toolName,
            label: label, status: status, startedAt: 1_000,
            updatedAt: 2_000, finishedAt: 2_000, contentOffset: 0,
            durationMs: nil, target: nil, detail: nil, lineChanges: nil,
            stoppedByUser: stoppedByUser
        )
    }

    private func stopTimeline(
        _ steps: [AidenAgentStep],
        origin: AidenGenerationCancellationOrigin?,
        claimCheck: AidenGenerationClaimCheck? = nil
    ) -> AidenGenerationTimeline {
        AidenGenerationTimeline(
            version: 3, generationId: "stream-1", status: .cancelled,
            startedAt: 1_000, finishedAt: 2_000, steps: steps,
            cancellationOrigin: origin, claimCheck: claimCheck
        )
    }

    func testCallThePersonStoppedReadsStoppedAndIsNotAnIssue() throws {
        let compact = stopTimelineStep(
            "tool-1", order: 0, toolName: "compact_context", label: "Compact context",
            status: .cancelled, stoppedByUser: true
        )
        let timeline = stopTimeline([compact], origin: .userStop)
        XCTAssertTrue(timeline.isStoppedByUser(compact))
        XCTAssertEqual(timeline.issueCount, 0)
        XCTAssertEqual(timeline.userStoppedStepIDs, ["tool-1"])
        XCTAssertEqual(
            AidenAgentActivityPresentation.line(for: compact, stoppedByUser: timeline.isStoppedByUser(compact)),
            "Compact context stopped"
        )
        XCTAssertEqual(
            AidenAgentActivityPresentation.tone(for: compact, stoppedByUser: timeline.isStoppedByUser(compact)),
            .normal
        )
        // The decoder-level status is unchanged: a cancelled call is still an issue status.
        XCTAssertTrue(compact.status?.isIssue == true)
    }

    func testOtherCancellationsAndFailuresStayIssues() throws {
        let cancelled = stopTimelineStep("tool-1", order: 0, toolName: "run_command", label: "Run command", status: .cancelled)
        for origin: AidenGenerationCancellationOrigin? in [.applicationShutdown, .chatDeletion, .scheduledTaskCancel, nil] {
            let timeline = stopTimeline([cancelled], origin: origin)
            XCTAssertFalse(timeline.isStoppedByUser(cancelled), String(describing: origin))
            XCTAssertEqual(timeline.issueCount, 1, String(describing: origin))
            XCTAssertEqual(
                AidenAgentActivityPresentation.line(for: cancelled, stoppedByUser: timeline.isStoppedByUser(cancelled)),
                "Run command cancelled"
            )
            XCTAssertEqual(AidenAgentActivityPresentation.tone(for: cancelled), .warning)
        }

        // A run the person stopped does not hide a call cancelled earlier for
        // another reason: only the calls the Mac marked read as stopped.
        let detached = stopTimelineStep("tool-1", order: 0, toolName: "edit_file", label: "Edit file", status: .cancelled)
        let stopped = stopTimelineStep(
            "tool-2", order: 1, toolName: "run_command", label: "Run command",
            status: .cancelled, stoppedByUser: true
        )
        let mixed = stopTimeline([detached, stopped], origin: .userStop)
        XCTAssertFalse(mixed.isStoppedByUser(detached))
        XCTAssertTrue(mixed.isStoppedByUser(stopped))
        XCTAssertEqual(mixed.userStoppedStepIDs, ["tool-2"])
        XCTAssertEqual(mixed.issueCount, 1)

        let failed = stopTimelineStep("tool-1", order: 0, toolName: "edit_file", label: "Edit file", status: .failed)
        let failedStop = stopTimeline([failed], origin: .userStop)
        XCTAssertFalse(failedStop.isStoppedByUser(failed))
        XCTAssertEqual(failedStop.issueCount, 1)
        XCTAssertEqual(AidenAgentActivityPresentation.tone(for: failed), .danger)
    }

    /// Contract revision 62: the shared fixture's stopped and issue steps read
    /// the same here as on the Mac.
    func testStoppedStepsFixtureMatchesTheMac() throws {
        let fixtureURL = try XCTUnwrap(Bundle(for: Self.self).url(forResource: "contract", withExtension: "json"))
        let root = try XCTUnwrap(
            try JSONSerialization.jsonObject(with: Data(contentsOf: fixtureURL)) as? [String: Any]
        )
        let section = try XCTUnwrap(root["stoppedSteps"] as? [String: Any])
        let timelineData = try JSONSerialization.data(withJSONObject: try XCTUnwrap(section["timeline"]))
        let timeline = try AidenRemoteJSONDecoder.decode(AidenGenerationTimeline.self, from: timelineData)
        let stoppedIDs = try XCTUnwrap(section["stoppedStepIds"] as? [String])
        let issueIDs = try XCTUnwrap(section["issueStepIds"] as? [String])

        XCTAssertTrue(timeline.isRendererSafe)
        XCTAssertEqual(timeline.steps.filter(timeline.isStoppedByUser).map(\.id), stoppedIDs)
        XCTAssertEqual(
            timeline.steps.filter { $0.status?.isIssue == true && !timeline.isStoppedByUser($0) }.map(\.id),
            issueIDs
        )
        XCTAssertEqual(timeline.issueCount, issueIDs.count)
    }

    func testStopMarkIsValidOnlyInAVersionThreeTimeline() {
        let stopped = stopTimelineStep(
            "tool-1", order: 0, toolName: "run_command", label: "Run command",
            status: .cancelled, stoppedByUser: true
        )
        let plain = stopTimelineStep(
            "tool-1", order: 0, toolName: "run_command", label: "Run command", status: .cancelled
        )
        XCTAssertTrue(stopTimeline([stopped], origin: .userStop).isRendererSafe)
        for version in [1, 2] {
            func older(_ step: AidenAgentStep) -> AidenGenerationTimeline {
                AidenGenerationTimeline(
                    version: version, generationId: "stream-1", status: .cancelled,
                    startedAt: 1_000, finishedAt: 2_000, steps: [step],
                    cancellationOrigin: .userStop, claimCheck: nil
                )
            }
            XCTAssertFalse(older(stopped).isRendererSafe, "version \(version) with the mark")
            XCTAssertTrue(older(plain).isRendererSafe, "version \(version) without the mark")
        }
    }

    func testStopMarkDecodesOnlyAsTrueOnACancelledToolStep() throws {
        func decode(status: String, mark: String?) throws -> AidenAgentStep {
            let markField = mark.map { ",\"stoppedByUser\":\($0)" } ?? ""
            let json = """
            {"id":"tool-1","order":0,"kind":"tool","toolCallId":"call-1","toolName":"run_command",\
            "label":"Run command","status":"\(status)","startedAt":1000,"updatedAt":2000,\
            "finishedAt":2000,"contentOffset":0\(markField)}
            """
            return try AidenRemoteJSONDecoder.decode(AidenAgentStep.self, from: Data(json.utf8))
        }
        let marked = try decode(status: "cancelled", mark: "true")
        XCTAssertEqual(marked.stoppedByUser, true)
        XCTAssertEqual(
            try JSONDecoder().decode(AidenAgentStep.self, from: JSONEncoder().encode(marked)).stoppedByUser,
            true,
            "the mark survives a local round trip"
        )
        let unmarked = try decode(status: "cancelled", mark: nil)
        XCTAssertNil(unmarked.stoppedByUser)
        XCTAssertNil(
            try JSONDecoder().decode(AidenAgentStep.self, from: JSONEncoder().encode(unmarked)).stoppedByUser
        )
        // An older or unexpected value never rejects the step; it reads as unmarked.
        XCTAssertNil(try decode(status: "cancelled", mark: "false").stoppedByUser)
        XCTAssertNil(try decode(status: "cancelled", mark: "\"yes\"").stoppedByUser)
        XCTAssertNil(try decode(status: "failed", mark: "true").stoppedByUser)
        XCTAssertNil(try decode(status: "completed", mark: "true").stoppedByUser)
    }

    func testStoppedCallNamedByAClaimCheckStaysAnIssueAndStillDecodes() throws {
        let run = stopTimelineStep(
            "tool-1", order: 0, toolName: "run_command", label: "Run command",
            status: .cancelled, stoppedByUser: true
        )
        let timeline = stopTimeline(
            [run],
            origin: .userStop,
            claimCheck: AidenGenerationClaimCheck(kind: .unverifiedSuccess, stepIds: ["tool-1"])
        )
        XCTAssertFalse(timeline.isStoppedByUser(run))
        XCTAssertEqual(timeline.issueCount, 1)
        // Claim-check validation still sees the stopped call as an issue step.
        XCTAssertTrue(timeline.isRendererSafe)
    }

    func testActivitySummaryMatchesMacCategories() throws {
        let timeline = AidenGenerationTimeline(
            version: 3,
            generationId: "stream-1",
            status: .completed,
            startedAt: 1_000,
            finishedAt: 2_000,
            steps: ["web_search", "computer_use", "compact_context", "custom_tool"].enumerated().map { index, name in
                AidenAgentStep(
                    id: "tool-\(index)", order: index, kind: .tool, toolName: name,
                    label: "Tool", status: .completed, startedAt: 1_000, updatedAt: 2_000,
                    finishedAt: 2_000, contentOffset: 0, durationMs: 1_000,
                    target: nil, detail: nil, lineChanges: nil
                )
            }
        )
        XCTAssertEqual(
            AidenAgentActivityPresentation.summary(timeline),
            "1 web search, 1 Computer Use action, compacted context, 1 tool call"
        )
    }

    func testAgentRunActivityMatchesMacPresentationLanguage() throws {
        // Persisted labels as Google Antigravity steps record them; the Mac and
        // Android presentation tests expect the same lines.
        let expected: [(String, String, AidenAgentStepStatus, String?, String?, String)] = [
            ("delete_file", "Delete file", .running, "old.ts", nil, "Deleting old.ts"),
            ("delete_file", "Delete file", .completed, "old.ts", nil, "Deleted old.ts"),
            ("move_file", "Move file", .completed, "src/a.ts", nil, "Moved src/a.ts"),
            ("web_fetch", "Fetch web page", .completed, nil, nil, "Fetched web page"),
            ("agent_subagents", "Run subagents", .completed, nil, nil, "Ran subagents"),
            ("agent_tool", "Use agent tool", .running, nil, nil, "Using an agent tool"),
            ("agent_context_rebuilt", "Started a fresh agent session from this chat", .completed, nil, nil, "Started a fresh agent session"),
            ("run_command", "Run command", .completed, nil, "a command", "Ran a command"),
            ("run_command", "Run command", .failed, nil, "a command", "Run command failed a command")
        ]
        for (index, (toolName, label, status, target, detail, line)) in expected.enumerated() {
            let step = AidenAgentStep(
                id: "tool-\(index)", order: index, kind: .tool, toolName: toolName,
                label: label, status: status, startedAt: 1_000, updatedAt: 2_000,
                finishedAt: status == .completed ? 2_000 : nil, contentOffset: 0, durationMs: nil,
                target: target, detail: detail, lineChanges: nil
            )
            XCTAssertEqual(AidenAgentActivityPresentation.line(for: step), line, toolName)
        }
    }

    func testModelCatalogHidesPresentationOnlyModelsWithoutDroppingTheirIdentity() throws {
        let catalog = try JSONDecoder().decode(
            AidenModelCatalog.self,
            from: Data(
                #"{"providers":[{"id":"google","label":"Google","models":[{"id":"gemini-pro","label":"Gemini Pro","hidden":true},{"id":"gemini-flash","label":"Gemini Flash"}]},{"id":"all-hidden","label":"Hidden","models":[{"id":"legacy","label":"Legacy","hidden":true}]}],"defaults":{"providerId":"google","modelId":"gemini-flash"}}"#.utf8
            )
        )

        XCTAssertEqual(catalog.providers.first?.models.map(\.id), ["gemini-pro", "gemini-flash"])
        XCTAssertEqual(catalog.visibleProviders.map(\.id), ["google"])
        XCTAssertEqual(catalog.visibleProviders.first?.models.map(\.id), ["gemini-flash"])
    }

    func testCustomModelOverridesPreserveImageAndVisibilityFlags() throws {
        let catalog = try JSONDecoder().decode(AidenModelCatalog.self, from: Data(
            #"{"providers":[{"id":"custom:tailnet","label":"Private","models":[{"id":"text","label":"Text","supportsImages":false},{"id":"vision","label":"Vision","supportsImages":true,"hidden":true}]}],"defaults":{}}"#.utf8
        ))
        XCTAssertFalse(try XCTUnwrap(catalog.providers.first?.models.first).acceptsImageInput)
        XCTAssertTrue(try XCTUnwrap(catalog.providers.first?.models.last).acceptsImageInput)
        XCTAssertEqual(catalog.visibleProviders.first?.models.map(\.id), ["text"])
    }

    func testCustomGLMEffortCatalogSupportsOffAndMaxWithoutInventingMedium() throws {
        let catalog = try JSONDecoder().decode(AidenModelCatalog.self, from: Data(
            #"{"providers":[{"id":"custom:private","label":"Private","models":[{"id":"glm","label":"GLM","thinkingLevels":["off","low","high","max"],"defaultThinkingLevel":"max","thinkingCanDisable":true}]}],"defaults":{}}"#.utf8
        ))
        let model = try XCTUnwrap(catalog.providers.first?.models.first)
        XCTAssertEqual(model.thinkingLevels, ["off", "low", "high", "max"])
        XCTAssertEqual(model.effectiveThinkingLevel, "max")
        XCTAssertEqual(model.thinkingLabel(for: "off"), "Off")
        XCTAssertFalse(model.thinkingLevels?.contains("medium") ?? true)
        let expanded = try JSONDecoder().decode(AidenModelCatalog.self, from: Data(
            #"{"providers":[{"id":"custom:private","label":"Private","models":[{"id":"all","label":"All","thinkingLevels":["off","low","medium","high","xhigh","max"],"defaultThinkingLevel":"xhigh","thinkingCanDisable":true},{"id":"subset","label":"Subset","thinkingLevels":["medium","xhigh","max"],"defaultThinkingLevel":"max","thinkingCanDisable":false}]}],"defaults":{}}"#.utf8
        ))
        let models = try XCTUnwrap(expanded.providers.first?.models)
        XCTAssertEqual(models[0].effectiveThinkingLevel, "xhigh")
        XCTAssertEqual(models[0].thinkingLabel(for: "medium"), "Medium")
        XCTAssertEqual(models[1].thinkingLevels, ["medium", "xhigh", "max"])
        XCTAssertEqual(models[1].effectiveThinkingLevel, "max")
        XCTAssertFalse(models[1].thinkingCanDisable ?? true)
    }

    func testModelCatalogPreservesThinkingDefaultAndRequiredThinkingPresentation() throws {
        let catalog = try JSONDecoder().decode(
            AidenModelCatalog.self,
            from: Data(
                #"{"providers":[{"id":"opencode-go","label":"OpenCode Go","models":[{"id":"ox-alpha-free","label":"Ox Alpha","supportsImages":false,"thinkingLevels":["low","high","max"],"defaultThinkingLevel":"high","thinkingCanDisable":false},{"id":"legacy","label":"Legacy","supportsImages":true,"thinkingLevels":["low","high"]}]}],"defaults":{}}"#.utf8
            )
        )

        let models = try XCTUnwrap(catalog.providers.first?.models)
        XCTAssertEqual(models[0].effectiveThinkingLevel, "high")
        XCTAssertEqual(models[0].thinkingLabel(for: "off"), "Hide")
        XCTAssertFalse(models[0].acceptsImageInput)
        XCTAssertTrue(models[1].acceptsImageInput)
        XCTAssertEqual(models[1].effectiveThinkingLevel, "high")
    }

    func testBotChatModelAuthorityPinsEachChatsPersistedPairInsteadOfCatalogDefaults() throws {
        let catalog = try JSONDecoder().decode(
            AidenModelCatalog.self,
            from: Data(
                #"{"providers":[{"id":"openai","label":"OpenAI","models":[{"id":"gpt-5.6","label":"GPT-5.6","thinkingLevels":["low","max"],"defaultThinkingLevel":"max"}]},{"id":"google","label":"Google","models":[{"id":"gemini-flash","label":"Gemini Flash"}]}],"defaults":{"providerId":"google","modelId":"gemini-flash"}}"#.utf8
            )
        )
        var chat = sampleChat()
        chat.botId = "bot-life-manager"

        let resolved = AidenChatModelAuthority.resolvedSelection(
            chat: chat,
            catalog: catalog,
            selectedProviderId: "google",
            selectedModelId: "gemini-flash",
            selectedThinkingLevel: "low"
        )
        let turn = AidenChatModelAuthority.turnSelection(
            chat: chat,
            selectedProviderId: "google",
            selectedModelId: "gemini-flash",
            selectedThinkingLevel: resolved.thinkingLevel
        )

        XCTAssertEqual(resolved.providerId, "openai")
        XCTAssertEqual(resolved.modelId, "gpt-5.6")
        XCTAssertEqual(resolved.thinkingLevel, "max")
        XCTAssertEqual(turn.providerId, "openai")
        XCTAssertEqual(turn.modelId, "gpt-5.6")
    }

    func testBotChatModelAuthorityNeverFallsBackWhenPersistedPairIsUnavailable() throws {
        let catalog = try JSONDecoder().decode(
            AidenModelCatalog.self,
            from: Data(
                #"{"providers":[{"id":"google","label":"Google","models":[{"id":"gemini-flash","label":"Gemini Flash"}]}],"defaults":{"providerId":"google","modelId":"gemini-flash"}}"#.utf8
            )
        )
        var chat = sampleChat()
        chat.botId = "bot-life-manager"
        chat.providerId = "saved-provider"
        chat.modelId = "saved-model"

        let resolved = AidenChatModelAuthority.resolvedSelection(
            chat: chat,
            catalog: catalog,
            selectedProviderId: "google",
            selectedModelId: "gemini-flash",
            selectedThinkingLevel: "high"
        )

        XCTAssertEqual(resolved.providerId, "saved-provider")
        XCTAssertEqual(resolved.modelId, "saved-model")
        XCTAssertNil(resolved.thinkingLevel)
    }

    func testBotChatModelAuthorityRemainsScopedToEachBotsSingleChat() throws {
        let catalog = try JSONDecoder().decode(
            AidenModelCatalog.self,
            from: Data(
                #"{"providers":[{"id":"openai","label":"OpenAI","models":[{"id":"gpt-5.6","label":"GPT-5.6"}]},{"id":"google","label":"Google","models":[{"id":"gemini-flash","label":"Gemini Flash"}]}],"defaults":{"providerId":"google","modelId":"gemini-flash"}}"#.utf8
            )
        )
        var firstChat = sampleChat()
        firstChat.botId = "bot-life-manager"
        firstChat.providerId = "openai"
        firstChat.modelId = "gpt-5.6"
        var secondChat = sampleChat()
        secondChat.botId = "bot-travel"
        secondChat.providerId = "google"
        secondChat.modelId = "gemini-flash"

        let firstSelection = AidenChatModelAuthority.resolvedSelection(
            chat: firstChat,
            catalog: catalog,
            selectedProviderId: secondChat.providerId,
            selectedModelId: secondChat.modelId,
            selectedThinkingLevel: nil
        )
        let secondSelection = AidenChatModelAuthority.resolvedSelection(
            chat: secondChat,
            catalog: catalog,
            selectedProviderId: firstChat.providerId,
            selectedModelId: firstChat.modelId,
            selectedThinkingLevel: nil
        )

        XCTAssertEqual(firstSelection.providerId, "openai")
        XCTAssertEqual(firstSelection.modelId, "gpt-5.6")
        XCTAssertEqual(secondSelection.providerId, "google")
        XCTAssertEqual(secondSelection.modelId, "gemini-flash")
    }

    func testWorkspaceChatModelAuthorityRetainsExistingCatalogFallbackBehavior() throws {
        let catalog = try JSONDecoder().decode(
            AidenModelCatalog.self,
            from: Data(
                #"{"providers":[{"id":"google","label":"Google","models":[{"id":"gemini-flash","label":"Gemini Flash"}]}],"defaults":{"providerId":"google","modelId":"gemini-flash"}}"#.utf8
            )
        )
        let chat = sampleChat()

        let resolved = AidenChatModelAuthority.resolvedSelection(
            chat: chat,
            catalog: catalog,
            selectedProviderId: "missing-provider",
            selectedModelId: "missing-model",
            selectedThinkingLevel: nil
        )
        let turn = AidenChatModelAuthority.turnSelection(
            chat: chat,
            selectedProviderId: resolved.providerId,
            selectedModelId: resolved.modelId,
            selectedThinkingLevel: resolved.thinkingLevel
        )

        XCTAssertEqual(resolved.providerId, "google")
        XCTAssertEqual(resolved.modelId, "gemini-flash")
        XCTAssertEqual(turn.providerId, "google")
        XCTAssertEqual(turn.modelId, "gemini-flash")
    }

    func testDesktopStartedAgentChatSaysWhichModelRepliesFromThisPhone() throws {
        // The Mac omits agent-backed providers from the phone's catalog.
        let catalog = try JSONDecoder().decode(
            AidenModelCatalog.self,
            from: Data(
                #"{"providers":[{"id":"google","label":"Google","models":[{"id":"gemini-flash","label":"Gemini Flash"}]}],"defaults":{"providerId":"google","modelId":"gemini-flash"}}"#.utf8
            )
        )
        var chat = sampleChat()
        chat.botId = nil
        chat.providerId = "antigravity"
        chat.modelId = "gemini-3.8-flash"

        let resolved = AidenChatModelAuthority.resolvedSelection(
            chat: chat,
            catalog: catalog,
            selectedProviderId: chat.providerId,
            selectedModelId: chat.modelId,
            selectedThinkingLevel: nil
        )
        XCTAssertEqual(resolved.providerId, "google")
        XCTAssertEqual(
            AidenChatModelAuthority.macOnlyAgentNotice(chat: chat, catalog: catalog, replyModelLabel: "Gemini Flash"),
            "This chat used Google Antigravity, which runs only on your computer. Replies from here use Gemini Flash."
        )
        XCTAssertEqual(
            AidenChatModelAuthority.macOnlyAgentNotice(chat: chat, catalog: catalog, replyModelLabel: nil),
            "This chat used Google Antigravity, which runs only on your computer. Choose a model for replies from here."
        )

        // A chat on a model this phone can use, or a Bot chat, says nothing.
        var ordinary = chat
        ordinary.providerId = "google"
        ordinary.modelId = "gemini-flash"
        XCTAssertNil(AidenChatModelAuthority.macOnlyAgentNotice(chat: ordinary, catalog: catalog, replyModelLabel: "Gemini Flash"))
        var bot = chat
        bot.botId = "bot-1"
        XCTAssertNil(AidenChatModelAuthority.macOnlyAgentNotice(chat: bot, catalog: catalog, replyModelLabel: "Gemini Flash"))
    }

    func testRememberedHostModelChoiceSeedsOnlyAChatWithoutItsOwnModel() throws {
        let catalog = try JSONDecoder().decode(
            AidenModelCatalog.self,
            from: Data(
                #"{"providers":[{"id":"google","label":"Google","models":[{"id":"gemini-flash","label":"Gemini Flash"}]},{"id":"openai","label":"OpenAI","models":[{"id":"gpt-5.6","label":"GPT-5.6","thinkingLevels":["low","medium","max"],"defaultThinkingLevel":"medium"},{"id":"gpt-hidden","label":"Hidden","hidden":true}]}],"defaults":{"providerId":"google","modelId":"gemini-flash"}}"#.utf8
            )
        )
        let rememberedChoice = AidenChatModelSelection(providerId: "openai", modelId: "gpt-5.6", thinkingLevel: "max")
        var newChat = sampleChat()
        newChat.botId = nil
        newChat.providerId = nil
        newChat.modelId = nil
        newChat.messages = []

        let seeded = AidenChatModelAuthority.resolvedSelection(
            chat: newChat,
            catalog: catalog,
            selectedProviderId: nil,
            selectedModelId: nil,
            selectedThinkingLevel: nil,
            remembered: rememberedChoice
        )
        XCTAssertEqual(seeded, rememberedChoice)

        let staleLevel = AidenChatModelAuthority.resolvedSelection(
            chat: newChat,
            catalog: catalog,
            selectedProviderId: nil,
            selectedModelId: nil,
            selectedThinkingLevel: nil,
            remembered: AidenChatModelSelection(providerId: "openai", modelId: "gpt-5.6", thinkingLevel: "ultra")
        )
        XCTAssertEqual(staleLevel.thinkingLevel, "medium")

        // A new chat the host gave its default pair still takes the remembered choice.
        var hostDefaultChat = newChat
        hostDefaultChat.providerId = "google"
        hostDefaultChat.modelId = "gemini-flash"
        XCTAssertEqual(
            AidenChatModelAuthority.resolvedSelection(
                chat: hostDefaultChat,
                catalog: catalog,
                selectedProviderId: "google",
                selectedModelId: "gemini-flash",
                selectedThinkingLevel: nil,
                remembered: rememberedChoice
            ),
            rememberedChoice
        )

        // A chat that already has messages keeps its own model, even when the
        // selection was seeded from the remembered choice before its
        // transcript arrived.
        var chat = sampleChat()
        chat.botId = nil
        chat.providerId = "google"
        chat.modelId = "gemini-flash"
        let own = AidenChatModelAuthority.resolvedSelection(
            chat: chat,
            catalog: catalog,
            selectedProviderId: "openai",
            selectedModelId: "gpt-5.6",
            selectedThinkingLevel: "max",
            remembered: rememberedChoice
        )
        XCTAssertEqual(own, AidenChatModelSelection(providerId: "google", modelId: "gemini-flash", thinkingLevel: nil))

        // A hidden model the chat already uses stays its model.
        var hiddenChat = chat
        hiddenChat.providerId = "openai"
        hiddenChat.modelId = "gpt-hidden"
        let hidden = AidenChatModelAuthority.resolvedSelection(
            chat: hiddenChat,
            catalog: catalog,
            selectedProviderId: "openai",
            selectedModelId: "gpt-hidden",
            selectedThinkingLevel: nil,
            remembered: AidenChatModelSelection(providerId: "google", modelId: "gemini-flash", thinkingLevel: nil)
        )
        XCTAssertEqual(hidden, AidenChatModelSelection(providerId: "openai", modelId: "gpt-hidden", thinkingLevel: nil))

        // A pick explicitly made in this chat still wins.
        let picked = AidenChatModelAuthority.resolvedSelection(
            chat: chat,
            catalog: catalog,
            selectedProviderId: "openai",
            selectedModelId: "gpt-5.6",
            selectedThinkingLevel: "low",
            hasExplicitSelection: true
        )
        XCTAssertEqual(picked, AidenChatModelSelection(providerId: "openai", modelId: "gpt-5.6", thinkingLevel: "low"))

        var botChat = chat
        botChat.botId = "bot-life-manager"
        let bot = AidenChatModelAuthority.resolvedSelection(
            chat: botChat,
            catalog: catalog,
            selectedProviderId: nil,
            selectedModelId: nil,
            selectedThinkingLevel: nil,
            remembered: rememberedChoice
        )
        XCTAssertEqual(bot.providerId, "google")
        XCTAssertEqual(bot.modelId, "gemini-flash")
    }

    func testRefreshedChatModelDoesNotDependOnRememberedDefaultOrCatalog() throws {
        let catalog = try JSONDecoder().decode(AidenModelCatalog.self, from: Data(
            #"{"providers":[{"id":"google","label":"Google","models":[{"id":"gemini-flash","label":"Gemini Flash"}]},{"id":"openai","label":"OpenAI","models":[{"id":"gpt-5.6","label":"GPT"},{"id":"gpt-hidden","label":"Hidden","hidden":true}]}],"defaults":{"providerId":"google","modelId":"gemini-flash"}}"#.utf8
        ))
        for modelID in ["gpt-5.6", "gpt-hidden"] {
            var chat = sampleChat()
            chat.botId = nil
            chat.providerId = "openai"
            chat.modelId = modelID
            for inventory in [catalog, nil] as [AidenModelCatalog?] {
                let resolved = AidenChatModelAuthority.resolvedSelection(
                    chat: chat, catalog: inventory,
                    selectedProviderId: "google", selectedModelId: "gemini-flash",
                    selectedThinkingLevel: "high"
                )
                XCTAssertEqual(resolved.providerId, "openai")
                XCTAssertEqual(resolved.modelId, modelID)
                XCTAssertNil(resolved.thinkingLevel, "the cached model's level cannot leak to the desktop's pick")
            }
        }
    }

    func testMissingOrHiddenRememberedModelFallsBackToChatPairThenHostDefaults() throws {
        let catalog = try JSONDecoder().decode(
            AidenModelCatalog.self,
            from: Data(
                #"{"providers":[{"id":"google","label":"Google","models":[{"id":"gemini-flash","label":"Gemini Flash"}]},{"id":"openai","label":"OpenAI","models":[{"id":"gpt-5.6","label":"GPT-5.6"},{"id":"gpt-hidden","label":"Hidden","hidden":true}]}],"defaults":{"providerId":"google","modelId":"gemini-flash"}}"#.utf8
            )
        )
        var chat = sampleChat()
        chat.botId = nil

        let hidden = AidenChatModelAuthority.resolvedSelection(
            chat: chat,
            catalog: catalog,
            selectedProviderId: "openai",
            selectedModelId: "gpt-5.6",
            selectedThinkingLevel: nil,
            remembered: AidenChatModelSelection(providerId: "openai", modelId: "gpt-hidden", thinkingLevel: nil)
        )
        XCTAssertEqual(hidden.providerId, "openai")
        XCTAssertEqual(hidden.modelId, "gpt-5.6")

        var newChat = chat
        newChat.providerId = nil
        newChat.modelId = nil
        newChat.messages = []
        let removed = AidenChatModelAuthority.resolvedSelection(
            chat: newChat,
            catalog: catalog,
            selectedProviderId: nil,
            selectedModelId: nil,
            selectedThinkingLevel: nil,
            remembered: AidenChatModelSelection(providerId: "anthropic", modelId: "claude", thinkingLevel: "high")
        )
        XCTAssertEqual(removed, AidenChatModelSelection(providerId: "google", modelId: "gemini-flash", thinkingLevel: nil))

        var chatWithRemovedModel = chat
        chatWithRemovedModel.providerId = "openai"
        chatWithRemovedModel.modelId = "removed-model"
        let providerFallback = AidenChatModelAuthority.resolvedSelection(
            chat: chatWithRemovedModel,
            catalog: catalog,
            selectedProviderId: "openai",
            selectedModelId: nil,
            selectedThinkingLevel: nil,
            remembered: AidenChatModelSelection(providerId: "anthropic", modelId: "claude", thinkingLevel: nil)
        )
        XCTAssertEqual(
            providerFallback,
            AidenChatModelSelection(providerId: "openai", modelId: "gpt-5.6", thinkingLevel: nil)
        )
    }

    func testModelPreferenceStoreKeepsOneChoicePerPairedHostAcrossRelaunch() throws {
        let suiteName = "AidenModelPreferenceStoreTests.\(UUID().uuidString)"
        let defaults = try XCTUnwrap(UserDefaults(suiteName: suiteName))
        defer { defaults.removePersistentDomain(forName: suiteName) }

        let store = AidenModelPreferenceStore(defaults: defaults)
        store.remember(AidenChatModelSelection(providerId: "openai", modelId: "gpt-5.6", thinkingLevel: "max"), for: "mac-a")
        store.remember(AidenChatModelSelection(providerId: "google", modelId: "gemini-flash", thinkingLevel: nil), for: "mac-b")
        store.remember(AidenChatModelSelection(providerId: nil, modelId: "orphan", thinkingLevel: nil), for: "mac-c")

        let relaunched = AidenModelPreferenceStore(defaults: defaults)
        XCTAssertEqual(
            relaunched.selection(for: "mac-a"),
            AidenChatModelSelection(providerId: "openai", modelId: "gpt-5.6", thinkingLevel: "max")
        )
        XCTAssertEqual(relaunched.selection(for: "mac-b")?.modelId, "gemini-flash")
        XCTAssertNil(relaunched.selection(for: "mac-c"))

        relaunched.purge(instanceID: "mac-a")
        let afterPurge = AidenModelPreferenceStore(defaults: defaults)
        XCTAssertNil(afterPurge.selection(for: "mac-a"))
        XCTAssertEqual(afterPurge.selection(for: "mac-b")?.providerId, "google")

        defaults.set(Data("{not json".utf8), forKey: "aiden.model-preference.v1")
        XCTAssertNil(AidenModelPreferenceStore(defaults: defaults).selection(for: "mac-b"))
    }

    func testModelPreferenceStoreKeepsEveryPersistedSnapshotWithinItsReadLimit() throws {
        let suiteName = "AidenModelPreferenceStoreBounds.\(UUID().uuidString)"
        let defaults = try XCTUnwrap(UserDefaults(suiteName: suiteName))
        defer { defaults.removePersistentDomain(forName: suiteName) }

        let store = AidenModelPreferenceStore(defaults: defaults)
        let providerId = String(repeating: "p", count: 256)
        let modelId = String(repeating: "m", count: 256)
        let hostIds = (0..<400).map { "mac-\($0)-" + String(repeating: "i", count: 240) }
        for hostId in hostIds {
            store.remember(
                AidenChatModelSelection(providerId: providerId, modelId: modelId, thinkingLevel: nil),
                for: hostId
            )
        }

        let persisted = try XCTUnwrap(defaults.data(forKey: "aiden.model-preference.v1"))
        XCTAssertLessThanOrEqual(persisted.count, 262_144)
        let relaunched = AidenModelPreferenceStore(defaults: defaults)
        XCTAssertEqual(relaunched.selection(for: hostIds[0])?.modelId, modelId)
        XCTAssertNil(relaunched.selection(for: hostIds[hostIds.count - 1]))
    }

    @MainActor
    func testStaleWorkspaceSelectionCannotRestorePreferenceAfterPairRemoval() async throws {
        let suiteName = "AidenModelPreferenceUnpair.\(UUID().uuidString)"
        let defaults = try XCTUnwrap(UserDefaults(suiteName: suiteName))
        defer { defaults.removePersistentDomain(forName: suiteName) }
        let store = AidenModelPreferenceStore(defaults: defaults)
        var coordinator: AidenRemoteCoordinator?
        let model = try await makeProgressLifecycleModel(
            mode: .denied,
            modelPreferenceStore: store,
            onCoordinator: { coordinator = $0 }
        )
        model.selectModel(providerId: "openai", modelId: "gpt-5.6", thinkingLevel: "max")
        XCTAssertEqual(store.selection(for: "instance-progress-lifecycle")?.modelId, "gpt-5.6")

        let liveCoordinator = try XCTUnwrap(coordinator)
        try liveCoordinator.installationStore.remove("instance-progress-lifecycle")
        store.purge(instanceID: "instance-progress-lifecycle")

        // A delayed composer callback can arrive while the async unpair cleanup
        // is still running. It must not recreate the entry after the purge.
        model.selectModel(providerId: "google", modelId: "gemini-flash", thinkingLevel: nil)
        XCTAssertNil(AidenModelPreferenceStore(defaults: defaults).selection(for: "instance-progress-lifecycle"))
    }

    @MainActor
    func testPickInAnExistingChatStaysWithThatChatAcrossReopeningAndLeavesTheNewChatDefault() async throws {
        let suiteName = "AidenModelPreferencePerChat.\(UUID().uuidString)"
        let defaults = try XCTUnwrap(UserDefaults(suiteName: suiteName))
        defer { defaults.removePersistentDomain(forName: suiteName) }
        let root = FileManager.default.temporaryDirectory.appending(path: "aiden-model-per-chat-\(UUID())")
        defer { try? FileManager.default.removeItem(at: root) }
        let store = AidenModelPreferenceStore(defaults: defaults)
        let newChatDefault = AidenChatModelSelection(providerId: "google", modelId: "gemini-flash", thinkingLevel: nil)
        store.remember(newChatDefault, for: "instance-progress-lifecycle")
        let catalog = #"{"providers":[{"id":"google","label":"Google","models":[{"id":"gemini-flash","label":"Gemini Flash"}]},{"id":"openai","label":"OpenAI","models":[{"id":"gpt-5.6","label":"GPT-5.6","thinkingLevels":["low","medium","max"],"defaultThinkingLevel":"medium"}]}],"defaults":{"providerId":"google","modelId":"gemini-flash"}}"#
        // An existing chat: it has messages and the Mac's record of its own model.
        let hostChat = #"{"id":"chat-progress-lifecycle","workspaceId":"workspace-1","title":"Progress lifecycle","providerId":"google","modelId":"gemini-flash","messages":[{"id":"message-1","role":"user","text":"Hello","createdAt":"2026-09-14T12:00:00Z"}],"createdAt":"2026-09-14T12:00:00Z","updatedAt":"2026-09-14T12:00:01Z","revision":"revision-1"}"#

        func open() async throws -> AidenChatViewModel {
            let model = try await makeProgressLifecycleModel(
                mode: .denied,
                cache: AidenChatCache(root: root),
                draftStore: AidenChatDraftStore(root: root.appending(path: "drafts")),
                modelPreferenceStore: AidenModelPreferenceStore(defaults: defaults)
            )
            AidenChatProgressLifecycleURLProtocol.setResponseOverride { request in
                let path = request.url?.path ?? ""
                if path.hasSuffix("/models") {
                    return (200, "application/json", Data(catalog.utf8))
                }
                if path == "/api/aiden/v1/chats/chat-progress-lifecycle" {
                    return (200, "application/json", Data(hostChat.utf8))
                }
                if request.httpMethod == "POST", path.hasSuffix("/turns") {
                    return (429, "application/json", Data(#"{"error":{"code":"rate_limited","message":"Slow down","requestId":"request-1","retryable":false}}"#.utf8))
                }
                return nil
            }
            await model.load(observeProgress: false)
            return model
        }

        let first = try await open()
        XCTAssertEqual(first.selectedModelId, "gemini-flash", "an existing chat opens on its own model")
        first.selectModel(providerId: "openai", modelId: "gpt-5.6", thinkingLevel: "max")
        XCTAssertEqual(
            AidenModelPreferenceStore(defaults: defaults).selection(for: "instance-progress-lifecycle"),
            newChatDefault,
            "a pick in an existing chat never changes the model new chats start with"
        )

        // Left without sending, the chat reopens on the pick.
        let reopened = try await open()
        XCTAssertEqual(reopened.selectedProviderId, "openai")
        XCTAssertEqual(reopened.selectedModelId, "gpt-5.6")
        XCTAssertEqual(reopened.selectedThinkingLevel, "max")

        // A send the Mac turns away keeps the pick for the next visit.
        reopened.draft = "Hello"
        XCTAssertTrue(reopened.canSend)
        await reopened.send()
        XCTAssertNotNil(reopened.presentedError)
        let afterRejection = try await open()
        XCTAssertEqual(afterRejection.selectedModelId, "gpt-5.6")
        XCTAssertEqual(afterRejection.selectedThinkingLevel, "max")
    }

    func testModelPreferenceStoreKeepsUnsentChatPicksUntilSentOrUnpaired() throws {
        let suiteName = "AidenModelPreferenceChatPicks.\(UUID().uuidString)"
        let defaults = try XCTUnwrap(UserDefaults(suiteName: suiteName))
        defer { defaults.removePersistentDomain(forName: suiteName) }
        let store = AidenModelPreferenceStore(defaults: defaults)
        let pick = AidenChatModelSelection(providerId: "openai", modelId: "gpt-5.6", thinkingLevel: "max")
        store.rememberChat(pick, for: "mac-a", chatID: "chat-a")
        store.rememberChat(
            AidenChatModelSelection(providerId: "google", modelId: "gemini-flash", thinkingLevel: nil),
            for: "mac-a",
            chatID: "chat-b"
        )

        let relaunched = AidenModelPreferenceStore(defaults: defaults)
        XCTAssertEqual(relaunched.chatSelection(for: "mac-a", chatID: "chat-a"), pick)
        XCTAssertNil(relaunched.selection(for: "mac-a"), "chat picks are not the new-chat default")
        XCTAssertNil(relaunched.chatSelection(for: "mac-b", chatID: "chat-a"))

        // The Mac accepted a send made with an older pick: the newer pick stays.
        relaunched.forgetChat(
            for: "mac-a",
            chatID: "chat-a",
            matching: AidenChatModelSelection(providerId: "openai", modelId: "gpt-5.6", thinkingLevel: "low")
        )
        XCTAssertEqual(AidenModelPreferenceStore(defaults: defaults).chatSelection(for: "mac-a", chatID: "chat-a"), pick)
        relaunched.forgetChat(for: "mac-a", chatID: "chat-a", matching: pick)
        XCTAssertNil(AidenModelPreferenceStore(defaults: defaults).chatSelection(for: "mac-a", chatID: "chat-a"))
        XCTAssertEqual(
            AidenModelPreferenceStore(defaults: defaults).chatSelection(for: "mac-a", chatID: "chat-b")?.modelId,
            "gemini-flash"
        )

        relaunched.purge(instanceID: "mac-a")
        XCTAssertNil(AidenModelPreferenceStore(defaults: defaults).chatSelection(for: "mac-a", chatID: "chat-b"))
    }

    func testModelCatalogKeepsNormalizedCustomProviderArtworkThroughVisibleProjection() throws {
        let catalog = try JSONDecoder().decode(
            AidenModelCatalog.self,
            from: Data(
                #"{"providers":[{"id":"custom:server","label":"Server","artwork":{"mimeType":"image/png","dataBase64":"iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mNk+A8AAQUBAScY42YAAAAASUVORK5CYII="},"models":[{"id":"chat","label":"Chat"}]}],"defaults":{}}"#.utf8
            )
        )

        XCTAssertEqual(catalog.visibleProviders.first?.artwork?.mimeType, "image/png")
        XCTAssertNotNil(catalog.visibleProviders.first?.artwork?.boundedPNGData)

        var oversizedHeader = Data(repeating: 0, count: 24)
        oversizedHeader.replaceSubrange(0..<8, with: [137, 80, 78, 71, 13, 10, 26, 10])
        oversizedHeader.replaceSubrange(12..<16, with: [73, 72, 68, 82])
        oversizedHeader.replaceSubrange(16..<20, with: [0, 0, 0, 65])
        oversizedHeader.replaceSubrange(20..<24, with: [0, 0, 0, 1])
        XCTAssertNil(
            AidenProviderArtwork(
                mimeType: "image/png",
                dataBase64: oversizedHeader.base64EncodedString()
            ).boundedPNGData
        )
    }

    func testRelativeTimestampUsesProductSpecificBoundaries() {
        let now = Date(timeIntervalSince1970: 2_000_000_000)
        XCTAssertEqual(AidenRelativeTimestamp.text(for: now, now: now), "just now")
        XCTAssertEqual(AidenRelativeTimestamp.text(for: now.addingTimeInterval(-59), now: now), "just now")
        XCTAssertEqual(AidenRelativeTimestamp.text(for: now.addingTimeInterval(-60), now: now), "1 min ago")
        XCTAssertEqual(AidenRelativeTimestamp.text(for: now.addingTimeInterval(-120), now: now), "2 mins ago")
        XCTAssertEqual(AidenRelativeTimestamp.text(for: now.addingTimeInterval(-3_600), now: now), "1 hr ago")
        XCTAssertEqual(AidenRelativeTimestamp.text(for: now.addingTimeInterval(-7_200), now: now), "2 hrs ago")
        XCTAssertEqual(AidenRelativeTimestamp.text(for: now.addingTimeInterval(-86_400), now: now), "1 day ago")
        XCTAssertEqual(AidenRelativeTimestamp.text(for: now.addingTimeInterval(-172_800), now: now), "2 days ago")
        XCTAssertEqual(AidenRelativeTimestamp.text(for: now.addingTimeInterval(30), now: now), "just now")
    }

    func testNewAgentPopoverOffersNoWorkspaceOnlyWhenTheMacHasAChatsHome() {
        XCTAssertEqual(
            AidenNewAgentChoice.available(noWorkspace: false),
            [.existingWorkspace, .newWorkspace, .scratchWorkspace]
        )
        XCTAssertEqual(
            AidenNewAgentChoice.available(noWorkspace: true),
            [.noWorkspace, .existingWorkspace, .newWorkspace, .scratchWorkspace]
        )
        XCTAssertTrue(AidenNewAgentChoice.allCases.allSatisfy { !$0.detail.isEmpty })
    }

    func testChatsWithoutAWorkspaceShareOneChatsSectionOnTheirHome() throws {
        let base = Date(timeIntervalSince1970: 1_000)
        func record(_ id: String, created: TimeInterval, noWorkspace: Bool = false) -> AidenWorkspace {
            AidenWorkspace(
                id: id,
                name: noWorkspace ? "No workspace" : id.capitalized,
                permission: .ask,
                hasFolder: true,
                isManagedWorktree: false,
                noWorkspace: noWorkspace,
                branchName: nil,
                repositoryName: nil,
                git: nil,
                createdAt: base.addingTimeInterval(created),
                updatedAt: base.addingTimeInterval(created),
                revision: "\(id)-r1"
            )
        }
        let workspaces = [
            record("project", created: 0),
            record("hidden-later", created: 30, noWorkspace: true),
            record("hidden-first", created: 10, noWorkspace: true),
        ]
        XCTAssertEqual(AidenNoWorkspace.home(in: workspaces)?.id, "hidden-first", "the oldest stands for the group")
        XCTAssertEqual(
            AidenNoWorkspace.home(in: workspaces + [record("default", created: 50, noWorkspace: true)])?.id,
            "default",
            "the long-lived default home wins"
        )
        XCTAssertEqual(AidenNoWorkspace.choices(workspaces).map(\.id), ["project"])
        // A scheduled task that already runs in a hidden folder keeps it as a choice while edited.
        XCTAssertEqual(
            AidenNoWorkspace.choices(workspaces, keeping: "hidden-later").map(\.id),
            ["project", "hidden-later"]
        )

        // A Mac before revision 51 marks nothing: every workspace stays its own section.
        XCTAssertNil(AidenNoWorkspace.home(in: [record("project", created: 0)]))

        // An older build could archive a "No workspace" record; the Chats group has no Unarchive,
        // so that flag is ignored and its chats stay listed. Archived projects stay archived.
        XCTAssertEqual(
            AidenNoWorkspace.unarchived(workspaces, archivedIDs: ["hidden-first", "project"]).map(\.id),
            ["hidden-later", "hidden-first"]
        )

        // A link or Shortcut that remembers a hidden folder on a Mac that isn't the active one
        // finds the Chats entry through the catalog; other ids are left as they are.
        let catalog = [
            AidenIntentWorkspaceRecord(id: "hidden-first", instanceId: "other", name: "Chats",
                                       groupedIDs: ["hidden-first", "hidden-later"]),
            AidenIntentWorkspaceRecord(id: "project", instanceId: "other", name: "Project"),
        ]
        XCTAssertEqual(AidenIntentWorkspaceRecord.listedID(for: "hidden-later", in: catalog), "hidden-first")
        XCTAssertEqual(AidenIntentWorkspaceRecord.listedID(for: "project", in: catalog), "project")
        XCTAssertEqual(AidenIntentWorkspaceRecord.listedID(for: "gone", in: catalog), "gone")
        // A catalog saved by an older build has no grouped ids and still decodes.
        let older = try JSONDecoder().decode(
            AidenIntentWorkspaceRecord.self,
            from: Data(#"{"id":"default","instanceId":"other","name":"No workspace"}"#.utf8)
        )
        XCTAssertNil(older.groupedIDs)

        let chatWorkspaceIDs = ["hidden-later", "project", "hidden-new"]
        XCTAssertEqual(
            AidenNoWorkspace.unlistedWorkspaceIDs(chatWorkspaceIDs: chatWorkspaceIDs, in: workspaces, alreadyReRead: []),
            ["hidden-new"]
        )
        XCTAssertEqual(
            AidenNoWorkspace.unlistedWorkspaceIDs(chatWorkspaceIDs: chatWorkspaceIDs, in: workspaces, alreadyReRead: ["hidden-new"]),
            []
        )
        let reRead = workspaces + [record("hidden-new", created: 60, noWorkspace: true)]
        XCTAssertEqual(
            AidenNoWorkspace.unlistedWorkspaceIDs(chatWorkspaceIDs: chatWorkspaceIDs, in: reRead, alreadyReRead: []),
            []
        )
    }

    func testProviderIconResolverMatchesDesktopAliasesAndFallbackRules() {
        XCTAssertEqual(AidenProviderIconResolver.slug(providerID: "azure"), "azure-openai-responses")
        XCTAssertEqual(AidenProviderIconResolver.slug(providerID: "openai"), "openai")
        XCTAssertEqual(AidenProviderIconResolver.slug(providerID: "tailscale"), "tailscale")
        XCTAssertEqual(AidenProviderIconResolver.slug(providerID: "concentrate"), "concentrate")
        XCTAssertEqual(AidenProviderIconResolver.slug(providerID: "gemini"), "google")
        XCTAssertEqual(AidenProviderIconResolver.slug(providerID: "moonshot"), "moonshotai")
        XCTAssertEqual(
            AidenProviderIconResolver.slug(providerID: "anthropic", modelID: "claude-sonnet-4"),
            "claude"
        )
        XCTAssertEqual(
            AidenProviderIconResolver.slug(providerID: "xai", modelID: "grok-4-fast"),
            "grok"
        )
        XCTAssertEqual(AidenProviderIconResolver.slug(providerID: "custom:lmstudio-2"), "lmstudio")
        XCTAssertEqual(AidenProviderIconResolver.slug(providerID: "custom:ollama-42"), "ollama")
        // A desktop-started Google Antigravity chat shows its own mark, not a "G" monogram.
        XCTAssertEqual(AidenProviderIconResolver.slug(providerID: "antigravity"), "antigravity")
        for slug in AidenProviderIconResolver.supportedSlugs {
            XCTAssertNotNil(UIImage(named: "ProviderLogo-\(slug)"), "\(slug) needs a bundled logo")
        }
        XCTAssertNil(AidenProviderIconResolver.slug(providerID: "custom:lmstudio-1"))
        XCTAssertNil(AidenProviderIconResolver.slug(providerID: "future-provider"))
    }

    func testMessageCopyKeepsOriginalMarkdownAndSkipsEmptyMessages() {
        let assistant = AidenChatMessage(
            id: "assistant-1",
            role: .assistant,
            text: "## Result\n\nUse `xcodebuild test`.",
            createdAt: Date(timeIntervalSince1970: 1)
        )
        let user = AidenChatMessage(
            id: "user-1",
            role: .user,
            text: "Please test it",
            createdAt: Date(timeIntervalSince1970: 2)
        )
        let emptyAssistant = AidenChatMessage(
            id: "assistant-2",
            role: .assistant,
            text: "",
            createdAt: Date(timeIntervalSince1970: 3)
        )

        XCTAssertEqual(
            AidenMessageActionContent.copyText(for: assistant),
            "## Result\n\nUse `xcodebuild test`."
        )
        XCTAssertEqual(AidenMessageActionContent.copyText(for: user), "Please test it")
        XCTAssertNil(AidenMessageActionContent.copyText(for: emptyAssistant))
    }

    private func polishTimeline(
        status: AidenGenerationTimelineStatus,
        startedAt: Double,
        finishedAt: Double?
    ) -> AidenGenerationTimeline {
        AidenGenerationTimeline(
            version: 3,
            generationId: "stream-polish",
            status: status,
            startedAt: startedAt,
            finishedAt: finishedAt,
            steps: []
        )
    }

    func testWorkedForUsesTheMacTimelineOnlyForCompletedAssistantTurns() {
        let start = 1_787_079_660_000.0
        func assistant(_ timeline: AidenGenerationTimeline?) -> AidenChatMessage {
            AidenChatMessage(id: "a", role: .assistant, text: "Done", timeline: timeline, createdAt: Date(timeIntervalSince1970: 1))
        }

        XCTAssertEqual(
            AidenTurnElapsed.workedForLabel(for: assistant(polishTimeline(status: .completed, startedAt: start, finishedAt: start + 65_400))),
            "Worked for 1m 5s"
        )
        XCTAssertEqual(
            AidenTurnElapsed.workedForLabel(for: assistant(polishTimeline(status: .completed, startedAt: start, finishedAt: start + 42_900))),
            "Worked for 42s"
        )
        XCTAssertEqual(
            AidenTurnElapsed.workedForLabel(for: assistant(polishTimeline(status: .completed, startedAt: start, finishedAt: start + 3_780_000))),
            "Worked for 1h 3m"
        )
        // Running, failed, cancelled, legacy (no timeline), inverted clocks and
        // user turns never claim a completed duration.
        XCTAssertNil(AidenTurnElapsed.workedForLabel(for: assistant(polishTimeline(status: .running, startedAt: start, finishedAt: nil))))
        XCTAssertNil(AidenTurnElapsed.workedForLabel(for: assistant(polishTimeline(status: .failed, startedAt: start, finishedAt: start + 5_000))))
        XCTAssertNil(AidenTurnElapsed.workedForLabel(for: assistant(polishTimeline(status: .cancelled, startedAt: start, finishedAt: start + 5_000))))
        XCTAssertNil(AidenTurnElapsed.workedForLabel(for: assistant(nil)))
        XCTAssertNil(AidenTurnElapsed.workedForLabel(for: assistant(polishTimeline(status: .completed, startedAt: start, finishedAt: start - 1))))
        XCTAssertNil(AidenTurnElapsed.workedForLabel(for: AidenChatMessage(
            id: "u", role: .user, text: "Hi",
            timeline: polishTimeline(status: .completed, startedAt: start, finishedAt: start + 5_000),
            createdAt: Date(timeIntervalSince1970: 1)
        )))
    }

    /// Footers are hidden until a message is tapped. A second tap, or a tap
    /// anywhere else, hides it; one message shows its footer at a time.
    func testAMessageFooterShowsOnTapOneAtATime() {
        let start = Date(timeIntervalSince1970: 1_000)
        var reveal = AidenMessageFooterReveal()
        XCTAssertNil(reveal.shownID, "every footer starts hidden")
        XCTAssertFalse(reveal.shows("u"))
        XCTAssertFalse(reveal.shows("a"))

        reveal.tapMessage("u", at: start)
        XCTAssertTrue(reveal.shows("u"), "a tap on a message shows its footer")
        XCTAssertFalse(reveal.shows("a"))

        // The transcript's own recogniser sees the same tap, a beat later; it
        // must not hide the footer the tap just showed.
        reveal.tapTranscript(at: start.addingTimeInterval(0.05))
        XCTAssertTrue(reveal.shows("u"), "the same tap reaching the transcript leaves the footer")

        reveal.tapMessage("a", at: start.addingTimeInterval(2))
        XCTAssertTrue(reveal.shows("a"), "a tap on another message moves the footer there")
        XCTAssertFalse(reveal.shows("u"), "only one message shows its footer at a time")

        reveal.tapMessage("a", at: start.addingTimeInterval(4))
        XCTAssertNil(reveal.shownID, "a second tap on the same message hides it")

        reveal.tapMessage("a", at: start.addingTimeInterval(6))
        reveal.tapTranscript(at: start.addingTimeInterval(8))
        XCTAssertNil(reveal.shownID, "a tap anywhere else in the transcript hides it")

        // A tap on the shown footer's own buttons keeps it up.
        reveal.tapMessage("a", at: start.addingTimeInterval(10))
        reveal.touchFooter(at: start.addingTimeInterval(12))
        reveal.tapTranscript(at: start.addingTimeInterval(12.05))
        XCTAssertTrue(reveal.shows("a"), "Copy or Read Aloud in the footer doesn't hide it")
        // The transcript tap may arrive first, before the footer's.
        reveal.tapTranscript(at: start.addingTimeInterval(14))
        XCTAssertNil(reveal.shownID)
        reveal.tapMessage("u", at: start.addingTimeInterval(16))
        XCTAssertTrue(reveal.shows("u"))
    }

    /// The footer's own Copy and Read Aloud never toggle it, whichever order
    /// the footer's tap and a message tap from the same touch arrive in.
    func testATapOnTheFootersOwnButtonsLeavesItAsItWas() {
        let start = Date(timeIntervalSince1970: 2_000)
        func at(_ seconds: TimeInterval) -> Date { start.addingTimeInterval(seconds) }
        var reveal = AidenMessageFooterReveal()
        reveal.tapMessage("a", at: at(0))

        // Copy: the footer's tap first, then a message tap from the same touch.
        reveal.touchFooter(at: at(2))
        reveal.tapMessage("a", at: at(2.01))
        reveal.tapTranscript(at: at(2.06))
        XCTAssertTrue(reveal.shows("a"), "Copy hid the footer")

        // The other order.
        reveal.tapMessage("a", at: at(4))
        reveal.touchFooter(at: at(4.01))
        reveal.tapTranscript(at: at(4.06))
        XCTAssertTrue(reveal.shows("a"), "Copy hid the footer")

        // Stop on a footer that showed only for playback leaves it hidden after.
        reveal.tapTranscript(at: at(6))
        XCTAssertTrue(reveal.shows("a", readingAloud: true))
        reveal.touchFooter(at: at(8))
        reveal.tapMessage("a", at: at(8.01))
        XCTAssertFalse(reveal.shows("a", readingAloud: false), "Stop left the footer shown after playback")

        // A real second tap on the message, after Copy, still hides it.
        reveal.tapMessage("a", at: at(10))
        reveal.touchFooter(at: at(11))
        XCTAssertTrue(reveal.shows("a"))
        reveal.tapMessage("a", at: at(12))
        XCTAssertNil(reveal.shownID)
    }

    /// Only the footer's own touch keeps its transcript tap from hiding it. A
    /// separate tap on empty transcript right after Copy, inside `sameTap`,
    /// still hides the footer.
    func testATapOnEmptyTranscriptRightAfterCopyStillHidesTheFooter() {
        let start = Date(timeIntervalSince1970: 3_000)
        func at(_ seconds: TimeInterval) -> Date { start.addingTimeInterval(seconds) }
        var reveal = AidenMessageFooterReveal()
        reveal.tapMessage("a", at: at(0))
        reveal.tapTranscript(at: at(0.05))
        XCTAssertTrue(reveal.shows("a"))

        // Copy: the transcript tap from that touch leaves the footer.
        reveal.touchFooter(at: at(2))
        reveal.tapTranscript(at: at(2.05))
        XCTAssertTrue(reveal.shows("a"), "Copy hid the footer")
        // A second touch, on empty transcript, 150 ms after Copy.
        reveal.tapTranscript(at: at(2.15))
        XCTAssertNil(reveal.shownID, "A tap right after Copy was taken for Copy's own")

        // The same after a message tap that shows the footer.
        reveal.tapMessage("a", at: at(4))
        reveal.tapTranscript(at: at(4.05))
        XCTAssertTrue(reveal.shows("a"))
        reveal.tapTranscript(at: at(4.2))
        XCTAssertNil(reveal.shownID, "A tap right after showing the footer was taken for the message's own")
    }

    /// A reply being read aloud keeps its footer, so Stop stays in reach.
    func testAMessageReadingAloudKeepsItsFooter() {
        var reveal = AidenMessageFooterReveal()
        XCTAssertTrue(reveal.shows("a", readingAloud: true))
        reveal.tapMessage("u")
        XCTAssertTrue(reveal.shows("a", readingAloud: true), "showing another footer leaves the reading one up")
        reveal.tapTranscript(at: .distantFuture)
        XCTAssertTrue(reveal.shows("a", readingAloud: true), "a tap elsewhere leaves the reading one up")
        XCTAssertFalse(reveal.shows("a", readingAloud: false))
    }

    /// The hidden footer takes no room; a tap, or Read Aloud, gives it its row.
    @MainActor
    func testAHiddenFooterTakesNoRoomUntilTappedOrReadingAloud() {
        let message = AidenChatMessage(
            id: "a", role: .assistant, text: "Here is what changed.",
            timeline: polishTimeline(status: .completed, startedAt: 1_000_000, finishedAt: 1_042_000),
            createdAt: Date()
        )
        func height(revealed: Bool, readingAloud: Bool) -> CGFloat {
            let view = AidenMessageView(
                message: message,
                presentationStyle: .workspace,
                loadAttachmentImage: { _ in nil },
                readAloudAction: {},
                readAloudActive: readingAloud,
                footerRevealed: revealed
            )
            .environment(AidenHapticCenter())
            return UIHostingController(rootView: view)
                .sizeThatFits(in: CGSize(width: 390, height: CGFloat.greatestFiniteMagnitude)).height
        }
        let hidden = height(revealed: false, readingAloud: false)
        let shown = height(revealed: true, readingAloud: false)
        XCTAssertGreaterThanOrEqual(
            shown - hidden, AidenMessageFooter.minimumHeight,
            "the footer is hidden by default and a tap gives it its row"
        )
        XCTAssertEqual(height(revealed: false, readingAloud: true), shown, accuracy: 0.5, "Read Aloud keeps the footer shown")
    }

    /// Main's "By voice" mark (revision 60) sits outside the tap-revealed
    /// footer: it shows under a message Aiden Live sent without a tap, and
    /// a typed message, or a reply marked as voice, gets no row for it.
    @MainActor
    func testTheByVoiceMarkShowsWithoutATapWhileTheFooterIsHidden() {
        func height(_ message: AidenChatMessage) -> CGFloat {
            let view = AidenMessageView(
                message: message,
                presentationStyle: .workspace,
                loadAttachmentImage: { _ in nil },
                footerRevealed: false
            )
            .environment(AidenHapticCenter())
            return UIHostingController(rootView: view)
                .sizeThatFits(in: CGSize(width: 390, height: CGFloat.greatestFiniteMagnitude)).height
        }
        let sent = Date()
        let byVoice = AidenChatMessage(id: "v", role: .user, text: "Check the build.", inputSource: "voice", createdAt: sent)
        let typed = AidenChatMessage(id: "t", role: .user, text: "Check the build.", createdAt: sent)
        XCTAssertTrue(byVoice.isByVoice)
        XCTAssertGreaterThan(height(byVoice) - height(typed), 8, "the mark takes its own row with the footer hidden")

        let reply = AidenChatMessage(id: "a", role: .assistant, text: "Done.", inputSource: "voice", createdAt: sent)
        let plainReply = AidenChatMessage(id: "a", role: .assistant, text: "Done.", createdAt: sent)
        XCTAssertFalse(reply.isByVoice)
        XCTAssertEqual(height(reply), height(plainReply), accuracy: 0.5, "a reply never shows the mark")
    }

    /// VoiceOver hears the footer's time and "Worked for" as the message's
    /// value, and reaches Copy and Read Aloud as actions, with no tap.
    func testVoiceOverReachesTheFooterWithoutATap() {
        let sent = Date(timeIntervalSince1970: 1_787_079_660)
        let reply = AidenChatMessage(
            id: "a", role: .assistant, text: "Done",
            timeline: polishTimeline(status: .completed, startedAt: 1_787_079_660_000, finishedAt: 1_787_079_702_000),
            createdAt: sent
        )
        XCTAssertEqual(
            AidenMessageFooterAccessibility.value(for: reply),
            AidenMessageTimestamp.accessibilityLabel(for: sent) + ", Worked for 42s"
        )
        let question = AidenChatMessage(id: "u", role: .user, text: "Hi", createdAt: sent)
        XCTAssertEqual(
            AidenMessageFooterAccessibility.value(for: question),
            AidenMessageTimestamp.accessibilityLabel(for: sent)
        )
        XCTAssertTrue(AidenMessageFooterAccessibility.value(for: question).hasPrefix("Sent"))

        let readable = AidenMessageAccessibilityAction.actions(
            canCopy: true, canAskAbout: true, canReadAloud: true, readAloudActive: false
        )
        XCTAssertEqual(readable, [.copy, .selectText, .askAbout, .readAloud])
        XCTAssertEqual(
            readable.map { $0.title(role: .assistant) },
            ["Copy response", "Select text", "Ask about this", "Read response aloud"]
        )
        let reading = AidenMessageAccessibilityAction.actions(
            canCopy: true, canAskAbout: false, canReadAloud: true, readAloudActive: true
        )
        XCTAssertEqual(reading.map { $0.title(role: .assistant) }, ["Copy response", "Select text", "Stop reading aloud"])
        XCTAssertEqual(
            AidenMessageAccessibilityAction.actions(canCopy: true, canAskAbout: false, canReadAloud: false, readAloudActive: false)
                .map { $0.title(role: .user) },
            ["Copy message", "Select text"]
        )
    }

    func testLiveWorkingTimerStartsAtTheTimelineOrTheTurnsUserMessage() {
        let userSent = Date(timeIntervalSince1970: 1_000)
        let messages = [
            AidenChatMessage(id: "u0", role: .user, text: "Earlier", createdAt: Date(timeIntervalSince1970: 10)),
            AidenChatMessage(id: "a0", role: .assistant, text: "Reply", createdAt: Date(timeIntervalSince1970: 20)),
            AidenChatMessage(id: "u1", role: .user, text: "Now", createdAt: userSent),
        ]
        XCTAssertEqual(AidenTurnElapsed.liveStart(timeline: nil, messages: messages), userSent)
        let timeline = polishTimeline(status: .running, startedAt: 1_002_000, finishedAt: nil)
        let timelineStart = AidenTurnElapsed.liveStart(timeline: timeline, messages: messages)
        XCTAssertEqual(timelineStart, Date(timeIntervalSince1970: 1_002))
        XCTAssertNil(AidenTurnElapsed.liveStart(timeline: nil, messages: []))

        XCTAssertEqual(
            AidenTurnElapsed.workingLabel(since: userSent, now: userSent.addingTimeInterval(125.7)),
            "Working for 2m 5s"
        )
        // A Mac clock ahead of the phone clamps instead of counting negative time.
        XCTAssertEqual(
            AidenTurnElapsed.workingLabel(since: userSent, now: userSent.addingTimeInterval(-4)),
            "Working for 0s"
        )
    }

    func testMessageTimestampShowsTimeTodayThenYesterdayThenDate() throws {
        var calendar = Calendar(identifier: .gregorian)
        calendar.timeZone = try XCTUnwrap(TimeZone(identifier: "UTC"))
        let locale = Locale(identifier: "en_US")
        let now = try XCTUnwrap(calendar.date(from: DateComponents(year: 2026, month: 9, day: 27, hour: 18, minute: 30)))
        let today = try XCTUnwrap(calendar.date(from: DateComponents(year: 2026, month: 9, day: 27, hour: 15, minute: 4)))
        let yesterday = try XCTUnwrap(calendar.date(from: DateComponents(year: 2026, month: 9, day: 26, hour: 9, minute: 5)))
        let earlier = try XCTUnwrap(calendar.date(from: DateComponents(year: 2026, month: 9, day: 3, hour: 9, minute: 5)))
        let lastYear = try XCTUnwrap(calendar.date(from: DateComponents(year: 2025, month: 12, day: 31, hour: 9, minute: 5)))

        let todayLabel = AidenMessageTimestamp.label(for: today, now: now, calendar: calendar, locale: locale)
        XCTAssertTrue(todayLabel.contains("3:04"), todayLabel)
        XCTAssertFalse(todayLabel.contains("Sep"), todayLabel)

        let yesterdayLabel = AidenMessageTimestamp.label(for: yesterday, now: now, calendar: calendar, locale: locale)
        XCTAssertTrue(yesterdayLabel.hasPrefix("Yesterday "), yesterdayLabel)
        XCTAssertTrue(yesterdayLabel.contains("9:05"), yesterdayLabel)

        let earlierLabel = AidenMessageTimestamp.label(for: earlier, now: now, calendar: calendar, locale: locale)
        XCTAssertTrue(earlierLabel.contains("Sep 3"), earlierLabel)
        XCTAssertFalse(earlierLabel.contains("2026"), earlierLabel)

        let lastYearLabel = AidenMessageTimestamp.label(for: lastYear, now: now, calendar: calendar, locale: locale)
        XCTAssertTrue(lastYearLabel.contains("2025"), lastYearLabel)
    }

    func testAskAboutQuotesSelectionAfterTheExistingDraft() {
        XCTAssertEqual(
            AidenSelectionQuote.draft(quoting: "  Use the cache.\n\nThen retry.  \n", into: ""),
            "> Use the cache.\n>\n> Then retry.\n\n"
        )
        XCTAssertEqual(
            AidenSelectionQuote.draft(quoting: "retry budget", into: "Question one\n\n"),
            "Question one\n\n> retry budget\n\n"
        )
        XCTAssertNil(AidenSelectionQuote.draft(quoting: " \n\t", into: "Keep me"))

        let long = String(repeating: "a", count: AidenSelectionQuote.maximumQuotedCharacters + 50)
        let bounded = AidenSelectionQuote.draft(quoting: long, into: "")
        XCTAssertEqual(bounded?.count, 2 + AidenSelectionQuote.maximumQuotedCharacters + 1 + 2)
        XCTAssertEqual(bounded?.hasSuffix("…\n\n"), true)
    }

    func testSelectableTextFlattensAssistantMarkdownButKeepsUserText() {
        let assistant = AidenChatMessage(id: "a", role: .assistant, text: "## Plan\n\nUse **bold** words.", createdAt: Date(timeIntervalSince1970: 1))
        let flattened = AidenSelectionQuote.selectableText(for: assistant, visibleText: assistant.text)
        XCTAssertFalse(flattened.contains("**"), flattened)
        XCTAssertFalse(flattened.contains("##"), flattened)
        XCTAssertTrue(flattened.contains("Use bold words."), flattened)

        let user = AidenChatMessage(id: "u", role: .user, text: "**literal**", createdAt: Date(timeIntervalSince1970: 1))
        XCTAssertEqual(AidenSelectionQuote.selectableText(for: user, visibleText: user.text), "**literal**")
    }

    func testBotReplyKeepsOnlyPostToolFinalTextVisible() {
        let progress = "Checking the workspace 🍎\n\nI found the destination.\n\n"
        let final = "## Done\n\nThe repository is ready."
        let timeline = AidenGenerationTimeline(
            version: 3,
            generationId: "stream-1",
            status: .completed,
            startedAt: 1_000,
            finishedAt: 2_000,
            steps: [
                AidenAgentStep(
                    id: "tool-1", order: 0, kind: .tool, toolName: "list_dir",
                    label: "List directory", status: .completed,
                    startedAt: 1_000, updatedAt: 1_500, finishedAt: 1_500,
                    contentOffset: 0, durationMs: nil, target: nil,
                    detail: nil, lineChanges: nil
                ),
                AidenAgentStep(
                    id: "tool-2", order: 1, kind: .tool, toolName: "run_command",
                    label: "Run command", status: .completed,
                    startedAt: 1_500, updatedAt: 2_000, finishedAt: 2_000,
                    contentOffset: progress.utf16.count, durationMs: nil, target: nil,
                    detail: "Clone repository", lineChanges: nil
                )
            ]
        )

        let projection = AidenBotReplyProjection.resolve(
            text: progress + final,
            timeline: timeline,
            isActive: false
        )

        XCTAssertEqual(projection.progressText, progress.trimmingCharacters(in: .whitespacesAndNewlines))
        XCTAssertEqual(projection.finalText, final)

        let message = AidenChatMessage(
            id: "assistant-bot",
            role: .assistant,
            text: progress + final,
            timeline: timeline,
            createdAt: Date(timeIntervalSince1970: 1)
        )
        XCTAssertEqual(
            AidenMessageActionContent.copyText(for: message, presentationStyle: .botMessages),
            final
        )
        XCTAssertEqual(
            AidenMessageActionContent.copyText(for: message, presentationStyle: .workspace),
            progress + final
        )
    }

    func testActiveBotReplyCollapsesAndDeduplicatesProgressUntilTerminal() {
        let repeated = "Locating the workspace.\n\nLocating   the workspace.\n\nRunning the clone."
        let projection = AidenBotReplyProjection.resolve(
            text: repeated,
            timeline: nil,
            isActive: true
        )

        XCTAssertEqual(projection.finalText, "")
        XCTAssertEqual(projection.progressText, "Locating the workspace.\n\nRunning the clone.")
    }

    func testBotReplyWithoutToolActivityRemainsAVisibleFinalAnswer() {
        let timeline = AidenGenerationTimeline(
            version: 3,
            generationId: "stream-plain",
            status: .completed,
            startedAt: 1_000,
            finishedAt: 1_100,
            steps: []
        )
        let projection = AidenBotReplyProjection.resolve(
            text: "A direct answer.",
            timeline: timeline,
            isActive: false
        )

        XCTAssertEqual(projection.finalText, "A direct answer.")
        XCTAssertEqual(projection.progressText, "")
    }

    func testMarkdownDocumentParsesHeadingsListsAndInlineEmphasis() {
        let markdown = """
        I'll explore the repository to understand what it is.

        ## Long Live Kodak 📷

        - **Film Frame Editor** — adjustable parameters
        - `Batch processing` and export
        """

        let plainText = AidenMarkdownDocument.plainText(from: markdown)
        XCTAssertTrue(plainText.hasPrefix("I'll explore"))
        XCTAssertTrue(plainText.contains("Long Live Kodak 📷"))
        XCTAssertTrue(plainText.contains("Film Frame Editor — adjustable parameters"))
        XCTAssertTrue(plainText.contains("Batch processing and export"))
        XCTAssertFalse(plainText.contains("##"))
        XCTAssertFalse(plainText.contains("**"))
        XCTAssertFalse(plainText.contains("`"))
    }

    func testMarkdownRenderingPolicyBoundsCharactersAndCrossPlatformLineBreaks() {
        XCTAssertNil(AidenMarkdownRenderingPolicy.fallbackReason(
            for: String(repeating: "a", count: AidenMarkdownRenderingPolicy.maximumCharacterCount)
        ))
        XCTAssertEqual(
            AidenMarkdownRenderingPolicy.fallbackReason(
                for: String(repeating: "a", count: AidenMarkdownRenderingPolicy.maximumCharacterCount + 1)
            ),
            .tooManyCharacters
        )

        let allowedLines = Array(
            repeating: "line",
            count: AidenMarkdownRenderingPolicy.maximumLineCount
        ).joined(separator: "\r\n")
        XCTAssertNil(AidenMarkdownRenderingPolicy.fallbackReason(for: allowedLines))
        XCTAssertEqual(
            AidenMarkdownRenderingPolicy.fallbackReason(for: allowedLines + "\u{2028}overflow"),
            .tooManyLines
        )
    }

    /// A transcript link is underlined in every theme, so it reads as a link even
    /// where the accent sits close to the body text. Body text isn't underlined.
    func testATranscriptLinkIsUnderlinedInEveryThemeAndBodyTextIsNot() {
        for preset in AidenThemePresetID.allCases {
            for scheme in [ColorScheme.light, .dark] {
                let theme = MarkdownUI.Theme.aidenChat(
                    colorScheme: scheme,
                    palette: AidenThemeCatalog.palette(preset: preset, scheme: scheme)
                )
                var link = AttributeContainer()
                theme.link._collectAttributes(in: &link)
                XCTAssertEqual(link.underlineStyle, .single, "\(preset) \(scheme)")
                var body = AttributeContainer()
                theme.text._collectAttributes(in: &body)
                XCTAssertNil(body.underlineStyle, "\(preset) \(scheme)")
            }
        }
    }

    @MainActor
    func testMarkdownViewRendersBlockContentAtTheFullProposedWidth() throws {
        let renderer = ImageRenderer(content: AidenMarkdownView(content: """
        ## Heading

        - First item
        - Second item
        """).frame(width: 320))
        renderer.scale = 1

        let image = try XCTUnwrap(renderer.uiImage)
        XCTAssertEqual(image.size.width, 320, accuracy: 0.5)
        XCTAssertGreaterThan(try XCTUnwrap(image.pngData()).count, 1_000)
    }

    @MainActor
    func testUserTextStaysContentSizedWhileAssistantMarkdownUsesTranscriptWidth() {
        let userHost = UIHostingController(rootView: AidenMessageTextView(
            role: .user,
            content: "Short prompt"
        ))
        let assistantHost = UIHostingController(rootView: AidenMessageTextView(
            role: .assistant,
            content: "A short reply"
        ))
        let proposal = CGSize(width: 320, height: 1_000)

        let userSize = userHost.sizeThatFits(in: proposal)
        let assistantSize = assistantHost.sizeThatFits(in: proposal)

        XCTAssertLessThan(userSize.width, 200)
        XCTAssertEqual(assistantSize.width, proposal.width, accuracy: 0.5)
    }

    @MainActor
    func testAssistantMarkdownKeepsTheFirstGlyphInsideItsRenderedBounds() throws {
        let renderer = ImageRenderer(content: AidenMessageTextView(
            role: .assistant,
            content: "Sounds good — the first letter must remain visible."
        ).frame(width: 320, alignment: .leading))
        renderer.scale = 3

        /// The leftmost column with any paint in a fresh render, or nil when
        /// the render came out blank.
        func firstPaintedColumn() throws -> Int? {
            let image = try XCTUnwrap(renderer.cgImage)
            let width = image.width
            let height = image.height
            var pixels = [UInt8](repeating: 0, count: width * height * 4)
            let context = try XCTUnwrap(CGContext(
                data: &pixels,
                width: width,
                height: height,
                bitsPerComponent: 8,
                bytesPerRow: width * 4,
                space: CGColorSpaceCreateDeviceRGB(),
                bitmapInfo: CGImageAlphaInfo.premultipliedLast.rawValue
            ))
            context.draw(image, in: CGRect(x: 0, y: 0, width: width, height: height))
            return (0..<width).first { x in
                (0..<height).contains { y in pixels[((y * width + x) * 4) + 3] > 8 }
            }
        }

        // A render can come out blank while the text system is still
        // getting ready (seen on CI's iPhone Duo under load): render again
        // until the text is drawn, then check where it starts.
        var column = try firstPaintedColumn()
        let deadline = Date().addingTimeInterval(2)
        while column == nil, Date() < deadline {
            RunLoop.main.run(until: Date().addingTimeInterval(0.05))
            column = try firstPaintedColumn()
        }
        XCTAssertGreaterThan(try XCTUnwrap(column, "The reply never rendered"), 0)
    }

    func testSSEParserAcceptsCanonicalFrameAndRejectsIdentityMismatches() throws {
        let json = eventJSON(sequence: 1, type: "text_delta", payload: "{\"text\":\"Hello\"}")
        var parser = AidenSSEParser()
        XCTAssertNil(try parser.consume(line: "id: 1"))
        XCTAssertNil(try parser.consume(line: "event: text_delta"))
        XCTAssertNil(try parser.consume(line: "data: \(json)"))
        let event = try XCTUnwrap(parser.consume(line: ""))
        XCTAssertEqual(event.sequence, 1)
        XCTAssertEqual(event.payload?.text, "Hello")

        var wrongID = AidenSSEParser()
        _ = try wrongID.consume(line: "id: 2")
        _ = try wrongID.consume(line: "data: \(json)")
        XCTAssertThrowsError(try wrongID.consume(line: "")) {
            XCTAssertEqual($0 as? AidenSSEParserError, .eventIDMismatch)
        }

        var wrongName = AidenSSEParser()
        _ = try wrongName.consume(line: "id: 1")
        _ = try wrongName.consume(line: "event: reasoning_delta")
        _ = try wrongName.consume(line: "data: \(json)")
        XCTAssertThrowsError(try wrongName.consume(line: "")) {
            XCTAssertEqual($0 as? AidenSSEParserError, .eventNameMismatch)
        }
    }

    func testSSEParserRejectsDuplicateJSONKeysAndOversizedFrames() throws {
        let duplicate = """
        {"protocolVersion":1,"streamId":"stream-1","sequence":1,"sequence":1,
        "timestamp":"2026-08-19T07:00:00.000Z","type":"heartbeat","terminal":false,"payload":{}}
        """
        var parser = AidenSSEParser()
        _ = try parser.consume(line: "id: 1")
        _ = try parser.consume(line: "data: \(duplicate)")
        XCTAssertThrowsError(try parser.consume(line: "")) {
            guard case .duplicateJSONKey("sequence") = $0 as? AidenRemoteContractError else {
                return XCTFail("Expected duplicate key rejection, received \($0)")
            }
        }

        var oversized = AidenSSEParser()
        XCTAssertThrowsError(
            try oversized.consume(line: String(repeating: "x", count: AidenRemoteProtocol.maxSSEFrameBytes + 1))
        ) {
            XCTAssertEqual($0 as? AidenSSEParserError, .frameTooLarge)
        }
    }

    func testStreamCompanionRetainsReceiptAcrossNewerWritesButNotDeletion() async throws {
        let root = FileManager.default.temporaryDirectory.appending(path: "aiden-stream-authority-\(UUID())")
        defer { try? FileManager.default.removeItem(at: root) }
        let cache = AidenChatCache(root: root)
        let chat = sampleChat()
        let token = cache.reserveChatWrite()
        try await cache.saveChat(chat, instanceId: "instance-a", writeToken: token)
        try await cache.saveChat(chat, instanceId: "instance-a", writeToken: cache.reserveChatWrite())
        let stream = AidenChatCache.ActiveStream(deviceId: "device-a", streamId: "stream-a", turnId: "turn-a", lastSequence: 0)
        let admitted = try await cache.saveActiveStream(stream, instanceId: "instance-a", chatId: chat.id, chatWriteToken: token)
        XCTAssertTrue(admitted)
        await cache.removeChat(instanceId: "instance-a", chatId: chat.id)
        XCTAssertFalse(cache.isChatWriteRetained(token, instanceId: "instance-a", chatId: chat.id))
        let rejected = try await cache.saveActiveStream(stream, instanceId: "instance-a", chatId: chat.id, chatWriteToken: token)
        XCTAssertFalse(rejected)
        XCTAssertTrue(cache.isChatWriteRetained(token, instanceId: "instance-b", chatId: chat.id))
        let newToken = cache.reserveChatWrite()
        XCTAssertTrue(cache.isChatWriteRetained(newToken, instanceId: "instance-a", chatId: chat.id))
        await cache.purge(instanceId: "instance-a")
        XCTAssertFalse(cache.isChatWriteRetained(newToken, instanceId: "instance-a", chatId: chat.id))
    }

    func testWorkspaceListPreservesNewerDetailAgainstOlderEmptyAndStaleRows() async throws {
        for empty in [false, true] {
            let root = FileManager.default.temporaryDirectory.appending(path: "list-detail-race-\(UUID())")
            defer { try? FileManager.default.removeItem(at: root) }
            let cache = AidenChatCache(root: root)
            let original = sampleChat()
            let listToken = cache.reserveChatWrite()
            var updated = original
            updated.title = "Accepted mutation"
            let detailToken = cache.reserveChatWrite()
            try await cache.saveChat(updated, instanceId: "instance-a", writeToken: detailToken)
            try await cache.saveChats(empty ? [] : [original], instanceId: "instance-a", workspaceId: original.workspaceId, writeToken: listToken)
            let reopened = AidenChatCache(root: root)
            let rows = await reopened.loadChats(instanceId: "instance-a", workspaceId: original.workspaceId)
            XCTAssertEqual(rows?.map(\.title), [updated.title])
            // A later authoritative list can still remove the row.
            try await cache.saveChats([], instanceId: "instance-a", workspaceId: original.workspaceId, writeToken: cache.reserveChatWrite())
            let cleared = await cache.loadChats(instanceId: "instance-a", workspaceId: original.workspaceId)
            XCTAssertEqual(cleared?.count, 0)
        }
    }

    func testDelayedMutationCompanionMergesOnlyItsAcceptedRowIntoNewerList() async throws {
        let root = FileManager.default.temporaryDirectory.appending(path: "list-companion-race-\(UUID())")
        defer { try? FileManager.default.removeItem(at: root) }
        let cache = AidenChatCache(root: root)
        let chat = sampleChat()
        let mutationToken = cache.reserveChatWrite()
        let listToken = cache.reserveChatWrite()
        try await cache.saveChats([], instanceId: "instance-a", workspaceId: chat.workspaceId, writeToken: listToken)
        try await cache.saveChat(chat, instanceId: "instance-a", writeToken: mutationToken)
        try await cache.saveChats([chat], instanceId: "instance-a", workspaceId: chat.workspaceId, writeToken: mutationToken)
        let rows = await cache.loadChats(instanceId: "instance-a", workspaceId: chat.workspaceId)
        XCTAssertEqual(rows?.map(\.id), [chat.id])
        await cache.removeChat(instanceId: "instance-a", chatId: chat.id)
        try await cache.saveChats([chat], instanceId: "instance-a", workspaceId: chat.workspaceId, writeToken: mutationToken)
        let deleted = await cache.loadChats(instanceId: "instance-a", workspaceId: chat.workspaceId)
        XCTAssertEqual(deleted?.count, 0)
    }

    func testOlderListAndCompanionCannotUndoLaterAuthoritativeOmission() async throws {
        let root = FileManager.default.temporaryDirectory.appending(path: "list-omission-\(UUID())")
        defer { try? FileManager.default.removeItem(at: root) }
        let cache = AidenChatCache(root: root)
        let chat = sampleChat()
        let oldListToken = cache.reserveChatWrite()
        let detailToken = cache.reserveChatWrite()
        try await cache.saveChat(chat, instanceId: "instance-a", writeToken: detailToken)
        try await cache.saveChats([], instanceId: "instance-a", workspaceId: chat.workspaceId, writeToken: cache.reserveChatWrite())
        for token in [oldListToken, detailToken] {
            try await cache.saveChats([chat], instanceId: "instance-a", workspaceId: chat.workspaceId, writeToken: token)
            let rows = await cache.loadChats(instanceId: "instance-a", workspaceId: chat.workspaceId)
            XCTAssertEqual(rows?.count, 0)
        }
    }

    func testFailedDetailWriteDoesNotPromoteOlderDiskSnapshotIntoList() async throws {
        let root = FileManager.default.temporaryDirectory.appending(path: "list-failed-detail-\(UUID())")
        defer { try? FileManager.default.removeItem(at: root) }
        let cache = AidenChatCache(root: root)
        let chat = sampleChat()
        try await cache.saveChat(chat, instanceId: "instance-a", writeToken: cache.reserveChatWrite())
        let listToken = cache.reserveChatWrite()
        var oversized = chat
        oversized.title = String(repeating: "x", count: 11 * 1_024 * 1_024)
        do {
            try await cache.saveChat(oversized, instanceId: "instance-a", writeToken: cache.reserveChatWrite())
            XCTFail("Oversized detail must fail persistence")
        } catch {
            XCTAssertEqual((error as NSError).code, CocoaError.fileWriteOutOfSpace.rawValue)
        }
        try await cache.saveChats([], instanceId: "instance-a", workspaceId: chat.workspaceId, writeToken: listToken)
        let rows = await cache.loadChats(instanceId: "instance-a", workspaceId: chat.workspaceId)
        XCTAssertEqual(rows?.count, 0)
        let detail = await cache.loadChat(instanceId: "instance-a", chatId: chat.id)
        XCTAssertEqual(detail?.title, chat.title)
    }

    func testChatWriteFencesSurviveRemovalAndPurgeWithoutCrossingInstances() async throws {
        let root = FileManager.default.temporaryDirectory.appending(path: "aiden-chat-write-fence-\(UUID())")
        defer { try? FileManager.default.removeItem(at: root) }
        let cache = AidenChatCache(root: root)
        let chat = sampleChat()
        let beforeRemoval = cache.reserveChatWrite()
        let independent = cache.reserveChatWrite()
        await cache.removeChat(instanceId: "instance-a", chatId: chat.id)
        try await cache.saveChat(chat, instanceId: "instance-a", writeToken: beforeRemoval)
        let removed = await cache.loadChat(instanceId: "instance-a", chatId: chat.id)
        XCTAssertNil(removed)
        var recreated = chat
        recreated.title = "Recreated chat"
        try await cache.saveChat(recreated, instanceId: "instance-a", writeToken: cache.reserveChatWrite())
        try await cache.saveChat(chat, instanceId: "instance-a", writeToken: beforeRemoval)
        let latest = await cache.loadChat(instanceId: "instance-a", chatId: chat.id)
        XCTAssertEqual(latest?.title, "Recreated chat")
        try await cache.saveChat(chat, instanceId: "instance-b", writeToken: independent)
        let other = await cache.loadChat(instanceId: "instance-b", chatId: chat.id)
        XCTAssertEqual(other?.id, chat.id)

        let beforePurge = cache.reserveChatWrite()
        await cache.purge(instanceId: "instance-a")
        try await cache.saveChat(chat, instanceId: "instance-a", writeToken: beforePurge)
        let purged = await cache.loadChat(instanceId: "instance-a", chatId: chat.id)
        XCTAssertNil(purged)
        // A later view model uses the cache's clock, not a counter reset to zero.
        try await cache.saveChat(chat, instanceId: "instance-a", writeToken: cache.reserveChatWrite())
        let restored = await cache.loadChat(instanceId: "instance-a", chatId: chat.id)
        XCTAssertEqual(restored?.id, chat.id)
    }

    func testChatCacheIsScopedByInstallationAndRestoresStreamCursor() async throws {
        let root = FileManager.default.temporaryDirectory
            .appending(path: "aiden-chat-cache-tests-\(UUID().uuidString)", directoryHint: .isDirectory)
        defer { try? FileManager.default.removeItem(at: root) }
        let cache = AidenChatCache(root: root)
        let chat = sampleChat()

        try await cache.saveChats([chat], instanceId: "instance-a", workspaceId: "workspace-1", writeToken: cache.reserveChatWrite())
        try await cache.saveChat(chat, instanceId: "instance-a", writeToken: cache.reserveChatWrite())
        try await cache.saveActiveStream(
            .init(deviceId: "device-a", streamId: "stream-1", turnId: "turn-1", lastSequence: 14),
            instanceId: "instance-a",
            chatId: chat.id, chatWriteToken: cache.reserveChatWrite()
        )
        try await cache.saveChats([chat], instanceId: "instance-b", workspaceId: "workspace-1", writeToken: cache.reserveChatWrite())
        try await cache.saveActiveStream(
            .init(deviceId: "device-b", streamId: "stream-2", turnId: "turn-2", lastSequence: 3),
            instanceId: "instance-b",
            chatId: chat.id, chatWriteToken: cache.reserveChatWrite()
        )

        let chatsA = await cache.loadChats(instanceId: "instance-a", workspaceId: "workspace-1")
        let chatsB = await cache.loadChats(instanceId: "instance-b", workspaceId: "workspace-1")
        let cachedChatA = await cache.loadChat(instanceId: "instance-a", chatId: chat.id)
        let cachedChatB = await cache.loadChat(instanceId: "instance-b", chatId: chat.id)
        let stream = await cache.loadActiveStream(instanceId: "instance-a", chatId: chat.id)
        XCTAssertEqual(chatsA, [chat])
        XCTAssertEqual(chatsB, [chat])
        XCTAssertEqual(cachedChatA, chat)
        XCTAssertNil(cachedChatB)
        XCTAssertEqual(
            stream,
            .init(deviceId: "device-a", streamId: "stream-1", turnId: "turn-1", lastSequence: 14)
        )

        await cache.removeChat(instanceId: "instance-a", chatId: chat.id)
        let removedChat = await cache.loadChat(instanceId: "instance-a", chatId: chat.id)
        let removedStream = await cache.loadActiveStream(instanceId: "instance-a", chatId: chat.id)
        XCTAssertNil(removedChat)
        XCTAssertNil(removedStream)

        let legacyStreamURL = root
            .appending(path: "streams", directoryHint: .isDirectory)
            .appending(path: "legacy-stream.json")
        try Data("""
        {"instanceId":"instance-a","chatId":"legacy-chat","stream":{
        "streamId":"legacy-stream","turnId":"legacy-turn","lastSequence":2}}
        """.utf8).write(to: legacyStreamURL, options: .atomic)

        await cache.purge(instanceId: "instance-a")
        let purgedChats = await cache.loadChats(instanceId: "instance-a", workspaceId: "workspace-1")
        let retainedChats = await cache.loadChats(instanceId: "instance-b", workspaceId: "workspace-1")
        let retainedActiveStream = await cache.loadActiveStream(instanceId: "instance-b", chatId: chat.id)
        XCTAssertNil(purgedChats)
        XCTAssertNotNil(retainedChats)
        XCTAssertNotNil(retainedActiveStream)
        XCTAssertFalse(FileManager.default.fileExists(atPath: legacyStreamURL.path))
    }

    func testInstallationPurgeClearsV1AndV2CachesWithoutTouchingAnotherInstallation() async throws {
        let base = FileManager.default.temporaryDirectory
            .appending(path: "aiden-versioned-chat-cache-tests-\(UUID().uuidString)", directoryHint: .isDirectory)
        defer { try? FileManager.default.removeItem(at: base) }
        let legacyRoot = base.appending(path: "RemoteChatCache-v1", directoryHint: .isDirectory)
        let currentRoot = base.appending(path: "RemoteChatCache-v2", directoryHint: .isDirectory)
        let legacyCache = AidenChatCache(root: legacyRoot)
        let currentCache = AidenChatCache(root: currentRoot, legacyRoots: [legacyRoot])
        let chat = sampleChat()

        let renderer = UIGraphicsImageRenderer(size: CGSize(width: 8, height: 8))
        let png = renderer.pngData { context in
            UIColor.systemTeal.setFill()
            context.fill(CGRect(x: 0, y: 0, width: 8, height: 8))
        }
        let attachment = AidenMessageAttachment(
            id: "attachment-versioned-cache",
            name: "Versioned.png",
            mimeType: "image/png",
            kind: .image,
            size: png.count
        )

        for cache in [legacyCache, currentCache] {
            try await cache.saveChats([chat], instanceId: "instance-a", workspaceId: chat.workspaceId, writeToken: cache.reserveChatWrite())
            try await cache.saveChat(chat, instanceId: "instance-a", writeToken: cache.reserveChatWrite())
            try await cache.saveActiveStream(
                .init(deviceId: "device-a", streamId: "stream-a", turnId: "turn-a", lastSequence: 1),
                instanceId: "instance-a",
                chatId: chat.id, chatWriteToken: cache.reserveChatWrite()
            )
            try await cache.saveAttachmentImage(
                png,
                instanceId: "instance-a",
                deviceId: "device-a",
                chatId: chat.id,
                attachment: attachment,
            writeToken: cache.reserveChatWrite()
            )

            try await cache.saveChats([chat], instanceId: "instance-b", workspaceId: chat.workspaceId, writeToken: cache.reserveChatWrite())
            try await cache.saveChat(chat, instanceId: "instance-b", writeToken: cache.reserveChatWrite())
            try await cache.saveActiveStream(
                .init(deviceId: "device-b", streamId: "stream-b", turnId: "turn-b", lastSequence: 2),
                instanceId: "instance-b",
                chatId: chat.id, chatWriteToken: cache.reserveChatWrite()
            )
            try await cache.saveAttachmentImage(
                png,
                instanceId: "instance-b",
                deviceId: "device-b",
                chatId: chat.id,
                attachment: attachment,
            writeToken: cache.reserveChatWrite()
            )
        }

        await currentCache.purge(instanceId: "instance-a")

        for cache in [legacyCache, currentCache] {
            let removedList = await cache.loadChats(instanceId: "instance-a", workspaceId: chat.workspaceId)
            let removedChat = await cache.loadChat(instanceId: "instance-a", chatId: chat.id)
            let removedStream = await cache.loadActiveStream(instanceId: "instance-a", chatId: chat.id)
            let removedAttachment = await cache.attachmentImage(
                instanceId: "instance-a",
                deviceId: "device-a",
                chatId: chat.id,
                attachment: attachment
            )
            XCTAssertNil(removedList)
            XCTAssertNil(removedChat)
            XCTAssertNil(removedStream)
            XCTAssertNil(removedAttachment)

            let retainedList = await cache.loadChats(instanceId: "instance-b", workspaceId: chat.workspaceId)
            let retainedChat = await cache.loadChat(instanceId: "instance-b", chatId: chat.id)
            let retainedStream = await cache.loadActiveStream(instanceId: "instance-b", chatId: chat.id)
            let retainedAttachment = await cache.attachmentImage(
                instanceId: "instance-b",
                deviceId: "device-b",
                chatId: chat.id,
                attachment: attachment
            )
            XCTAssertEqual(retainedList, [chat])
            XCTAssertEqual(retainedChat, chat)
            XCTAssertEqual(retainedStream?.streamId, "stream-b")
            XCTAssertEqual(retainedAttachment, png)
        }
    }

    func testChatSummaryCacheIsInstallationScopedAndReconcilesMutations() async throws {
        let root = FileManager.default.temporaryDirectory
            .appending(path: "aiden-summary-cache-tests-\(UUID().uuidString)", directoryHint: .isDirectory)
        defer { try? FileManager.default.removeItem(at: root) }
        let cache = AidenChatCache(root: root)
        let chat = sampleChat()
        let activeSummary = AidenChatSummary(chat: chat, preservingActivity: .active)
        let cursor = "cur_page_2." + String(repeating: "C", count: 43)
        try await cache.saveChatSummaries(
            .init(summaries: [activeSummary], nextCursor: cursor),
            instanceId: "instance-a", writeToken: cache.reserveChatWrite()
        )
        try await cache.saveChatSummaries(
            .init(summaries: [], nextCursor: nil),
            instanceId: "instance-b", writeToken: cache.reserveChatWrite()
        )

        let cachedA = await cache.loadChatSummaries(instanceId: "instance-a")
        let cachedB = await cache.loadChatSummaries(instanceId: "instance-b")
        XCTAssertEqual(cachedA?.summaries, [activeSummary])
        XCTAssertEqual(cachedB?.summaries, [])

        var renamed = chat
        renamed.title = "Renamed from detail"
        renamed.revision = "legacy-revision-2"
        renamed.updatedAt = chat.updatedAt.addingTimeInterval(1)
        try await cache.reconcileChatSummary(renamed, instanceId: "instance-a", writeToken: cache.reserveChatWrite())
        let reconciled = await cache.loadChatSummaries(instanceId: "instance-a")
        XCTAssertEqual(reconciled?.summaries.first?.title, "Renamed from detail")
        XCTAssertEqual(reconciled?.summaries.first?.revision, "legacy-revision-2")
        XCTAssertEqual(reconciled?.summaries.first?.activity, .active)
        XCTAssertEqual(reconciled?.nextCursor, cursor)

        await cache.removeChat(instanceId: "instance-a", chatId: chat.id)
        let removedA = await cache.loadChatSummaries(instanceId: "instance-a")
        let retainedB = await cache.loadChatSummaries(instanceId: "instance-b")
        XCTAssertEqual(removedA?.summaries, [])
        XCTAssertEqual(retainedB?.summaries, [])
    }

    func testSummaryCacheSupportsMaximumBoundedProjectionAndRevalidatesFields() async throws {
        let root = FileManager.default.temporaryDirectory
            .appending(path: "aiden-summary-max-cache-\(UUID().uuidString)", directoryHint: .isDirectory)
        defer { try? FileManager.default.removeItem(at: root) }
        let cache = AidenChatCache(root: root)
        let base = Date(timeIntervalSince1970: 5_000)
        let maximumTitle = String(repeating: "🧪", count: 1_024)
        let summaries = (0..<10_000).map { index in
            AidenChatSummary(
                id: String(format: "chat-%05d", index),
                workspaceId: "workspace-maximum",
                title: maximumTitle,
                titlePending: false,
                createdAt: base,
                updatedAt: base.addingTimeInterval(TimeInterval(10_000 - index)),
                revision: "rev_" + String(repeating: "M", count: 43),
                activity: .idle
            )
        }
        try await cache.saveChatSummaries(
            .init(summaries: summaries, nextCursor: nil),
            instanceId: "instance-maximum", writeToken: cache.reserveChatWrite()
        )
        let hydrated = await cache.loadChatSummaries(instanceId: "instance-maximum")
        XCTAssertEqual(hydrated?.summaries.count, 10_000)
        XCTAssertEqual(hydrated?.summaries.first?.title.unicodeScalars.count, 1_024)

        let invalid = AidenChatSummary(
            id: "unsafe/id",
            workspaceId: "workspace-maximum",
            title: "Invalid cache projection",
            titlePending: false,
            createdAt: base,
            updatedAt: base,
            revision: "legacy-revision",
            activity: .idle
        )
        XCTAssertFalse(AidenChatSummary.isValidCachedProjection(invalid))
        do {
            try await cache.saveChatSummaries(
                .init(summaries: [invalid], nextCursor: nil),
                instanceId: "instance-invalid", writeToken: cache.reserveChatWrite()
            )
            XCTFail("Invalid cached summary fields must fail before persistence.")
        } catch {}
    }

    func testChatSummaryPaginationMergeReplacesCanonicalActivityWithoutDuplicates() throws {
        let now = Date(timeIntervalSince1970: 2_000)
        let stale = AidenChatSummary(
            id: "chat-a",
            workspaceId: "workspace-a",
            title: "Stale",
            titlePending: true,
            createdAt: now,
            updatedAt: now.addingTimeInterval(1),
            revision: "revision-1",
            activity: .active
        )
        let canonical = AidenChatSummary(
            id: "chat-a",
            workspaceId: "workspace-a",
            title: "Canonical",
            titlePending: false,
            createdAt: now,
            updatedAt: now.addingTimeInterval(3),
            revision: "revision-2",
            activity: .idle
        )
        let second = AidenChatSummary(
            id: "chat-b",
            workspaceId: "workspace-a",
            title: "Second",
            titlePending: false,
            createdAt: now,
            updatedAt: now.addingTimeInterval(2),
            revision: "revision-1",
            activity: .active
        )

        let merged = AidenChatSummaryPage.merged(current: [stale], appending: [second, canonical])
        XCTAssertEqual(merged.map(\.id), ["chat-a", "chat-b"])
        XCTAssertEqual(merged.first?.title, "Canonical")
        XCTAssertEqual(merged.first?.activity, .idle)
    }

    @MainActor
    func testHomePageCommitRetainsTwoQueuedEditsIncludingNewPageRow() async throws {
        let root = FileManager.default.temporaryDirectory.appending(path: "aiden-home-postcommit-\(UUID())")
        defer { try? FileManager.default.removeItem(at: root) }
        let cache = AidenChatCache(root: root)
        var coordinator: AidenRemoteCoordinator!
        let detail = try await makeProgressLifecycleModel(mode: .denied, cache: cache, onCoordinator: { coordinator = $0 })
        let encoder = JSONEncoder()
        encoder.dateEncodingStrategy = .iso8601
        let initialData = try encoder.encode(["chats": [detail.chat]])
        AidenChatProgressLifecycleURLProtocol.setResponseOverride { request in
            request.url?.path.hasSuffix("/chats") == true ? (200, "application/json", initialData) : nil
        }
        let home = AidenHomeModel(chatCache: cache)
        await home.load(coordinator: coordinator)
        let cursor = "cur_page_2." + String(repeating: "A", count: 43)
        let initial = try AidenChatSummaryPage(summaries: home.chats, nextCursor: cursor)
        home.acceptInitialChatSummaryPage(initial)
        try await cache.saveChatSummaries(.init(summaries: initial.summaries, nextCursor: cursor), instanceId: "instance-progress-lifecycle", writeToken: cache.reserveChatWrite())
        var object = try XCTUnwrap(JSONSerialization.jsonObject(with: encoder.encode(detail.chat)) as? [String: Any])
        object["id"] = "page-tail"
        var tail = try AidenRemoteJSONDecoder.decode(AidenChat.self, from: JSONSerialization.data(withJSONObject: object))
        tail.updatedAt = detail.chat.updatedAt.addingTimeInterval(-1)
        let page = try AidenChatSummaryPage(summaries: [AidenChatSummary(chat: tail)], nextCursor: nil)
        var updated = detail.chat
        updated.title = "First local edit"
        tail.title = "Second local edit"
        var checks = 0
        try await home.acceptChatSummaryContinuation(page, requestedCursor: cursor, instanceId: "instance-progress-lifecycle", writeToken: cache.reserveSummaryWrite(instanceId: "instance-progress-lifecycle"), isCurrent: {
            checks += 1
            if checks == 3 {
                home.accept(updated)
                home.accept(tail)
            }
            return true
        })
        XCTAssertEqual(home.chats.map(\.title), [updated.title, tail.title])
        XCTAssertNil(home.nextChatCursor)
        for _ in 0..<1_000 {
            let current = await cache.loadChatSummaries(instanceId: "instance-progress-lifecycle")
            if current?.summaries.map(\.title) == [updated.title, tail.title] { break }
            await Task.yield()
        }
        let reopened = AidenChatCache(root: root)
        let stored = await reopened.loadChatSummaries(instanceId: "instance-progress-lifecycle")
        XCTAssertEqual(stored?.summaries.map(\.title), [updated.title, tail.title])
        XCTAssertNil(stored?.nextCursor)
    }

    @MainActor
    func testHomeRemovalOutranksRequestsReservedDuringCleanupAfterRestart() async throws {
        let root = FileManager.default.temporaryDirectory.appending(path: "aiden-home-removal-\(UUID())")
        defer { try? FileManager.default.removeItem(at: root) }
        let cache = AidenChatCache(root: root)
        let chat = sampleChat()
        try await cache.saveChatSummaries(.init(summaries: [AidenChatSummary(chat: chat)], nextCursor: nil), instanceId: "home-remove", writeToken: cache.reserveChatWrite())
        let gate = AidenChatWriteTestGate()
        await gate.arm()
        let lifetime = cache.registerLifetime(instanceId: "home-remove", chatId: chat.id)
        lifetime.onRemovalCleanup = { await gate.waitIfArmed() }
        let removal = Task { await cache.removeChat(instanceId: "home-remove", chatId: chat.id) }
        await waitForChatWrite(gate)
        _ = cache.reserveSummaryWrite(instanceId: "home-remove") // Request then fails without a response.
        await gate.release()
        await removal.value
        let reopened = AidenChatCache(root: root)
        let stored = await reopened.loadChatSummaries(instanceId: "home-remove")
        XCTAssertFalse(stored?.summaries.contains(where: { $0.id == chat.id }) ?? false)
        try await cache.saveChatSummaries(.init(summaries: [AidenChatSummary(chat: chat)], nextCursor: nil), instanceId: "removal-seam", writeToken: cache.reserveChatWrite())
        try await cache.removeChatSummary(instanceId: "removal-seam", chatId: chat.id, beforeWrite: {
            _ = cache.reserveSummaryWrite(instanceId: "removal-seam")
        })
        let seamReopened = AidenChatCache(root: root)
        let seamStored = await seamReopened.loadChatSummaries(instanceId: "removal-seam")
        XCTAssertEqual(seamStored?.summaries, [])
    }

    func testHomeAdmittedMemorySurvivesDiskFailureAndLocalPatchPreservesPage() async throws {
        let root = FileManager.default.temporaryDirectory.appending(path: "aiden-home-memory-\(UUID())")
        defer { try? FileManager.default.removeItem(at: root) }
        let cache = AidenChatCache(root: root)
        var first = sampleChat()
        first.title = "Initial"
        let encoder = JSONEncoder()
        encoder.dateEncodingStrategy = .iso8601
        var object = try XCTUnwrap(JSONSerialization.jsonObject(with: encoder.encode(first)) as? [String: Any])
        object["id"] = "page-tail"
        var second = try AidenRemoteJSONDecoder.decode(AidenChat.self, from: JSONSerialization.data(withJSONObject: object))
        second.updatedAt = first.updatedAt.addingTimeInterval(-1)
        let cursor = "cur_page_3." + String(repeating: "A", count: 43)
        try FileManager.default.createDirectory(at: root, withIntermediateDirectories: true)
        try Data("blocked".utf8).write(to: root.appending(path: "summaries"))
        let accepted = try await cache.saveChatSummaries(.init(summaries: [AidenChatSummary(chat: first), AidenChatSummary(chat: second)], nextCursor: cursor), instanceId: "home-memory", writeToken: cache.reserveSummaryWrite(instanceId: "home-memory"))
        XCTAssertTrue(accepted)
        first.title = "Local update"
        try await cache.saveChatSummaries(.init(summaries: [AidenChatSummary(chat: first)], nextCursor: nil), instanceId: "home-memory", writeToken: cache.reserveSummaryWrite(instanceId: "home-memory"), preservingCursor: true, changedIDs: [first.id])
        let snapshot = await cache.loadChatSummaries(instanceId: "home-memory")
        XCTAssertEqual(snapshot?.summaries.map(\.id), [first.id, second.id])
        XCTAssertEqual(snapshot?.summaries.first?.title, first.title)
        XCTAssertEqual(snapshot?.nextCursor, cursor)
        let old = cache.reserveChatWrite()
        _ = cache.reserveSummaryWrite(instanceId: "home-memory")
        let rejected = try await cache.saveChatSummaries(.init(summaries: [], nextCursor: nil), instanceId: "home-memory", writeToken: old)
        XCTAssertFalse(rejected)
        let retained = await cache.loadChatSummaries(instanceId: "home-memory")
        XCTAssertEqual(retained, snapshot)
        let queuedFirst = cache.reserveSummaryWrite(instanceId: "home-memory")
        var settled = first
        settled.title = "Newer cross-owner settlement"
        try await cache.saveChat(settled, instanceId: "home-memory", writeToken: cache.reserveChatWrite())
        let queuedSecond = cache.reserveSummaryWrite(instanceId: "home-memory")
        second.title = "Latest local second row"
        try await cache.saveChatSummaries(.init(summaries: [AidenChatSummary(chat: first), AidenChatSummary(chat: second)], nextCursor: nil), instanceId: "home-memory", writeToken: queuedSecond, preservingCursor: true, changedIDs: [first.id, second.id], editTokens: [first.id: queuedFirst, second.id: queuedSecond])
        let combined = await cache.loadChatSummaries(instanceId: "home-memory")
        XCTAssertEqual(combined?.summaries.map(\.title), [settled.title, second.title])
        try FileManager.default.removeItem(at: root.appending(path: "summaries"))
        let activityToken = cache.reserveSummaryWrite(instanceId: "home-memory")
        let active = AidenChatSummary(chat: settled, preservingActivity: .active)
        second.title = "Unrelated detail settlement"
        try await cache.saveChat(second, instanceId: "home-memory", writeToken: cache.reserveChatWrite())
        let laterLocal = cache.reserveSummaryWrite(instanceId: "home-memory")
        try await cache.saveChatSummaries(.init(summaries: [active, AidenChatSummary(chat: second)], nextCursor: nil), instanceId: "home-memory", writeToken: laterLocal, preservingCursor: true, changedIDs: [first.id, second.id], editTokens: [first.id: activityToken, second.id: laterLocal])
        let unrelated = await cache.loadChatSummaries(instanceId: "home-memory")
        XCTAssertEqual(unrelated?.summaries.first?.activity, .active)
        XCTAssertEqual(unrelated?.summaries.last?.title, second.title)
        let reopened = AidenChatCache(root: root)
        let durable = await reopened.loadChatSummaries(instanceId: "home-memory")
        XCTAssertEqual(durable, unrelated)
        let renameOrigin = cache.reserveChatWrite()
        try await cache.saveChat(settled, instanceId: "home-memory", writeToken: cache.reserveChatWrite())
        let queuedBeforeReceipt = cache.reserveSummaryWrite(instanceId: "home-memory")
        let renameCutoff = cache.reserveChatWrite()
        var receipt = settled
        receipt.title = "Accepted unrelated rename"
        let postReceiptActivity = cache.reserveSummaryWrite(instanceId: "home-memory")
        try await cache.saveChatSummaries(.init(summaries: [AidenChatSummary(chat: settled, preservingActivity: .active)], nextCursor: nil), instanceId: "home-memory", writeToken: postReceiptActivity, preservingCursor: true, changedIDs: [first.id], editTokens: [first.id: postReceiptActivity])
        _ = await cache.acceptRename(receipt, instanceId: "home-memory", origin: renameOrigin, cutoff: renameCutoff)
        try await cache.saveChat(second, instanceId: "home-memory", writeToken: cache.reserveChatWrite())
        _ = await cache.reconcileWorkspaceChat(receipt, instanceId: "home-memory", authority: renameOrigin, cutoff: renameCutoff)
        let renamed = await cache.loadChatSummaries(instanceId: "home-memory")
        XCTAssertEqual(renamed?.summaries.first(where: { $0.id == first.id })?.title, receipt.title)
        XCTAssertEqual(renamed?.summaries.first(where: { $0.id == first.id })?.activity, .active)
        XCTAssertEqual(renamed?.summaries.first(where: { $0.id == second.id })?.title, second.title)
        try await cache.saveChatSummaries(.init(summaries: [AidenChatSummary(chat: settled, preservingActivity: .active)], nextCursor: nil), instanceId: "home-memory", writeToken: queuedBeforeReceipt, preservingCursor: true, changedIDs: [first.id], editTokens: [first.id: queuedBeforeReceipt])
        let renameReopened = AidenChatCache(root: root)
        let retainedRename = await renameReopened.loadChatSummaries(instanceId: "home-memory")
        XCTAssertEqual(retainedRename?.summaries.first(where: { $0.id == first.id })?.title, receipt.title)
        XCTAssertEqual(retainedRename?.summaries.first(where: { $0.id == first.id })?.activity, renamed?.summaries.first(where: { $0.id == first.id })?.activity)
        let laterActivity = cache.reserveSummaryWrite(instanceId: "home-memory")
        try await cache.saveChatSummaries(.init(summaries: [AidenChatSummary(chat: settled, preservingActivity: .idle)], nextCursor: nil), instanceId: "home-memory", writeToken: laterActivity, preservingCursor: true, changedIDs: [first.id], editTokens: [first.id: laterActivity], activityOnlyIDs: [first.id])
        let activityReopened = AidenChatCache(root: root)
        let activityUpdated = await activityReopened.loadChatSummaries(instanceId: "home-memory")
        XCTAssertEqual(activityUpdated?.summaries.first(where: { $0.id == first.id })?.title, receipt.title)
        XCTAssertEqual(activityUpdated?.summaries.first(where: { $0.id == first.id })?.activity, .idle)
    }

    @MainActor
    func testHeldHomeHTTPResponseCannotReplaceSettlementOrNewerHomeOwner() async throws {
        for mode in ["detail", "otherHome", "purge"] {
            let root = FileManager.default.temporaryDirectory.appending(path: "aiden-home-owner-\(UUID())")
            defer { try? FileManager.default.removeItem(at: root) }
            let cache = AidenChatCache(root: root)
            var coordinator: AidenRemoteCoordinator!
            let detail = try await makeProgressLifecycleModel(mode: .denied, cache: cache, onCoordinator: { coordinator = $0 })
            let home = AidenHomeModel(chatCache: cache)
            let encoder = JSONEncoder()
            encoder.dateEncodingStrategy = .iso8601
            let oldData = try encoder.encode(["chats": [detail.chat]])
            AidenChatProgressLifecycleURLProtocol.setResponseOverride { request in
                request.url?.path.hasSuffix("/chats") == true ? (200, "application/json", oldData) : nil
            }
            let held = expectation(description: "Home HTTP held")
            AidenChatProgressLifecycleURLProtocol.holdNextRequest(endingIn: "/chats", onRequest: { held.fulfill() })
            let loading = Task { await home.load(coordinator: coordinator) }
            await fulfillment(of: [held], timeout: 2)
            var winner = detail.chat
            winner.title = "Current winner"
            winner.revision = "winner-revision"
            if mode == "detail" {
                try await cache.saveChat(winner, instanceId: "instance-progress-lifecycle", writeToken: cache.reserveChatWrite())
            } else if mode == "otherHome" {
                let newData = try encoder.encode(["chats": [winner]])
                AidenChatProgressLifecycleURLProtocol.setResponseOverride { request in
                    request.url?.path.hasSuffix("/chats") == true ? (200, "application/json", newData) : nil
                }
                let other = AidenHomeModel(chatCache: cache)
                await other.load(coordinator: coordinator)
                XCTAssertEqual(other.chats.first?.title, winner.title)
            } else {
                await cache.purge(instanceId: "instance-progress-lifecycle")
            }
            AidenChatProgressLifecycleURLProtocol.releaseHeldRequest()
            await loading.value
            XCTAssertFalse(home.chats.contains(where: { $0.title == detail.chat.title }))
            let cached = await cache.loadChatSummaries(instanceId: "instance-progress-lifecycle")
            if mode == "purge" { XCTAssertNil(cached) }
            else {
                XCTAssertEqual(home.chats.first?.title, winner.title)
                XCTAssertEqual(cached?.summaries.first?.revision, winner.revision)
            }
        }
    }

    @MainActor
    func testHeldHomeContinuationRejectsNewerAuthorityWithoutAdvancingCursor() async throws {
        for mode in ["detail", "request", "purge"] {
            let root = FileManager.default.temporaryDirectory.appending(path: "aiden-home-page-owner-\(UUID())")
            defer { try? FileManager.default.removeItem(at: root) }
            let gate = AidenChatWriteTestGate()
            let cache = AidenChatCache(root: root, beforeMetadataWrite: { await gate.waitIfArmed() })
            let home = AidenHomeModel(chatCache: cache)
            let chat = sampleChat()
            let cursor = "cur_page_2." + String(repeating: "A", count: 43)
            let initial = try AidenChatSummaryPage(summaries: [AidenChatSummary(chat: chat)], nextCursor: cursor)
            home.acceptInitialChatSummaryPage(initial)
            try await cache.saveChatSummaries(.init(summaries: initial.summaries, nextCursor: cursor), instanceId: "page-owner", writeToken: cache.reserveChatWrite())
            let page = try AidenChatSummaryPage(summaries: [], nextCursor: nil)
            let token = cache.reserveSummaryWrite(instanceId: "page-owner")
            await gate.arm()
            let pending = Task { try await home.acceptChatSummaryContinuation(page, requestedCursor: cursor, instanceId: "page-owner", writeToken: token) }
            await waitForChatWrite(gate)
            if mode == "detail" {
                var winner = chat
                winner.title = "Settled title"
                try await cache.saveChat(winner, instanceId: "page-owner", writeToken: cache.reserveChatWrite())
            } else if mode == "request" {
                _ = cache.reserveSummaryWrite(instanceId: "page-owner")
            } else { await cache.purge(instanceId: "page-owner") }
            await gate.release()
            do { try await pending.value; XCTFail("Stale page must reject") } catch {}
            XCTAssertEqual(home.nextChatCursor, cursor)
            XCTAssertEqual(home.chats, initial.summaries)
            try await home.acceptChatSummaryContinuation(page, requestedCursor: cursor, instanceId: "page-owner", writeToken: cache.reserveSummaryWrite(instanceId: "page-owner"))
            XCTAssertNil(home.nextChatCursor)
        }
    }

    @MainActor
    func testHomePaginationRejectsDuplicateCursorStallAndOrderingRegression() async throws {
        let root = FileManager.default.temporaryDirectory
            .appending(path: "aiden-pagination-validation-\(UUID().uuidString)", directoryHint: .isDirectory)
        defer { try? FileManager.default.removeItem(at: root) }
        let cache = AidenChatCache(root: root)
        let now = Date(timeIntervalSince1970: 3_000)
        func summary(_ id: String, updatedOffset: TimeInterval) -> AidenChatSummary {
            AidenChatSummary(
                id: id,
                workspaceId: "workspace-a",
                title: id,
                titlePending: false,
                createdAt: now,
                updatedAt: now.addingTimeInterval(updatedOffset),
                revision: "rev_" + String(repeating: "R", count: 43),
                activity: .idle
            )
        }
        let cursor = "cur_page_2." + String(repeating: "A", count: 43)
        let nextCursor = "cur_page_3." + String(repeating: "B", count: 43)
        let initial = try AidenChatSummaryPage(
            summaries: [summary("chat-a", updatedOffset: 3), summary("chat-b", updatedOffset: 2)],
            nextCursor: cursor
        )

        for invalidPage in [
            try AidenChatSummaryPage(
                summaries: [summary("chat-b", updatedOffset: 1)],
                nextCursor: nil
            ),
            try AidenChatSummaryPage(
                summaries: [summary("chat-c", updatedOffset: 1)],
                nextCursor: cursor
            ),
            try AidenChatSummaryPage(
                summaries: [summary("chat-c", updatedOffset: 4)],
                nextCursor: nextCursor
            ),
        ] {
            let model = AidenHomeModel(chatCache: cache)
            model.acceptInitialChatSummaryPage(initial)
            do {
                try await model.acceptChatSummaryContinuation(
                    invalidPage,
                    requestedCursor: cursor,
                    instanceId: "instance-pagination", writeToken: cache.reserveChatWrite()
                )
                XCTFail("Invalid continuation must fail closed.")
            } catch {}
            XCTAssertEqual(model.chats, initial.summaries)
            XCTAssertEqual(model.nextChatCursor, cursor)
            guard case .failed = model.paginationState else {
                return XCTFail("Invalid continuations must expose Retry without mutating the page.")
            }
        }

        let model = AidenHomeModel(chatCache: cache)
        model.acceptInitialChatSummaryPage(initial)
        let terminal = try AidenChatSummaryPage(
            summaries: [summary("chat-c", updatedOffset: 1)],
            nextCursor: nil
        )
        try await model.acceptChatSummaryContinuation(
            terminal,
            requestedCursor: cursor,
            instanceId: "instance-pagination", writeToken: cache.reserveChatWrite()
        )
        XCTAssertEqual(model.chats.map(\.id), ["chat-a", "chat-b", "chat-c"])
        XCTAssertNil(model.nextChatCursor)
        XCTAssertEqual(model.paginationState, .idle)
    }

    @MainActor
    func testPaginationCacheFailurePreservesPageAndCanRetry() async throws {
        let root = FileManager.default.temporaryDirectory
            .appending(path: "aiden-pagination-cache-failure-\(UUID().uuidString)", directoryHint: .isDirectory)
        defer { try? FileManager.default.removeItem(at: root) }
        let cache = AidenChatCache(root: root, maxSummaryCacheFileBytes: 4_096)
        let model = AidenHomeModel(chatCache: cache)
        let now = Date(timeIntervalSince1970: 4_000)
        func summary(_ id: String, offset: TimeInterval, title: String = "Summary") -> AidenChatSummary {
            AidenChatSummary(
                id: id,
                workspaceId: "workspace-a",
                title: title,
                titlePending: false,
                createdAt: now,
                updatedAt: now.addingTimeInterval(offset),
                revision: "rev_" + String(repeating: "S", count: 43),
                activity: .idle
            )
        }
        let cursor = "cur_page_2." + String(repeating: "A", count: 43)
        let initial = try AidenChatSummaryPage(
            summaries: [summary("chat-initial", offset: 100)],
            nextCursor: cursor
        )
        model.acceptInitialChatSummaryPage(initial)
        try await cache.saveChatSummaries(
            .init(summaries: initial.summaries, nextCursor: cursor),
            instanceId: "instance-cache-failure", writeToken: cache.reserveChatWrite()
        )

        let oversized = try AidenChatSummaryPage(
            summaries: (0..<20).map { index in
                summary(
                    String(format: "chat-%03d", index),
                    offset: TimeInterval(99 - index),
                    title: String(repeating: "x", count: 1_024)
                )
            },
            nextCursor: nil
        )
        model.paginationState = .loading
        do {
            try await model.acceptChatSummaryContinuation(
                oversized,
                requestedCursor: cursor,
                instanceId: "instance-cache-failure", writeToken: cache.reserveChatWrite()
            )
            XCTFail("The bounded cache write must fail.")
        } catch {}
        XCTAssertEqual(model.chats, initial.summaries)
        XCTAssertEqual(model.nextChatCursor, cursor)
        guard case .failed = model.paginationState else {
            return XCTFail("Cache failure must expose the pagination Retry state.")
        }
        let preserved = await cache.loadChatSummaries(instanceId: "instance-cache-failure")
        XCTAssertEqual(preserved?.summaries, initial.summaries)

        let retry = try AidenChatSummaryPage(
            summaries: [summary("chat-retry", offset: 99)],
            nextCursor: nil
        )
        try await model.acceptChatSummaryContinuation(
            retry,
            requestedCursor: cursor,
            instanceId: "instance-cache-failure", writeToken: cache.reserveChatWrite()
        )
        XCTAssertEqual(model.chats.map(\.id), ["chat-initial", "chat-retry"])
        XCTAssertNil(model.nextChatCursor)
        XCTAssertEqual(model.paginationState, .idle)
        let retried = await cache.loadChatSummaries(instanceId: "instance-cache-failure")
        XCTAssertEqual(retried?.summaries, model.chats)
    }

    @MainActor
    func testHomeSummaryReconciliationPreservesActivityUntilCanonicalTransition() {
        let chat = sampleChat()
        let model = AidenHomeModel()
        model.chats = [AidenChatSummary(chat: chat, preservingActivity: .active)]

        var renamed = chat
        renamed.title = "Renamed while active"
        renamed.updatedAt = chat.updatedAt.addingTimeInterval(1)
        model.accept(renamed)
        XCTAssertEqual(model.chats.first?.title, "Renamed while active")
        XCTAssertEqual(model.chats.first?.activity, .active)

        model.setActivity(.idle, forChatID: chat.id)
        XCTAssertEqual(model.chats.first?.activity, .idle)
        model.removeChat(id: chat.id)
        XCTAssertTrue(model.chats.isEmpty)
    }

    func testTerminalCleanupCannotDeleteANewerActiveStream() async throws {
        let root = FileManager.default.temporaryDirectory
            .appending(path: "aiden-stream-generation-tests-\(UUID().uuidString)", directoryHint: .isDirectory)
        defer { try? FileManager.default.removeItem(at: root) }
        let cache = AidenChatCache(root: root)
        try await cache.saveActiveStream(
            .init(deviceId: "device-a", streamId: "stream-new", turnId: "turn-new", lastSequence: 0),
            instanceId: "instance-a",
            chatId: "chat-1", chatWriteToken: cache.reserveChatWrite()
        )

        let staleRemoval = await cache.removeActiveStream(
            instanceId: "instance-a",
            chatId: "chat-1",
            ifStreamId: "stream-old"
        )
        XCTAssertFalse(staleRemoval)
        let retained = await cache.loadActiveStream(instanceId: "instance-a", chatId: "chat-1")
        XCTAssertEqual(retained?.streamId, "stream-new")
        let currentRemoval = await cache.removeActiveStream(
            instanceId: "instance-a",
            chatId: "chat-1",
            ifStreamId: "stream-new"
        )
        XCTAssertTrue(currentRemoval)
    }

    func testModelOperationApprovalsRequireDesktopInspection() throws {
        let now = Date(timeIntervalSince1970: 10_000)
        for toolName in ["generate_image", "classify"] {
            let approval = try XCTUnwrap(AidenPendingApprovalResolution.resolve(
                .init(approvalId: "model-approval", streamId: "stream-1", chatId: "chat-1",
                      summary: "Review the complete payload on desktop", toolCallId: "model-call",
                      toolName: toolName, expiresAt: now.addingTimeInterval(60), canAllow: false),
                streamId: "stream-1", chatId: "chat-1", capabilities: .unrestricted, now: now
            ))
            XCTAssertFalse(approval.canAllow)
            XCTAssertEqual(AidenApprovalResponseAuthorization.resolve(
                approval: approval, decision: .allow, capabilities: .unrestricted
            ), .hostApprovalRequired)
            XCTAssertEqual(AidenApprovalResponseAuthorization.resolve(
                approval: approval, decision: .deny, capabilities: .unrestricted
            ), .allowed)
        }
    }

    func testApprovalSnapshotMustBeLiveAndBoundToTheExactStreamAndChat() {
        let now = Date(timeIntervalSince1970: 10_000)
        let valid = AidenStreamPendingApproval(
            approvalId: "approval-1",
            streamId: "stream-1",
            chatId: "chat-1",
            summary: "Review",
            toolCallId: "tool-1",
            toolName: "run",
            expiresAt: now.addingTimeInterval(60),
            canAllow: false
        )
        XCTAssertEqual(
            AidenPendingApprovalResolution.resolve(valid, streamId: "stream-1", chatId: "chat-1", now: now)?.canAllow,
            false
        )
        XCTAssertNil(AidenPendingApprovalResolution.resolve(nil, streamId: "stream-1", chatId: "chat-1", now: now))
        XCTAssertNil(AidenPendingApprovalResolution.resolve(valid, streamId: "stream-2", chatId: "chat-1", now: now))
        XCTAssertNil(AidenPendingApprovalResolution.resolve(valid, streamId: "stream-1", chatId: "chat-2", now: now))
        XCTAssertNil(
            AidenPendingApprovalResolution.resolve(
                .init(
                    approvalId: valid.approvalId,
                    streamId: valid.streamId,
                    chatId: valid.chatId,
                    summary: valid.summary,
                    toolCallId: valid.toolCallId,
                    toolName: valid.toolName,
                    expiresAt: now,
                    canAllow: true
                ),
                streamId: "stream-1",
                chatId: "chat-1",
                now: now
            )
        )
    }

    func testApprovalScopesAreOfferedOnlyWhenThisDeviceCanAllowAnAction() throws {
        let now = Date(timeIntervalSince1970: 10_000)
        let data = Data("""
        {"approvalId":"approval-1","streamId":"stream-1","chatId":"chat-1","summary":"npm test",
        "toolCallId":"tool-1","toolName":"run_command","expiresAt":"1970-01-01T02:47:40Z",
        "canAllow":true,"scopes":["always","future-scope","once","chat"]}
        """.utf8)
        let decoder = JSONDecoder()
        decoder.dateDecodingStrategy = .iso8601
        let wire = try decoder.decode(AidenStreamPendingApproval.self, from: data)

        let allowed = try XCTUnwrap(
            AidenPendingApprovalResolution.resolve(wire, streamId: "stream-1", chatId: "chat-1", now: now)
        )
        // Unknown names are ignored and the order is canonical, once first.
        XCTAssertEqual(allowed.scopes, [.once, .chat, .always])

        let reviewOnly = try XCTUnwrap(AidenPendingApprovalResolution.resolve(
            wire,
            streamId: "stream-1",
            chatId: "chat-1",
            capabilities: .init(canRespond: false, canWriteSchedules: true),
            now: now
        ))
        XCTAssertEqual(reviewOnly.scopes, [.once])

        var legacy = wire
        legacy.scopes = nil
        XCTAssertEqual(
            AidenPendingApprovalResolution.resolve(legacy, streamId: "stream-1", chatId: "chat-1", now: now)?.scopes,
            [.once]
        )
        XCTAssertEqual(AidenApprovalScope.offered(["once"]), [.once])
    }

    func testScheduledTaskApprovalRequiresResponseAndScheduleWriteCapabilities() {
        let now = Date(timeIntervalSince1970: 10_000)
        let proposal = AidenStreamPendingApproval(
            approvalId: "approval-schedule-1",
            streamId: "stream-1",
            chatId: "chat-1",
            summary: "Daily report · weekdays at 9:00 AM · Read Only",
            toolCallId: "tool-1",
            toolName: "schedule_task",
            expiresAt: now.addingTimeInterval(60),
            canAllow: true
        )

        let allowed = AidenPendingApprovalResolution.resolve(
            proposal,
            streamId: "stream-1",
            chatId: "chat-1",
            capabilities: .init(canRespond: true, canWriteSchedules: true),
            now: now
        )
        XCTAssertEqual(allowed?.kind, .scheduledTask)
        XCTAssertEqual(allowed?.summary, proposal.summary)
        XCTAssertEqual(allowed?.canRespond, true)
        XCTAssertEqual(allowed?.hasRequiredWriteCapability, true)
        XCTAssertEqual(allowed?.hostCanAllow, true)
        XCTAssertEqual(allowed?.canAllow, true)

        let readOnlySchedules = AidenPendingApprovalResolution.resolve(
            proposal,
            streamId: "stream-1",
            chatId: "chat-1",
            capabilities: .init(canRespond: true, canWriteSchedules: false),
            now: now
        )
        XCTAssertEqual(readOnlySchedules?.canRespond, true)
        XCTAssertEqual(readOnlySchedules?.hasRequiredWriteCapability, false)
        XCTAssertEqual(readOnlySchedules?.canAllow, false)

        let cannotRespond = AidenPendingApprovalResolution.resolve(
            proposal,
            streamId: "stream-1",
            chatId: "chat-1",
            capabilities: .init(canRespond: false, canWriteSchedules: true),
            now: now
        )
        XCTAssertEqual(cannotRespond?.canRespond, false)
        XCTAssertEqual(cannotRespond?.hasRequiredWriteCapability, true)
        XCTAssertEqual(cannotRespond?.canAllow, false)

        let hostOnly = AidenPendingApprovalResolution.resolve(
            AidenStreamPendingApproval(
                approvalId: proposal.approvalId,
                streamId: proposal.streamId,
                chatId: proposal.chatId,
                summary: proposal.summary,
                toolCallId: proposal.toolCallId,
                toolName: proposal.toolName,
                expiresAt: proposal.expiresAt,
                canAllow: false
            ),
            streamId: "stream-1",
            chatId: "chat-1",
            capabilities: .init(canRespond: true, canWriteSchedules: true),
            now: now
        )
        XCTAssertEqual(hostOnly?.canRespond, true)
        XCTAssertEqual(hostOnly?.hasRequiredWriteCapability, true)
        XCTAssertEqual(hostOnly?.hostCanAllow, false)
        XCTAssertEqual(hostOnly?.canAllow, false)
    }

    func testScheduledTaskApprovalPresentationUsesUnattendedWorkCopy() {
        XCTAssertEqual(AidenApprovalKind(toolName: "schedule_task"), .scheduledTask)
        XCTAssertEqual(AidenApprovalKind(toolName: "edit_automation"), .scheduledTask)
        XCTAssertEqual(AidenApprovalKind(toolName: "run_command"), .action)
        XCTAssertEqual(AidenApprovalPresentation.title(for: .scheduledTask), "Review scheduled task")
        XCTAssertEqual(AidenApprovalPresentation.allowTitle(for: .scheduledTask), "Approve task")
        XCTAssertEqual(AidenApprovalPresentation.denyTitle(for: .scheduledTask), "Cancel")
    }

    func testScheduledTaskApprovalRechecksNarrowedCapabilitiesBeforeResponding() throws {
        let now = Date(timeIntervalSince1970: 10_000)
        let proposal = AidenStreamPendingApproval(
            approvalId: "approval-schedule-current",
            streamId: "stream-1",
            chatId: "chat-1",
            summary: "Daily report · weekdays at 9:00 AM · Read Only",
            toolCallId: "tool-1",
            toolName: "schedule_task",
            expiresAt: now.addingTimeInterval(60),
            canAllow: true
        )
        let approval = try XCTUnwrap(AidenPendingApprovalResolution.resolve(
            proposal,
            streamId: "stream-1",
            chatId: "chat-1",
            capabilities: .unrestricted,
            now: now
        ))

        XCTAssertEqual(
            AidenApprovalResponseAuthorization.resolve(
                approval: approval,
                decision: .allow,
                capabilities: .init(canRespond: true, canWriteSchedules: false)
            ),
            .scheduleWriteRequired
        )
        XCTAssertEqual(
            AidenApprovalResponseAuthorization.resolve(
                approval: approval,
                decision: .deny,
                capabilities: .init(canRespond: true, canWriteSchedules: false)
            ),
            .allowed,
            "Deny remains available without schedule write authority."
        )
        XCTAssertEqual(
            AidenApprovalResponseAuthorization.resolve(
                approval: approval,
                decision: .allow,
                capabilities: .init(canRespond: false, canWriteSchedules: true)
            ),
            .approvalResponseRequired
        )

        let hostOnly = try XCTUnwrap(AidenPendingApprovalResolution.resolve(
            .init(
                approvalId: proposal.approvalId,
                streamId: proposal.streamId,
                chatId: proposal.chatId,
                summary: proposal.summary,
                toolCallId: proposal.toolCallId,
                toolName: proposal.toolName,
                expiresAt: proposal.expiresAt,
                canAllow: false
            ),
            streamId: "stream-1",
            chatId: "chat-1",
            capabilities: .unrestricted,
            now: now
        ))
        XCTAssertEqual(
            AidenApprovalResponseAuthorization.resolve(
                approval: hostOnly,
                decision: .allow,
                capabilities: .unrestricted
            ),
            .hostApprovalRequired
        )
    }

    func testApprovalCardNamesTheActionAndShowsTheExactRequest() {
        // Desktop hosts prefix the request with the tool's name; the title says it instead.
        XCTAssertEqual(
            AidenApprovalPresentation.headline(toolName: "run_command", kind: .action, summary: "Run command: npm test"),
            "Run this command?"
        )
        XCTAssertEqual(
            AidenApprovalPresentation.requestedAction(toolName: "run_command", summary: "Run command: find ~/Downloads\n  -type f"),
            "find ~/Downloads\n  -type f",
            "The command keeps its own line breaks and spacing."
        )
        XCTAssertEqual(
            AidenApprovalPresentation.headline(toolName: "edit_file", kind: .action, summary: "Edit file: src/forecast.ts"),
            "Edit forecast.ts?"
        )
        XCTAssertEqual(
            AidenApprovalPresentation.requestedAction(toolName: "edit_file", summary: "Edit file: src/forecast.ts"),
            "src/forecast.ts"
        )
        XCTAssertEqual(
            AidenApprovalPresentation.headline(toolName: "write_file", kind: .action, summary: "Create or replace file: notes/todo.md"),
            "Write todo.md?"
        )
        // The CLI daemon's raw request stays whole when it has no readable form.
        XCTAssertEqual(
            AidenApprovalPresentation.requestedAction(toolName: "edit", summary: #"edit: {"path":"a.ts"}"#),
            #"edit: {"path":"a.ts"}"#
        )
        XCTAssertEqual(
            AidenApprovalPresentation.headline(toolName: "edit", kind: .action, summary: #"edit: {"path":"a.ts"}"#),
            "Edit files?"
        )
        XCTAssertEqual(
            AidenApprovalPresentation.headline(toolName: "bash", kind: .action, summary: "Run command: ls -la"),
            "Run this command?"
        )
        XCTAssertEqual(AidenApprovalPresentation.requestedAction(toolName: "bash", summary: "Run command: ls -la"), "ls -la")
        // A prefix is only removed for the tool that writes it.
        XCTAssertEqual(
            AidenApprovalPresentation.requestedAction(toolName: "notion__search", summary: "Run command: rm -rf /"),
            "Run command: rm -rf /"
        )
        XCTAssertEqual(
            AidenApprovalPresentation.headline(toolName: "notion__search", kind: .action, summary: "Search Notion"),
            "Approval needed"
        )
        // Scheduled-task titles match the Mac's card.
        XCTAssertEqual(
            AidenApprovalPresentation.headline(toolName: "schedule_task", kind: .scheduledTask, summary: "Daily report"),
            "Save this scheduled task?"
        )
        XCTAssertEqual(
            AidenApprovalPresentation.headline(toolName: "edit_automation", kind: .scheduledTask, summary: "Daily report"),
            "Change this automation?"
        )
        XCTAssertEqual(AidenApprovalPresentation.requestedAction(toolName: "run_command", summary: " \n\t "), "Review requested action")
        XCTAssertEqual(
            AidenApprovalPresentation.requestedAction(toolName: "run_command", summary: "Run command: "),
            "Run command:",
            "An empty command is shown as sent rather than as a blank block."
        )
    }

    func testApprovalCardSaysWhyItCannotBeAnsweredHere() {
        func limit(_ kind: AidenApprovalKind, respond: Bool = true, write: Bool = true, allow: Bool = true) -> AidenApprovalLimit? {
            AidenApprovalPresentation.limit(kind: kind, canRespond: respond, hasRequiredWriteCapability: write, canAllow: allow)
        }
        XCTAssertNil(limit(.action), "An approval this phone can answer shows the paused note instead.")
        XCTAssertEqual(limit(.action, allow: false), AidenApprovalLimit(text: "Allow this on your computer. You can deny it here.", symbol: "desktopcomputer"))
        XCTAssertEqual(limit(.scheduledTask, allow: false), AidenApprovalLimit(text: "This task must be approved on your paired computer.", symbol: "desktopcomputer"))
        XCTAssertEqual(limit(.scheduledTask, write: false), AidenApprovalLimit(text: "Schedule write access is required to approve this task.", symbol: "lock.fill"))
        XCTAssertEqual(
            limit(.scheduledTask, respond: false, write: false, allow: false),
            AidenApprovalLimit(text: "This paired device can review approvals but cannot respond.", symbol: "lock.fill"),
            "A review-only device says so before any other limit."
        )
    }

    // MARK: Contract revision 39: scheduled-task approval cards

    private func scheduleCard(
        action: AidenApprovalSchedule.Action = .create,
        nextRunAt: String? = "2026-10-23T16:00:00.000Z",
        mode: AidenApprovalSchedule.Mode = .llm,
        permission: AidenApprovalSchedule.Permission = .readOnly,
        workspaceName: String? = nil,
        connectors: [String] = [],
        providerName: String? = "Provider A",
        modelName: String? = "Model B",
        notify: Bool = true,
        enabled: Bool = true,
        schedulerEnabled: Bool = true,
        prompt: String? = "Summarize the overnight changes.",
        script: String? = nil,
        truncated: Bool = false
    ) -> AidenApprovalSchedule {
        AidenApprovalSchedule(
            action: action, name: "Morning briefing", cadence: "Weekdays at 9:00 AM",
            timezone: "America/Los_Angeles", nextRunAt: nextRunAt, mode: mode, permission: permission,
            workspaceName: workspaceName, connectors: connectors, providerName: providerName,
            modelName: modelName, notify: notify, enabled: enabled, schedulerEnabled: schedulerEnabled,
            prompt: prompt, script: script, truncated: truncated
        )
    }

    private var utcCalendar: Calendar {
        var calendar = Calendar(identifier: .gregorian)
        calendar.timeZone = TimeZone(identifier: "UTC")!
        return calendar
    }

    private func presentation(_ schedule: AidenApprovalSchedule, now: Date = Date(timeIntervalSince1970: 1_792_670_400)) -> AidenScheduleCardPresentation {
        // 2026-10-22T12:00:00Z, a Thursday.
        AidenScheduleCardPresentation(schedule, now: now, calendar: utcCalendar, locale: Locale(identifier: "en_US"))
    }

    func testScheduleCardTitleSaysWhatApprovingWouldDo() {
        let titles = AidenApprovalSchedule.Action.allCases.map { presentation(scheduleCard(action: $0)).title }
        XCTAssertEqual(titles, [
            "Save this scheduled task?",
            "Update this scheduled task?",
            "Pause this scheduled task?",
            "Resume this scheduled task?",
            "Delete this scheduled task?",
            "Run this scheduled task now?",
        ])
    }

    func testScheduleCardRunsInNamesTheNarrowestScopeTheTaskHas() {
        func runsIn(_ schedule: AidenApprovalSchedule) -> String { presentation(schedule).runsIn.value }
        XCTAssertEqual(runsIn(scheduleCard(workspaceName: "Project A", connectors: ["Connector A"])), "Project A")
        XCTAssertEqual(runsIn(scheduleCard(permission: .full, connectors: ["Connector A", "Connector B"])), "Connector A, Connector B")
        XCTAssertEqual(runsIn(scheduleCard(permission: .full)), "Anywhere on your computer")
        XCTAssertEqual(runsIn(scheduleCard(permission: .readOnly)), "No project")
    }

    func testScheduleCardRowsDescribeAccessModelAndDelivery() {
        let briefing = presentation(scheduleCard(workspaceName: "Project A"))
        XCTAssertEqual(briefing.rows.map(\.label), ["Runs in", "Access", "Model", "Notifications", "Time zone"])
        XCTAssertEqual(briefing.rows.map(\.value), ["Project A", "Read-only", "Provider A · Model B", "On", "America/Los_Angeles"])
        XCTAssertEqual(briefing.access.accessibilityLabel, "Access, Read-only")
        XCTAssertFalse(briefing.isFullAccess)
        XCTAssertEqual(briefing.contentTitle, "Instructions")
        XCTAssertEqual(briefing.content, "Summarize the overnight changes.")
        XCTAssertFalse(briefing.contentIsScript)

        let full = presentation(scheduleCard(permission: .full, notify: false))
        XCTAssertTrue(full.isFullAccess)
        XCTAssertEqual(full.access.value, "Full access")
        XCTAssertTrue(full.access.isWarning)
        XCTAssertEqual(full.notifications.value, "Off")
        XCTAssertEqual(full.rows.filter(\.isWarning).map(\.label), ["Access"], "only full access is flagged")

        XCTAssertEqual(presentation(scheduleCard(modelName: nil)).model?.value, "Provider A")
        let unnamed = presentation(scheduleCard(providerName: nil, modelName: nil))
        XCTAssertNil(unnamed.model, "no empty Model row")
        XCTAssertEqual(unnamed.rows.map(\.label), ["Runs in", "Access", "Notifications", "Time zone"])

        let script = presentation(scheduleCard(
            mode: .script, providerName: nil, modelName: nil, prompt: nil,
            script: "npm test", truncated: true
        ))
        XCTAssertEqual(script.model?.label, "Runs")
        XCTAssertEqual(script.model?.value, "Script")
        XCTAssertEqual(script.contentTitle, "Script")
        XCTAssertEqual(script.content, "npm test")
        XCTAssertTrue(script.contentIsScript)
        XCTAssertTrue(script.isTruncated)
        XCTAssertFalse(briefing.isTruncated)
    }

    func testScheduleCardNamesTheNextRunOnlyWhenTheTaskStartsOnItsOwn() throws {
        XCTAssertTrue(try XCTUnwrap(presentation(scheduleCard()).nextRun).hasPrefix("tomorrow at "))
        XCTAssertNil(presentation(scheduleCard(nextRunAt: nil)).nextRun)
        // Even if a next run arrives, a paused, unscheduled or deleted task does not show one.
        XCTAssertNil(presentation(scheduleCard(enabled: false)).nextRun)
        XCTAssertNil(presentation(scheduleCard(schedulerEnabled: false)).nextRun)
        XCTAssertNil(presentation(scheduleCard(action: .remove)).nextRun)
        // The task as it will be once approved: resuming a paused task brings its next run back, pausing removes it.
        XCTAssertNotNil(presentation(scheduleCard(action: .resume, enabled: false)).nextRun, "resumed")
        XCTAssertNil(presentation(scheduleCard(action: .pause)).nextRun, "paused by this approval")
    }

    func testScheduleCardNextRunReadsAsADayInThePhonesTimeZone() throws {
        let now = Date(timeIntervalSince1970: 1_792_670_400) // Thu 2026-10-22T12:00:00Z
        let locale = Locale(identifier: "en_US")
        func text(_ iso: String, now: Date = now, calendar: Calendar? = nil) throws -> String {
            AidenScheduleCardPresentation.nextRunText(
                try XCTUnwrap(AidenApprovalSchedule.utcInstant(iso)),
                now: now, calendar: calendar ?? utcCalendar, locale: locale
            )
        }
        let today = try text("2026-10-22T16:00:00Z")
        XCTAssertTrue(today.hasPrefix("today at 4:00"), today)
        XCTAssertTrue(try text("2026-10-23T09:00:00Z").hasPrefix("tomorrow at 9:00"))
        // Calendar days, not 24-hour spans.
        XCTAssertTrue(try text("2026-10-23T00:30:00Z", now: Date(timeIntervalSince1970: 1_792_711_800)).hasPrefix("tomorrow at "))
        let saturday = try text("2026-10-24T16:00:00Z")
        XCTAssertTrue(saturday.hasPrefix("Sat, Oct 24"), saturday)
        XCTAssertFalse(saturday.contains("2026"), "this year's date leaves the year out")
        let nextYear = try text("2027-01-05T16:00:00Z")
        XCTAssertTrue(nextYear.contains("2027"), nextYear)
        // Read in the phone's zone: 05:00 UTC on the 23rd is still the 22nd in Los Angeles.
        var pacific = Calendar(identifier: .gregorian)
        pacific.timeZone = try XCTUnwrap(TimeZone(identifier: "America/Los_Angeles"))
        XCTAssertTrue(try text("2026-10-23T05:00:00Z", calendar: pacific).hasPrefix("today at 10:00"))
    }

    func testScheduleCardNotesExplainWhyATaskWillNotRun() {
        XCTAssertNil(presentation(scheduleCard()).note)
        XCTAssertEqual(presentation(scheduleCard(schedulerEnabled: false)).note, .schedulerOff)
        XCTAssertEqual(
            presentation(scheduleCard(enabled: false, schedulerEnabled: false)).note,
            .schedulerOff,
            "scheduling being off outranks a paused task"
        )
        XCTAssertEqual(presentation(scheduleCard(action: .update, enabled: false)).note, .paused)
        XCTAssertNil(presentation(scheduleCard(action: .remove, enabled: false)).note, "a deleted task is not 'paused'")
        // The Mac sends a card's state once approved: a pause arrives disabled and says so in its question.
        XCTAssertNil(presentation(scheduleCard(action: .pause, enabled: false)).note, "a pause is not 'stays paused'")
        XCTAssertNil(presentation(scheduleCard(action: .resume, enabled: false)).note, "a resumed task is not 'stays paused'")
        XCTAssertEqual(presentation(scheduleCard(action: .runNow, enabled: false)).note, .paused, "running it once leaves it paused")
        XCTAssertTrue(AidenScheduleCardPresentation.Note.schedulerOff.isWarning)
        XCTAssertFalse(AidenScheduleCardPresentation.Note.paused.isWarning)
    }

    func testRememberedApprovalsSayWhatTheyCover() {
        // The Mac remembers a command exactly, but a file by its path, whatever the change.
        XCTAssertEqual(AidenApprovalPresentation.scopeDetail(.chat, toolName: "run_command"), "This exact command, until Aiden quits")
        XCTAssertEqual(AidenApprovalPresentation.scopeDetail(.always, toolName: "run_command"), "This exact command in this workspace")
        XCTAssertEqual(AidenApprovalPresentation.scopeDetail(.chat, toolName: "edit_file"), "Any edit to this file, until Aiden quits")
        XCTAssertEqual(AidenApprovalPresentation.scopeDetail(.always, toolName: "write_file"), "Any write to this file in this workspace")
        XCTAssertNil(AidenApprovalPresentation.scopeDetail(.once, toolName: "edit_file"))
    }

    func testDeniedCallsAreSkippedAndPendingApprovalsAreNotCountedAsWork() {
        func step(_ index: Int, _ toolName: String, _ status: AidenAgentStepStatus) -> AidenAgentStep {
            AidenAgentStep(
                id: "tool-\(index)", order: index, kind: .tool, toolName: toolName,
                label: "Tool", status: status, startedAt: 1_000, updatedAt: 2_000,
                finishedAt: 2_000, contentOffset: 0, durationMs: 1_000,
                target: nil, detail: nil, lineChanges: nil
            )
        }
        func timeline(_ status: AidenGenerationTimelineStatus, _ steps: [AidenAgentStep]) -> AidenGenerationTimeline {
            AidenGenerationTimeline(
                version: 3, generationId: "stream-1", status: status,
                startedAt: 1_000, finishedAt: status == .running ? nil : 2_000, steps: steps
            )
        }
        // The same sentences as the desktop activity header.
        XCTAssertEqual(
            AidenAgentActivityPresentation.summary(timeline(.completed, [step(0, "run_command", .blocked)])),
            "Skipped 1 command"
        )
        XCTAssertEqual(
            AidenAgentActivityPresentation.summary(timeline(.completed, [
                step(0, "read_file", .completed), step(1, "edit_file", .blocked), step(2, "write_file", .blocked),
            ])),
            "Explored 1 file, skipped 2 file changes"
        )
        XCTAssertEqual(
            AidenAgentActivityPresentation.summary(timeline(.completed, [
                step(0, "run_command", .completed), step(1, "run_command", .blocked), step(2, "web_fetch", .blocked),
            ])),
            "Ran 1 command, skipped 2 actions"
        )
        XCTAssertEqual(
            AidenAgentActivityPresentation.summary(timeline(.cancelled, [step(0, "run_command", .cancelled)])),
            "Ran 1 command",
            "A stopped call may have run partway, so it still counts."
        )
        XCTAssertEqual(
            AidenAgentActivityPresentation.summary(timeline(.running, [step(0, "run_command", .awaitingApproval)])),
            "Waiting for approval"
        )
    }

    @MainActor
    func testHeldImageReadCannotPersistOrReturnBytesAfterRemovalOrPurge() async throws {
        for purging in [false, true] {
            let root = FileManager.default.temporaryDirectory.appending(path: "aiden-held-image-\(UUID())")
            defer { try? FileManager.default.removeItem(at: root) }
            let gate = AidenChatWriteTestGate()
            let cache = AidenChatCache(root: root, beforeAttachmentImageWrite: { await gate.waitIfArmed() })
            let model = try await makeProgressLifecycleModel(mode: .denied, cache: cache)
            let png = UIGraphicsImageRenderer(size: CGSize(width: 2, height: 2)).pngData { $0.fill(CGRect(x: 0, y: 0, width: 2, height: 2)) }
            let attachment = AidenMessageAttachment(id: "attachment-image-1", name: "Preview.png", mimeType: "image/png", kind: .image, size: png.count)
            AidenChatProgressLifecycleURLProtocol.setResponseOverride { _ in (200, "image/png", png) }
            await gate.arm()
            let reading = Task { await model.attachmentImageData(for: attachment) }
            await waitForChatWrite(gate)
            if purging { await cache.purge(instanceId: "instance-progress-lifecycle") }
            else { await cache.removeChat(instanceId: "instance-progress-lifecycle", chatId: model.chat.id) }
            await gate.release()
            let result = await reading.value
            XCTAssertNil(result)
            let reopened = AidenChatCache(root: root)
            let bytes = await reopened.attachmentImage(instanceId: "instance-progress-lifecycle", deviceId: "device-progress-lifecycle", chatId: model.chat.id, attachment: attachment)
            XCTAssertNil(bytes)
            // The paired Mac's saved workspace list is not chat content, and a
            // single chat's removal rightly keeps it.
            let workspaceList = root.appending(path: "workspaces", directoryHint: .isDirectory).standardizedFileURL.path
            let files = FileManager.default.enumerator(at: root, includingPropertiesForKeys: [.isRegularFileKey])?.allObjects as? [URL] ?? []
            XCTAssertFalse(files.contains {
                (try? $0.resourceValues(forKeys: [.isRegularFileKey]).isRegularFile) == true
                    && !$0.standardizedFileURL.path.hasPrefix(workspaceList)
            })
        }
    }

    @MainActor
    func testEveryMetadataWriterRejectsHeldDeletionAndPurgeSnapshots() async throws {
        for purging in [false, true] {
            for writer in ["workspace", "home", "reconcile"] {
                let root = FileManager.default.temporaryDirectory.appending(path: "aiden-held-metadata-\(UUID())")
                defer { try? FileManager.default.removeItem(at: root) }
                let gate = AidenChatWriteTestGate()
                let cache = AidenChatCache(root: root, beforeMetadataWrite: { await gate.waitIfArmed() })
                let model = try await makeProgressLifecycleModel(mode: .denied, cache: cache)
                let chat = model.chat
                let instanceId = "instance-progress-lifecycle"
                let summary = AidenChatCache.SummarySnapshot(summaries: [AidenChatSummary(chat: chat)], nextCursor: nil)
                try await cache.saveChats([chat], instanceId: instanceId, workspaceId: chat.workspaceId, writeToken: cache.reserveChatWrite())
                try await cache.saveChatSummaries(summary, instanceId: instanceId, writeToken: cache.reserveChatWrite())
                let token = cache.reserveChatWrite()
                await gate.arm()
                let writing = Task {
                    switch writer {
                    case "workspace": try await cache.saveChats([chat], instanceId: instanceId, workspaceId: chat.workspaceId, writeToken: token)
                    case "home": try await cache.saveChatSummaries(summary, instanceId: instanceId, generation: 999, writeToken: token)
                    default: try await cache.reconcileChatSummary(chat, instanceId: instanceId, writeToken: token)
                    }
                }
                await waitForChatWrite(gate)
                if purging { await cache.purge(instanceId: instanceId) }
                else { await cache.removeChat(instanceId: instanceId, chatId: chat.id) }
                await gate.release()
                try await writing.value
                let reopened = AidenChatCache(root: root)
                let home = await reopened.loadChatSummaries(instanceId: instanceId)
                let workspace = await reopened.loadChats(instanceId: instanceId, workspaceId: chat.workspaceId)
                if purging { XCTAssertNil(home); XCTAssertNil(workspace) }
                else { XCTAssertEqual(home?.summaries.count, 0); XCTAssertEqual(workspace?.count, 0) }
                // A new admitted owner remains usable after deletion/purge.
                try await cache.saveChat(chat, instanceId: instanceId, writeToken: cache.reserveChatWrite())
                try await cache.saveChatSummaries(summary, instanceId: instanceId, writeToken: cache.reserveChatWrite())
                let fresh = await reopened.loadChatSummaries(instanceId: instanceId)
                XCTAssertEqual(fresh?.summaries.map(\.id), [chat.id])
            }
        }
    }

    @MainActor
    func testOldMetadataCannotEraseFreshReadmissionAfterDeletionOrPurge() async throws {
        for purging in [false, true] {
            for writer in ["workspace", "home", "reconcile"] {
                let root = FileManager.default.temporaryDirectory.appending(path: "aiden-held-metadata-\(UUID())")
                defer { try? FileManager.default.removeItem(at: root) }
                let gate = AidenChatWriteTestGate()
                let cache = AidenChatCache(root: root, beforeMetadataWrite: { await gate.waitIfArmed() })
                let model = try await makeProgressLifecycleModel(mode: .denied, cache: cache)
                let chat = model.chat
                let instanceId = "instance-progress-lifecycle"
                let summary = AidenChatCache.SummarySnapshot(summaries: [AidenChatSummary(chat: chat)], nextCursor: nil)
                try await cache.saveChats([chat], instanceId: instanceId, workspaceId: chat.workspaceId, writeToken: cache.reserveChatWrite())
                try await cache.saveChatSummaries(summary, instanceId: instanceId, writeToken: cache.reserveChatWrite())
                let token = cache.reserveChatWrite()
                await gate.arm()
                let writing = Task {
                    switch writer {
                    case "workspace": try await cache.saveChats([chat], instanceId: instanceId, workspaceId: chat.workspaceId, writeToken: token)
                    case "home": try await cache.saveChatSummaries(summary, instanceId: instanceId, generation: 999, writeToken: token)
                    default: try await cache.reconcileChatSummary(chat, instanceId: instanceId, writeToken: token)
                    }
                }
                await waitForChatWrite(gate)
                if purging { await cache.purge(instanceId: instanceId) }
                else { await cache.removeChat(instanceId: instanceId, chatId: chat.id) }
                var freshChat = chat
                freshChat.title = "Fresh owner"
                try await cache.saveChat(freshChat, instanceId: instanceId, writeToken: cache.reserveChatWrite())
                try await cache.saveChats([freshChat], instanceId: instanceId, workspaceId: chat.workspaceId, writeToken: cache.reserveChatWrite())
                try await cache.saveChatSummaries(.init(summaries: [AidenChatSummary(chat: freshChat)], nextCursor: nil), instanceId: instanceId, writeToken: cache.reserveChatWrite())
                await gate.release()
                try await writing.value
                let reopened = AidenChatCache(root: root)
                let home = await reopened.loadChatSummaries(instanceId: instanceId)
                let workspace = await reopened.loadChats(instanceId: instanceId, workspaceId: chat.workspaceId)
                XCTAssertEqual(home?.summaries.map(\.title), ["Fresh owner"])
                XCTAssertEqual(workspace?.map(\.title), ["Fresh owner"])
            }
        }
    }

    @MainActor
    func testDeletionFencesMetadataWithAbsentFileOrRowAfterDetailReadmission() async throws {
        for existingRow in [false, true] {
            for writer in ["workspace", "home"] {
                let root = FileManager.default.temporaryDirectory.appending(path: "aiden-absent-metadata-\(UUID())")
                defer { try? FileManager.default.removeItem(at: root) }
                let gate = AidenChatWriteTestGate()
                let cache = AidenChatCache(root: root, beforeMetadataWrite: { await gate.waitIfArmed() })
                let model = try await makeProgressLifecycleModel(mode: .denied, cache: cache)
                let chat = model.chat
                let instanceId = "instance-progress-lifecycle"
                let other = AidenChat(id: "unrelated-chat", workspaceId: chat.workspaceId, title: "Retained row", providerId: chat.providerId, modelId: chat.modelId, messages: [], createdAt: chat.createdAt, updatedAt: chat.updatedAt, revision: chat.revision)
                if existingRow {
                    try await cache.saveChats([other], instanceId: instanceId, workspaceId: chat.workspaceId, writeToken: cache.reserveChatWrite())
                    try await cache.saveChatSummaries(.init(summaries: [AidenChatSummary(chat: other)], nextCursor: nil), instanceId: instanceId, writeToken: cache.reserveChatWrite())
                }
                let token = cache.reserveChatWrite()
                await gate.arm()
                let writing = Task {
                    if writer == "workspace" {
                        try await cache.saveChats([chat], instanceId: instanceId, workspaceId: chat.workspaceId, writeToken: token)
                    } else {
                        try await cache.saveChatSummaries(.init(summaries: [AidenChatSummary(chat: chat)], nextCursor: nil), instanceId: instanceId, writeToken: token)
                    }
                }
                await waitForChatWrite(gate)
                await cache.removeChat(instanceId: instanceId, chatId: chat.id)
                var fresh = chat
                fresh.title = "Fresh detail only"
                try await cache.saveChat(fresh, instanceId: instanceId, writeToken: cache.reserveChatWrite())
                await gate.release()
                try await writing.value
                let reopened = AidenChatCache(root: root)
                let workspace = await reopened.loadChats(instanceId: instanceId, workspaceId: chat.workspaceId)
                let home = await reopened.loadChatSummaries(instanceId: instanceId)
                XCTAssertEqual(workspace?.map(\.id), existingRow ? [other.id] : nil)
                // The stale pre-deletion write stays fenced; the fresh detail
                // re-admission owns its Home row under its newer token.
                XCTAssertEqual(Set(home?.summaries.map(\.id) ?? []), Set(existingRow ? [other.id, chat.id] : [chat.id]))
                XCTAssertEqual(home?.summaries.first(where: { $0.id == chat.id })?.title, fresh.title)
                XCTAssertEqual(home?.summaries.first(where: { $0.id == other.id })?.title, existingRow ? other.title : nil)
                // Fresh metadata admission and another installation remain usable.
                try await cache.saveChats([fresh, other], instanceId: instanceId, workspaceId: chat.workspaceId, writeToken: cache.reserveChatWrite())
                try await cache.saveChatSummaries(.init(summaries: [AidenChatSummary(chat: fresh), AidenChatSummary(chat: other)], nextCursor: nil), instanceId: instanceId, writeToken: cache.reserveChatWrite())
                try await cache.saveChats([chat], instanceId: "other-instance", workspaceId: chat.workspaceId, writeToken: token)
                let admitted = await reopened.loadChats(instanceId: instanceId, workspaceId: chat.workspaceId)
                let isolated = await reopened.loadChats(instanceId: "other-instance", workspaceId: chat.workspaceId)
                XCTAssertEqual(admitted?.map(\.title), [fresh.title, other.title])
                XCTAssertEqual(isolated?.map(\.id), [chat.id])
            }
        }
    }

    @MainActor
    func testMetadataCannotWriteWhileChatRemovalCleanupIsPending() async throws {
        for writer in ["workspace", "home"] {
            let root = FileManager.default.temporaryDirectory.appending(path: "aiden-pending-metadata-\(UUID())")
            defer { try? FileManager.default.removeItem(at: root) }
            let cache = AidenChatCache(root: root)
            let model = try await makeProgressLifecycleModel(mode: .denied, cache: cache)
            let chat = model.chat
            let instance = "instance-progress-lifecycle"
            let other = AidenChat(id: "unrelated-chat", workspaceId: chat.workspaceId, title: "Retained row", providerId: chat.providerId, modelId: chat.modelId, messages: [], createdAt: chat.createdAt, updatedAt: chat.updatedAt, revision: chat.revision)
            try await cache.saveChats([other], instanceId: instance, workspaceId: chat.workspaceId, writeToken: cache.reserveChatWrite())
            try await cache.saveChatSummaries(.init(summaries: [AidenChatSummary(chat: other)], nextCursor: nil), instanceId: instance, writeToken: cache.reserveChatWrite())
            let oldToken = cache.reserveChatWrite()
            let gate = AidenChatWriteTestGate()
            let lifetime = cache.registerLifetime(instanceId: instance, chatId: chat.id)
            lifetime.onRemovalCleanup = { await gate.waitIfArmed() }
            await gate.arm()
            let removing = Task { await cache.removeChat(instanceId: instance, chatId: chat.id) }
            await waitForChatWrite(gate)
            for token in [oldToken, cache.reserveChatWrite()] {
                if writer == "workspace" {
                    try await cache.saveChats([chat], instanceId: instance, workspaceId: chat.workspaceId, writeToken: token)
                } else {
                    try await cache.saveChatSummaries(.init(summaries: [AidenChatSummary(chat: chat)], nextCursor: nil), instanceId: instance, writeToken: token)
                }
            }
            let reopened = AidenChatCache(root: root)
            let list = await reopened.loadChats(instanceId: instance, workspaceId: chat.workspaceId)
            let home = await reopened.loadChatSummaries(instanceId: instance)
            XCTAssertEqual(list?.map(\.id), [other.id])
            XCTAssertEqual(home?.summaries.map(\.id), [other.id])
            try await cache.saveChats([chat], instanceId: "other-instance", workspaceId: chat.workspaceId, writeToken: oldToken)
            let isolated = await reopened.loadChats(instanceId: "other-instance", workspaceId: chat.workspaceId)
            XCTAssertEqual(isolated?.map(\.id), [chat.id])
            await gate.release()
            await removing.value
        }
    }

    @MainActor
    func testPendingEraMetadataPreservesUnrelatedRowsAfterCleanupAndReadmission() async throws {
        let cachedCursor = "cur_cached." + String(repeating: "a", count: 43)
        let incomingCursor = "cur_incoming." + String(repeating: "b", count: 43)
        let freshCursor = "cur_fresh." + String(repeating: "c", count: 43)
        for cursor in [cachedCursor, incomingCursor, freshCursor] {
            XCTAssertTrue(AidenChatSummaryPage.isValidCursor(cursor))
        }
        for existing in ["absent", "unrelated", "both", "cached-nil"] {
            for writer in ["workspace", "home", "reconcile"] {
                for delayed in [false, true] {
                    let root = FileManager.default.temporaryDirectory.appending(path: "aiden-cleanup-epoch-\(UUID())")
                    defer { try? FileManager.default.removeItem(at: root) }
                    let writeGate = AidenChatWriteTestGate()
                    let cleanupGate = AidenChatWriteTestGate()
                    let cache = AidenChatCache(root: root, beforeMetadataWrite: { await writeGate.waitIfArmed() })
                    let model = try await makeProgressLifecycleModel(mode: .denied, cache: cache)
                    let chat = model.chat
                    let instance = "instance-progress-lifecycle"
                    var other = AidenChat(id: "unrelated-chat", workspaceId: chat.workspaceId, title: "Old unrelated", providerId: chat.providerId, modelId: chat.modelId, messages: [], createdAt: chat.createdAt, updatedAt: chat.updatedAt, revision: chat.revision)
                    let omitted = AidenChat(id: "omitted-chat", workspaceId: chat.workspaceId, title: "Preserved omitted", providerId: chat.providerId, modelId: chat.modelId, messages: [], createdAt: chat.createdAt, updatedAt: chat.updatedAt, revision: chat.revision)
                    if existing != "absent" {
                        let rows = existing == "both" ? [chat, other, omitted] : [other, omitted]
                        try await cache.saveChats(rows, instanceId: instance, workspaceId: chat.workspaceId, writeToken: cache.reserveChatWrite())
                        try await cache.saveChatSummaries(.init(summaries: AidenChatSummaryPage.merged(current: [], appending: rows.map { AidenChatSummary(chat: $0) }), nextCursor: existing == "cached-nil" ? nil : cachedCursor), instanceId: instance, writeToken: cache.reserveChatWrite())
                    }
                    let preRemovalToken = cache.reserveChatWrite()
                    let lifetime = cache.registerLifetime(instanceId: instance, chatId: chat.id)
                    lifetime.onRemovalCleanup = { await cleanupGate.waitIfArmed() }
                    await cleanupGate.arm()
                    let removing = Task { await cache.removeChat(instanceId: instance, chatId: chat.id) }
                    await waitForChatWrite(cleanupGate)
                    var staleOther = other
                    staleOther.title = "Stale pre-removal"
                    try await cache.saveChats([staleOther], instanceId: instance, workspaceId: chat.workspaceId, writeToken: preRemovalToken)
                    try await cache.saveChatSummaries(.init(summaries: [AidenChatSummary(chat: staleOther)], nextCursor: nil), instanceId: instance, writeToken: preRemovalToken)
                    try await cache.reconcileChatSummary(staleOther, instanceId: instance, writeToken: preRemovalToken)
                    let preRows = await cache.loadChats(instanceId: instance, workspaceId: chat.workspaceId)
                    let preHome = await cache.loadChatSummaries(instanceId: instance)
                    XCTAssertEqual(preRows?.first(where: { $0.id == other.id })?.title, existing == "absent" ? nil : "Old unrelated")
                    XCTAssertEqual(preHome?.summaries.first(where: { $0.id == other.id })?.title, existing == "absent" ? nil : "Old unrelated")
                    other.title = "Updated unrelated"
                    let pendingToken = cache.reserveChatWrite()
                    if delayed { await writeGate.arm() }
                    let updatedOther = other
                    let writing = Task {
                        switch writer {
                        case "workspace": try await cache.saveChats([chat, updatedOther], instanceId: instance, workspaceId: chat.workspaceId, writeToken: pendingToken)
                        case "home": try await cache.saveChatSummaries(.init(summaries: [AidenChatSummary(chat: chat), AidenChatSummary(chat: updatedOther)], nextCursor: incomingCursor), instanceId: instance, generation: 999, writeToken: pendingToken)
                        default: try await cache.reconcileChatSummary(updatedOther, instanceId: instance, writeToken: pendingToken)
                        }
                    }
                    if delayed { await waitForChatWrite(writeGate) }
                    else { try await writing.value }
                    await cleanupGate.release()
                    await removing.value
                    var fresh = chat
                    fresh.title = "Fresh detail"
                    try await cache.saveChat(fresh, instanceId: instance, writeToken: cache.reserveChatWrite())
                    await writeGate.release()
                    try await writing.value
                    let reopened = AidenChatCache(root: root)
                    if writer == "workspace" {
                        let rows = await reopened.loadChats(instanceId: instance, workspaceId: chat.workspaceId)
                        XCTAssertEqual(Set(rows?.map(\.id) ?? []), Set(existing == "absent" ? [other.id] : [other.id, omitted.id]), "\(existing)/\(writer)/\(delayed)")
                        XCTAssertEqual(rows?.first(where: { $0.id == other.id })?.title, "Updated unrelated", "\(existing)/\(writer)/\(delayed)")
                    } else {
                        let rows = await reopened.loadChatSummaries(instanceId: instance)
                        // The fresh detail re-admission owns the removed chat's
                        // Home row; the pending-era write cannot touch it.
                        XCTAssertEqual(Set(rows?.summaries.map(\.id) ?? []), Set(existing == "absent" ? [other.id, chat.id] : [other.id, omitted.id, chat.id]), "\(existing)/\(writer)/\(delayed)")
                        XCTAssertEqual(rows?.summaries.first(where: { $0.id == chat.id })?.title, fresh.title, "\(existing)/\(writer)/\(delayed)")
                        XCTAssertEqual(rows?.summaries.first(where: { $0.id == other.id })?.title, "Updated unrelated", "\(existing)/\(writer)/\(delayed)")
                        // With no cached page the incoming cursor is retained, unless
                        // the delayed write lands after the fresh detail projection
                        // already created a cached page (whose cursor it keeps).
                        XCTAssertEqual(rows?.nextCursor, existing == "absent" ? (writer == "home" && !delayed ? incomingCursor : nil) : (existing == "cached-nil" ? nil : cachedCursor), "\(existing)/\(writer)/\(delayed)")
                    }
                    if writer == "home" {
                        try await cache.saveChatSummaries(.init(summaries: [AidenChatSummary(chat: fresh)], nextCursor: freshCursor), instanceId: instance, generation: 1, writeToken: cache.reserveChatWrite())
                        let freshHome = await reopened.loadChatSummaries(instanceId: instance)
                        XCTAssertEqual(freshHome?.summaries.map(\.title), [fresh.title])
                        XCTAssertEqual(freshHome?.nextCursor, freshCursor)
                    }
                    let rejectedDetail = try await cache.saveChat(chat, instanceId: instance, writeToken: pendingToken)
                    XCTAssertFalse(rejectedDetail)
                    XCTAssertFalse(cache.isChatWriteRetained(pendingToken, instanceId: instance, chatId: chat.id))
                    XCTAssertTrue(cache.isChatWriteRetained(pendingToken, instanceId: instance, chatId: other.id))
                }
            }
        }
    }

    @MainActor
    func testPendingMetadataCannotReplaceFreshFullSnapshotAfterRemovalOrPurge() async throws {
        let freshCursor = "cur_fresh." + String(repeating: "d", count: 43)
        XCTAssertTrue(AidenChatSummaryPage.isValidCursor(freshCursor))
        for purging in [false, true] {
            let root = FileManager.default.temporaryDirectory.appending(path: "aiden-finished-cleanup-\(UUID())")
            defer { try? FileManager.default.removeItem(at: root) }
            let cache = AidenChatCache(root: root)
            let model = try await makeProgressLifecycleModel(mode: .denied, cache: cache)
            let chat = model.chat
            let instance = "instance-progress-lifecycle"
            let cleanupGate = AidenChatWriteTestGate()
            let lifetime = cache.registerLifetime(instanceId: instance, chatId: chat.id)
            lifetime.onRemovalCleanup = { await cleanupGate.waitIfArmed() }
            await cleanupGate.arm()
            let removing = Task {
                if purging { await cache.purge(instanceId: instance) }
                else { await cache.removeChat(instanceId: instance, chatId: chat.id) }
            }
            await waitForChatWrite(cleanupGate)
            let pendingToken = cache.reserveChatWrite()
            await cleanupGate.release()
            await removing.value
            var fresh = chat
            fresh.title = "Fresh full snapshot"
            try await cache.saveChat(fresh, instanceId: instance, writeToken: cache.reserveChatWrite())
            try await cache.saveChats([fresh], instanceId: instance, workspaceId: chat.workspaceId, writeToken: cache.reserveChatWrite())
            try await cache.saveChatSummaries(.init(summaries: [AidenChatSummary(chat: fresh)], nextCursor: freshCursor), instanceId: instance, generation: 1, writeToken: cache.reserveChatWrite())
            try await cache.saveChats([chat], instanceId: instance, workspaceId: chat.workspaceId, writeToken: pendingToken)
            try await cache.saveChatSummaries(.init(summaries: [AidenChatSummary(chat: chat)], nextCursor: nil), instanceId: instance, generation: 999, writeToken: pendingToken)
            try await cache.reconcileChatSummary(chat, instanceId: instance, writeToken: pendingToken)
            let reopened = AidenChatCache(root: root)
            let rows = await reopened.loadChats(instanceId: instance, workspaceId: chat.workspaceId)
            let home = await reopened.loadChatSummaries(instanceId: instance)
            XCTAssertEqual(rows?.map(\.title), [fresh.title])
            XCTAssertEqual(home?.summaries.map(\.title), [fresh.title])
            XCTAssertEqual(home?.nextCursor, freshCursor)
            try await cache.saveChats([chat], instanceId: "other-instance", workspaceId: chat.workspaceId, writeToken: pendingToken)
            let isolated = await reopened.loadChats(instanceId: "other-instance", workspaceId: chat.workspaceId)
            XCTAssertEqual(isolated?.map(\.id), [chat.id])
        }
    }

    func testAttachmentImageValidationAndProtectedCacheFailClosed() async throws {
        let renderer = UIGraphicsImageRenderer(size: CGSize(width: 24, height: 16))
        let png = renderer.pngData { context in
            UIColor.systemPink.setFill()
            context.fill(CGRect(x: 0, y: 0, width: 24, height: 16))
        }
        let attachment = AidenMessageAttachment(
            id: "attachment-image-1",
            name: "Preview.png",
            mimeType: "image/png",
            kind: .image,
            size: png.count
        )
        XCTAssertEqual(
            AidenAttachmentImageValidation.validatedData(
                png,
                mimeType: attachment.mimeType,
                declaredSize: attachment.size
            ),
            png
        )
        XCTAssertNil(AidenAttachmentImageValidation.validatedData(
            png,
            mimeType: "image/jpeg",
            declaredSize: png.count
        ))
        XCTAssertNil(AidenAttachmentImageValidation.validatedData(
            png,
            mimeType: "image/png",
            declaredSize: png.count + 1
        ))

        let root = FileManager.default.temporaryDirectory
            .appending(path: "aiden-attachment-cache-tests-\(UUID().uuidString)", directoryHint: .isDirectory)
        defer { try? FileManager.default.removeItem(at: root) }
        let cache = AidenChatCache(root: root)
        try await cache.saveAttachmentImage(
            png,
            instanceId: "instance-a",
            deviceId: "device-a",
            chatId: "chat-a",
            attachment: attachment,
            writeToken: cache.reserveChatWrite()
        )
        let cachedImage = await cache.attachmentImage(
            instanceId: "instance-a",
            deviceId: "device-a",
            chatId: "chat-a",
            attachment: attachment
        )
        XCTAssertEqual(cachedImage, png)
        let wrongDeviceImage = await cache.attachmentImage(
            instanceId: "instance-a",
            deviceId: "device-b",
            chatId: "chat-a",
            attachment: attachment
        )
        XCTAssertNil(wrongDeviceImage)
        await cache.removeChat(instanceId: "instance-a", chatId: "chat-a")
        let removedImage = await cache.attachmentImage(
            instanceId: "instance-a",
            deviceId: "device-a",
            chatId: "chat-a",
            attachment: attachment
        )
        XCTAssertNil(removedImage)
    }

    func testAttachmentThumbnailDownsamplesOffTheDisplayPath() async throws {
        let renderer = UIGraphicsImageRenderer(size: CGSize(width: 1_200, height: 800))
        let data = renderer.pngData { context in
            UIColor.systemBlue.setFill()
            context.fill(CGRect(x: 0, y: 0, width: 1_200, height: 800))
        }
        let decodedImage = await AidenAttachmentImageDecoding.thumbnail(
            data: data,
            maximumPixelSize: 320
        )
        let image = try XCTUnwrap(decodedImage)
        XCTAssertLessThanOrEqual(max(image.size.width, image.size.height), 320)
        XCTAssertEqual(image.size.width / image.size.height, 1.5, accuracy: 0.02)
    }

    func testPersistedMessageOutcomesUseFixedSafePresentation() {
        XCTAssertEqual(
            AidenMessageOutcomePresentation.make(.init(
                status: .failed,
                category: "authentication",
                attempts: 1,
                retryExhausted: false
            )),
            .init(
                title: "Generation failed",
                detail: "The model provider rejected its credentials. Check Provider Settings in Aiden Agent on your computer.",
                symbol: "exclamationmark.triangle",
                isFailure: true
            )
        )
        XCTAssertEqual(
            AidenMessageOutcomePresentation.make(.init(
                status: .failed,
                category: "invalid_request",
                attempts: 1,
                retryExhausted: false
            )).detail,
            "The model provider could not accept this request. For a Bot, change its model in Edit Bot; for a Workspace chat, use the composer."
        )
        XCTAssertEqual(
            AidenMessageOutcomePresentation.make(.init(
                status: .failed,
                category: "private-provider-detail",
                attempts: nil,
                retryExhausted: nil
            )).detail,
            "The model provider could not complete this response."
        )
        XCTAssertEqual(
            AidenMessageOutcomePresentation.make(.init(
                status: .cancelled,
                category: nil,
                attempts: nil,
                retryExhausted: nil
            )).title,
            "Response cancelled"
        )
    }

    func testTerminalStreamCursorGetsExactlyOneFinalReplayBeforeCleanup() {
        var gate = AidenTerminalReplayGate()
        XCTAssertFalse(gate.shouldReplay(.running))
        XCTAssertTrue(gate.shouldReplay(.cancelled))
        XCTAssertFalse(gate.shouldReplay(.cancelled))
        XCTAssertFalse(gate.shouldReplay(.error))
    }

    func testTerminalReconciliationRetriesIndefinitelyWithACappedJitteredBackoff() {
        func delay(_ attempt: Int, _ unit: Double) -> Int {
            AidenTerminalReconciliation.retryDelayMilliseconds(attempt: attempt, randomUnit: { unit })
        }
        // The lowest draw keeps half of each exponential step, so retries
        // still back off; the highest draw never exceeds that step.
        XCTAssertEqual(delay(-1, 0), 500)
        XCTAssertEqual(delay(0, 0), 500)
        XCTAssertEqual(delay(1, 0), 1_000)
        XCTAssertEqual(delay(4, 0), 8_000)
        XCTAssertEqual(delay(0, 0.999_999), 999)
        XCTAssertEqual(delay(4, 0.999_999), 15_999)
        // Attempts past the cap never wait longer than 30 seconds, even with
        // an out-of-range random source.
        XCTAssertEqual(delay(500, 0), 15_000)
        XCTAssertEqual(delay(500, 1), 30_000)
        XCTAssertEqual(delay(500, 7), 30_000)
        XCTAssertEqual(delay(500, -3), 15_000)

        // The default source spreads simultaneous reconnects instead of
        // aligning every device on the same instant.
        let draws = Set((0..<64).map { _ in AidenTerminalReconciliation.retryDelayMilliseconds(attempt: 3) })
        XCTAssertGreaterThan(draws.count, 1)
        XCTAssertTrue(draws.allSatisfy { (4_000...8_000).contains($0) })
    }

    func testTypedMissingStreamFallsBackToDurableChatReconciliation() throws {
        let gone = try AidenRemoteJSONDecoder.decode(
            AidenRemoteErrorEnvelope.self,
            from: Data(#"{"error":{"code":"stream_gone","message":"Gone","requestId":"req-1","retryable":false}}"#.utf8)
        )
        let notFound = try AidenRemoteJSONDecoder.decode(
            AidenRemoteErrorEnvelope.self,
            from: Data(#"{"error":{"code":"not_found","message":"Missing","requestId":"req-2","retryable":false}}"#.utf8)
        )
        let transient = try AidenRemoteJSONDecoder.decode(
            AidenRemoteErrorEnvelope.self,
            from: Data(#"{"error":{"code":"internal_error","message":"Retry","requestId":"req-3","retryable":true}}"#.utf8)
        )

        XCTAssertTrue(AidenTerminalReconciliation.isDefinitiveMissingStream(
            AidenRemoteClientError.server(statusCode: 404, body: gone.error)
        ))
        XCTAssertTrue(AidenTerminalReconciliation.isDefinitiveMissingStream(
            AidenRemoteClientError.server(statusCode: 404, body: notFound.error)
        ))
        XCTAssertFalse(AidenTerminalReconciliation.isDefinitiveMissingStream(
            AidenRemoteClientError.server(statusCode: 503, body: transient.error)
        ))
        XCTAssertFalse(AidenTerminalReconciliation.isDefinitiveMissingStream(
            AidenRemoteClientError.unexpectedStatus(404)
        ))
    }

    func testMissingStreamResolutionNeverReusesAnEarlierTurnOutcome() {
        let earlierFailed = AidenChatMessage(
            id: "assistant-old",
            role: .assistant,
            text: "",
            outcome: AidenMessageOutcome(
                status: .failed,
                category: "network",
                attempts: 1,
                retryExhausted: false
            ),
            createdAt: Date(timeIntervalSince1970: 1)
        )
        let earlierComplete = AidenChatMessage(
            id: "assistant-complete",
            role: .assistant,
            text: "Done",
            createdAt: Date(timeIntervalSince1970: 2)
        )
        let currentUser = AidenChatMessage(
            id: "user-current",
            role: .user,
            text: "Continue",
            createdAt: Date(timeIntervalSince1970: 3)
        )

        XCTAssertEqual(
            AidenMissingStreamResolution.resolve(messages: [earlierFailed, currentUser]),
            .interrupted
        )
        XCTAssertEqual(
            AidenMissingStreamResolution.resolve(messages: [earlierComplete, currentUser]),
            .interrupted
        )
        XCTAssertEqual(
            AidenMissingStreamResolution.resolve(messages: [currentUser, earlierComplete]),
            .complete
        )
    }

    func testFullscreenAttachmentGalleryOnlyKeepsTheSelectedPageAndNeighborsActive() {
        XCTAssertTrue(AidenAttachmentGalleryWindow.contains(index: 0, selectedIndex: 0, count: 20))
        XCTAssertTrue(AidenAttachmentGalleryWindow.contains(index: 9, selectedIndex: 10, count: 20))
        XCTAssertTrue(AidenAttachmentGalleryWindow.contains(index: 10, selectedIndex: 10, count: 20))
        XCTAssertTrue(AidenAttachmentGalleryWindow.contains(index: 11, selectedIndex: 10, count: 20))
        XCTAssertFalse(AidenAttachmentGalleryWindow.contains(index: 8, selectedIndex: 10, count: 20))
        XCTAssertFalse(AidenAttachmentGalleryWindow.contains(index: 19, selectedIndex: 10, count: 20))
        XCTAssertFalse(AidenAttachmentGalleryWindow.contains(index: -1, selectedIndex: 0, count: 20))
        XCTAssertFalse(AidenAttachmentGalleryWindow.contains(index: 0, selectedIndex: 0, count: 0))
    }

    func testInlineCardDeckPagesWithBoundedVisibleNeighborsAndFlicks() {
        XCTAssertEqual(AidenInlineCardDeckLayout.viewportAspectRatio, 1)
        XCTAssertEqual(AidenInlineCardDeckLayout.singleImageCornerRadius, 16)
        XCTAssertEqual(AidenInlineCardDeckLayout.cardCornerRadius, 18)
        XCTAssertTrue(AidenInlineCardDeckLayout.isVisible(index: 0, selection: 0, count: 5))
        XCTAssertTrue(AidenInlineCardDeckLayout.isVisible(index: 1, selection: 0, count: 5))
        XCTAssertFalse(AidenInlineCardDeckLayout.isVisible(index: 2, selection: 0, count: 5))
        XCTAssertFalse(AidenInlineCardDeckLayout.isVisible(index: 3, selection: 0, count: 5))
        XCTAssertEqual(
            AidenInlineCardDeckLayout.resistedTranslation(
                current: 0,
                count: 5,
                translation: 100
            ),
            22,
            accuracy: 0.001
        )
        XCTAssertEqual(
            AidenInlineCardDeckLayout.resistedTranslation(
                current: 1,
                count: 5,
                translation: -100
            ),
            -100,
            accuracy: 0.001
        )
        XCTAssertEqual(
            AidenInlineCardDeckLayout.dragProgress(translation: -80, width: 320),
            0.25,
            accuracy: 0.001
        )
        XCTAssertEqual(
            AidenInlineCardDeckLayout.selectedCardOffset(translation: -80),
            -70.4,
            accuracy: 0.001
        )
        XCTAssertEqual(
            AidenInlineCardDeckLayout.preferredBackgroundIndex(
                selection: 2,
                count: 5,
                translation: -40
            ),
            3
        )
        XCTAssertEqual(
            AidenInlineCardDeckLayout.preferredBackgroundIndex(
                selection: 2,
                count: 5,
                translation: 40
            ),
            1
        )
        XCTAssertEqual(
            AidenInlineCardDeckLayout.preferredBackgroundIndex(
                selection: 0,
                count: 5,
                translation: 40
            ),
            1
        )
        XCTAssertEqual(
            AidenInlineCardDeckLayout.resolvedSelection(
                current: 1,
                count: 5,
                translation: -20,
                predictedTranslation: -120
            ),
            2
        )
        XCTAssertEqual(
            AidenInlineCardDeckLayout.resolvedSelection(
                current: 1,
                count: 5,
                translation: 20,
                predictedTranslation: 30
            ),
            1
        )
        XCTAssertEqual(
            AidenInlineCardDeckLayout.resolvedSelection(
                current: 0,
                count: 5,
                translation: 120,
                predictedTranslation: 160
            ),
            0
        )
    }

    func testInlineCardDeckAnchorsToTheMessageSenderEdge() {
        XCTAssertEqual(AidenMessageMediaEdge.forRole(.user), .trailing)
        XCTAssertEqual(AidenMessageMediaEdge.forRole(.assistant), .leading)
        XCTAssertLessThan(AidenMessageMediaEdge.trailing.backgroundRotationDegrees, 0)
        XCTAssertGreaterThan(AidenMessageMediaEdge.leading.backgroundRotationDegrees, 0)
    }

    func testUserImageAttachmentsSitOutsideTheTextBubble() {
        XCTAssertTrue(AidenMessageContentSurface.usesRaisedBubble(role: .user, content: .text))
        XCTAssertTrue(AidenMessageContentSurface.usesRaisedBubble(
            role: .user,
            content: .fallbackAttachment
        ))
        XCTAssertFalse(AidenMessageContentSurface.usesRaisedBubble(
            role: .user,
            content: .imageAttachment
        ))
        XCTAssertFalse(AidenMessageContentSurface.usesRaisedBubble(
            role: .assistant,
            content: .text
        ))
    }

    func testAttachmentThumbnailCacheSeparatesContentAndRequestedResolution() {
        let imageA = Data("image-a".utf8)
        let imageB = Data("image-b".utf8)
        let key = AidenAttachmentThumbnailCacheKey.make(data: imageA, maximumPixelSize: 960)

        XCTAssertEqual(
            key,
            AidenAttachmentThumbnailCacheKey.make(data: imageA, maximumPixelSize: 960)
        )
        XCTAssertNotEqual(
            key,
            AidenAttachmentThumbnailCacheKey.make(data: imageB, maximumPixelSize: 960)
        )
        XCTAssertNotEqual(
            key,
            AidenAttachmentThumbnailCacheKey.make(data: imageA, maximumPixelSize: 2_560)
        )
    }

    func testPhotoLibraryUsageDescriptionIsExplicitAndSaveOnly() throws {
        let value = try XCTUnwrap(
            Bundle.main.object(forInfoDictionaryKey: "NSPhotoLibraryAddUsageDescription") as? String
        )
        XCTAssertTrue(value.contains("only when you choose"))
        XCTAssertTrue(value.contains("Save Image"))
    }

    func testAttachmentModelsRoundTripMetadataWithoutInlineContents() throws {
        let json = """
        {"id":"message-1","role":"user","text":"",
        "attachments":[{"id":"att_\(String(repeating: "A", count: 43))","name":"notes.md",
        "mimeType":"text/markdown","kind":"text","size":7}],
        "createdAt":"2026-08-19T07:00:00.000Z"}
        """
        let message = try AidenRemoteJSONDecoder.decode(AidenChatMessage.self, from: Data(json.utf8))
        XCTAssertEqual(message.attachments?.first?.name, "notes.md")
        let encoded = try JSONEncoder().encode(message)
        let object = try XCTUnwrap(JSONSerialization.jsonObject(with: encoded) as? [String: Any])
        let attachment = try XCTUnwrap((object["attachments"] as? [[String: Any]])?.first)
        XCTAssertNil(attachment["text"])
        XCTAssertNil(attachment["data"])
        XCTAssertNil(attachment["path"])
    }

    func testAttachmentReferenceValidationFailsClosed() {
        let valid = AidenAttachmentReference(
            id: "att_\(String(repeating: "A", count: 43))",
            name: "notes.md",
            mimeType: "text/markdown",
            kind: .text,
            size: 7,
            expiresAt: Date().addingTimeInterval(60)
        )
        XCTAssertTrue(valid.isValid())
        XCTAssertFalse(AidenAttachmentReference(
            id: valid.id,
            name: "../notes.md",
            mimeType: valid.mimeType,
            kind: valid.kind,
            size: valid.size,
            expiresAt: valid.expiresAt
        ).isValid())
        XCTAssertFalse(AidenAttachmentReference(
            id: "attachment-1",
            name: valid.name,
            mimeType: "application/octet-stream",
            kind: valid.kind,
            size: valid.size,
            expiresAt: valid.expiresAt
        ).isValid())
        XCTAssertFalse(AidenAttachmentReference(
            id: valid.id,
            name: valid.name,
            mimeType: valid.mimeType,
            kind: valid.kind,
            size: valid.size,
            expiresAt: Date().addingTimeInterval(-1)
        ).isValid())
    }

    func testTextAttachmentPreparationIsBoundedUTF8AndAllowlisted() throws {
        let upload = try AidenAttachmentPreparation.textUpload(
            data: Data("let value = 1".utf8),
            name: "Example.swift",
            mimeType: "application/octet-stream"
        )
        XCTAssertEqual(
            upload,
            .text(name: "Example.swift", mimeType: "text/plain", text: "let value = 1")
        )
        XCTAssertThrowsError(
            try AidenAttachmentPreparation.textUpload(
                data: Data([0xC3, 0x28]),
                name: "bad.txt",
                mimeType: "text/plain"
            )
        ) { XCTAssertEqual($0 as? AidenAttachmentPreparationError, .invalidText) }
        XCTAssertThrowsError(
            try AidenAttachmentPreparation.textUpload(
                data: Data(repeating: 0x61, count: AidenAttachmentPreparation.maximumTextBytes + 1),
                name: "large.txt",
                mimeType: "text/plain"
            )
        ) { XCTAssertEqual($0 as? AidenAttachmentPreparationError, .fileTooLarge) }
    }

    func testImageAttachmentPreparationPreservesValidPNGBytesAndExtension() throws {
        let format = UIGraphicsImageRendererFormat.default()
        format.scale = 1
        let renderer = UIGraphicsImageRenderer(
            size: CGSize(width: 4_096, height: 2_048),
            format: format
        )
        let source = renderer.pngData { context in
            UIColor.systemBlue.setFill()
            context.fill(CGRect(x: 0, y: 0, width: 4_096, height: 2_048))
        }
        let upload = try AidenAttachmentPreparation.imageUpload(data: source, name: "camera.heic")
        guard case .image(let name, let mimeType, let data) = upload else {
            return XCTFail("Expected an image upload")
        }
        XCTAssertEqual(name, "camera.png")
        XCTAssertEqual(mimeType, "image/png")
        XCTAssertEqual(data, source)
        XCTAssertLessThanOrEqual(data.count, AidenAttachmentPreparation.maximumImageBytes)
    }

    func testImageAttachmentPreparationDoesNotFlattenTransparentPNG() throws {
        let format = UIGraphicsImageRendererFormat.default()
        format.scale = 1
        format.opaque = false
        let source = UIGraphicsImageRenderer(size: CGSize(width: 32, height: 32), format: format).pngData { context in
            UIColor.clear.setFill()
            context.fill(CGRect(x: 0, y: 0, width: 32, height: 32))
            UIColor.systemPink.withAlphaComponent(0.5).setFill()
            context.fill(CGRect(x: 8, y: 8, width: 16, height: 16))
        }
        let upload = try AidenAttachmentPreparation.imageUpload(data: source, name: "diagram.png")
        guard case .image(let name, let mimeType, let data) = upload else {
            return XCTFail("Expected an image upload")
        }
        XCTAssertEqual(name, "diagram.png")
        XCTAssertEqual(mimeType, "image/png")
        XCTAssertEqual(data, source)
    }

    func testImageAttachmentValidationRejectsTruncatedPixelData() throws {
        let source = UIGraphicsImageRenderer(size: CGSize(width: 64, height: 64)).pngData { context in
            UIColor.systemBlue.setFill()
            context.fill(CGRect(x: 0, y: 0, width: 64, height: 64))
        }
        let truncated = Data(source.prefix(source.count / 2))
        XCTAssertNil(AidenAttachmentImageValidation.validatedData(
            truncated,
            mimeType: "image/png",
            declaredSize: truncated.count
        ))
    }

    func testTextFilePreparationReadsABoundedPrefixAndMarksTruncation() throws {
        let url = FileManager.default.temporaryDirectory.appending(path: "aiden-attachment-\(UUID().uuidString).txt")
        defer { try? FileManager.default.removeItem(at: url) }
        try Data(repeating: 0x61, count: AidenAttachmentPreparation.maximumTextBytes + 100).write(to: url)
        let upload = try AidenAttachmentPreparation.fileUpload(url: url)
        guard case .text(_, let mimeType, let text) = upload else {
            return XCTFail("Expected a text upload")
        }
        XCTAssertEqual(mimeType, "text/plain")
        XCTAssertTrue(text.hasSuffix("… [truncated]"))
        XCTAssertLessThanOrEqual(text.unicodeScalars.count, AidenAttachmentPreparation.maximumTextScalars)
        XCTAssertLessThanOrEqual(Data(text.utf8).count, AidenAttachmentPreparation.maximumTextBytes)
    }

    func testPhotoTransferPreservesOriginalNameWithoutDependingOnTemporaryExtension() throws {
        let url = FileManager.default.temporaryDirectory
            .appending(path: "aiden-extensionless-photo-\(UUID().uuidString)")
        defer { try? FileManager.default.removeItem(at: url) }
        let source = UIGraphicsImageRenderer(size: CGSize(width: 20, height: 20)).pngData { context in
            UIColor.systemPurple.setFill()
            context.fill(CGRect(x: 0, y: 0, width: 20, height: 20))
        }
        try source.write(to: url)

        let upload = try AidenAttachmentPreparation.fileUpload(
            url: url,
            preferredName: "Summer Photo.PNG",
            forceImage: true
        )
        guard case .image(let name, let mimeType, _) = upload else {
            return XCTFail("Expected an image upload")
        }
        XCTAssertEqual(name, "Summer Photo.png")
        XCTAssertEqual(mimeType, "image/png")
    }

    func testTurnAttemptTrackerReusesOnlyTheExactAmbiguousRequestKey() {
        var tracker = AidenTurnAttemptTracker()
        let request = AidenTurnStart(text: "Hello", attachmentIds: ["att_\(String(repeating: "A", count: 43))"])
        let first = tracker.key(for: request)
        XCTAssertEqual(tracker.key(for: request), first)
        XCTAssertNotEqual(tracker.key(for: AidenTurnStart(text: "Edited")), first)
        tracker.reset()
        XCTAssertNotEqual(tracker.key(for: request), first)
    }

    func testTurnRequestBuilderPreservesUploadedAttachmentReferences() {
        let firstID = "att_\(String(repeating: "A", count: 43))"
        let secondID = "att_\(String(repeating: "B", count: 43))"
        let attachments = [
            AidenAttachmentReference(
                id: firstID,
                name: "photo.jpg",
                mimeType: "image/jpeg",
                kind: .image,
                size: 128,
                expiresAt: Date(timeIntervalSince1970: 2_000_000_000)
            ),
            AidenAttachmentReference(
                id: secondID,
                name: "notes.md",
                mimeType: "text/markdown",
                kind: .text,
                size: 64,
                expiresAt: Date(timeIntervalSince1970: 2_000_000_000)
            ),
        ]

        let request = AidenTurnRequestBuilder.make(
            text: "Review these",
            providerId: "provider",
            modelId: "model",
            thinkingLevel: "high",
            attachments: attachments
        )

        XCTAssertEqual(request.attachmentIds, [firstID, secondID])
        XCTAssertNil(AidenTurnRequestBuilder.make(
            text: "No files",
            providerId: nil,
            modelId: nil,
            thinkingLevel: nil,
            attachments: []
        ).attachmentIds)
    }

    func testTurnRequestBuilderCarriesTheOpaqueSkillLease() throws {
        let entry = try AidenRemoteJSONDecoder.decode(
            AidenRemoteSkillCatalogEntry.self,
            from: Data(#"""
            {
                "invocationId": "sk1_\#(String(repeating: "a", count: 43))",
                "name": "engineering:review-code",
                "description": "Review the current changes.",
                "source": "workspace",
                "available": true
            }
            """#.utf8)
        )
        let request = AidenTurnRequestBuilder.make(
            text: "Review this",
            providerId: nil,
            modelId: nil,
            thinkingLevel: nil,
            attachments: [],
            skill: AidenSkillInvocation(entry: entry)
        )

        XCTAssertEqual(request.skill?.version, 1)
        XCTAssertEqual(request.skill?.invocationId, entry.invocationId)
        XCTAssertEqual(request.skill?.displayName, "engineering:review-code")
        XCTAssertEqual(request.skill?.source, .workspace)

        let encoded = try JSONEncoder().encode(request)
        let object = try XCTUnwrap(
            try JSONSerialization.jsonObject(with: encoded) as? [String: Any]
        )
        XCTAssertEqual(
            Set(object.keys),
            ["text", "skill"]
        )
        let skill = try XCTUnwrap(object["skill"] as? [String: Any])
        XCTAssertEqual(
            Set(skill.keys),
            ["version", "invocationId", "displayName", "source"]
        )
        XCTAssertEqual(skill["version"] as? Int, 1)

        XCTAssertNil(AidenTurnRequestBuilder.make(
            text: "Plain",
            providerId: nil,
            modelId: nil,
            thinkingLevel: nil,
            attachments: []
        ).skill)
    }

    func testComposerSuggestionQueryParsesOnlyTrailingTriggerTokens() {
        let skill = AidenComposerSuggestionQuery.parse(draft: "/rev")
        XCTAssertEqual(skill?.kind, .skill)
        XCTAssertEqual(skill?.query, "rev")
        if let skill {
            XCTAssertEqual(String("/rev"[skill.tokenRange]), "/rev")
        } else {
            XCTFail("Expected a skill trigger")
        }

        // A trigger mid-draft still opens while its token trails the text.
        let midTrigger = AidenComposerSuggestionQuery.parse(draft: "please /rev")
        XCTAssertEqual(midTrigger?.kind, .skill)
        XCTAssertEqual(midTrigger?.query, "rev")
        if let midTrigger {
            XCTAssertEqual(String("please /rev"[midTrigger.tokenRange]), "/rev")
        }
        // A completed token (whitespace after it) closes the palette.
        XCTAssertNil(AidenComposerSuggestionQuery.parse(draft: "please run /review now"))

        let trailingMention = AidenComposerSuggestionQuery.parse(draft: "hey @Sub")
        XCTAssertEqual(trailingMention?.kind, .mention)
        XCTAssertEqual(trailingMention?.query, "Sub")
        XCTAssertNil(AidenComposerSuggestionQuery.parse(draft: "hey @Sub ag"))

        // Triggers inside a token are ordinary text.
        XCTAssertNil(AidenComposerSuggestionQuery.parse(draft: "a/b"))
        XCTAssertNil(AidenComposerSuggestionQuery.parse(draft: "email me@x"))
        // An empty query is still an open palette request.
        XCTAssertEqual(AidenComposerSuggestionQuery.parse(draft: "/")?.query, "")
        XCTAssertEqual(AidenComposerSuggestionQuery.parse(draft: "@")?.query, "")
        XCTAssertNil(AidenComposerSuggestionQuery.parse(draft: "done "))
        XCTAssertNil(
            AidenComposerSuggestionQuery.parse(
                draft: "/" + String(repeating: "x", count: 300)
            )
        )
        // The whitespace class is the Unicode White_Space property — the same
        // set the Android parser pins explicitly. NEL and figure space open a
        // trigger; information separators do not.
        XCTAssertEqual(
            AidenComposerSuggestionQuery.parse(draft: "run\u{85}/rev")?.kind,
            .skill
        )
        XCTAssertEqual(
            AidenComposerSuggestionQuery.parse(draft: "see\u{2007}/rev")?.kind,
            .skill
        )
        XCTAssertNil(AidenComposerSuggestionQuery.parse(draft: "see\u{1C}/rev"))
    }

#if DEBUG
    @MainActor
    func testBotChatViewModelRejectsProviderAndModelPickerMutations() {
        var chat = sampleChat()
        chat.botId = "bot-life-manager"
        let model = AidenChatViewModel(readOnlyFixture: chat)

        model.selectProvider("google")
        model.selectModel("gemini-flash")

        XCTAssertTrue(model.usesPersistedBotModelAuthority)
        XCTAssertFalse(model.showsComposerModelControl)
        XCTAssertEqual(model.selectedProviderId, "openai")
        XCTAssertEqual(model.selectedModelId, "gpt-5.6")

        var workspaceChat = sampleChat()
        workspaceChat.botId = nil
        let workspaceModel = AidenChatViewModel(readOnlyFixture: workspaceChat)
        XCTAssertFalse(workspaceModel.usesPersistedBotModelAuthority)
        XCTAssertTrue(workspaceModel.showsComposerModelControl)
    }

    @MainActor
    func testBotImageAuthorityFailsClosedAndUsesSetupRecoveryForPendingImages() {
        var chat = sampleChat()
        chat.botId = "bot-life-manager"
        let model = AidenChatViewModel(readOnlyFixture: chat)

        XCTAssertFalse(model.acceptsImageAttachments)
        XCTAssertEqual(
            aidenImageSendRecovery(
                isBotChat: true,
                acceptsImages: model.acceptsImageAttachments,
                hasPendingImage: true
            ),
            .configureBotVision
        )

        model.setBotVisionModelSelection(AidenBotModelSelection(
            providerId: "provider-vision",
            modelId: "model-vision"
        ))
        XCTAssertTrue(model.acceptsImageAttachments)
        model.setBotVisionModelSelection(nil)
        model.setBotPrimarySupportsImages(true)
        XCTAssertTrue(model.acceptsImageAttachments)
    }

    @MainActor
    func testReadOnlyFixtureChatRejectsEveryLiveEntryPointWithoutMutatingItsChat() async {
        let chat = sampleChat()
        let model = AidenChatViewModel(readOnlyFixture: chat)
        var captureStarts = 0
        await model.startVoiceForLaunch(if: true) { captureStarts += 1 }

        XCTAssertFalse(model.isConnected)
        XCTAssertFalse(model.canSend)
        XCTAssertFalse(model.isLoading)
        XCTAssertFalse(model.isStreaming)
        XCTAssertTrue(model.isReadOnlyPresentation)

        model.draft = "This must stay local"
        await model.load()
        await model.send()
        let rejectedUploads = await model.upload([
            .text(name: "fixture.txt", mimeType: "text/plain", text: "fixture")
        ])
        await model.stop()
        await model.respondToApproval(.allow, approvalID: "stale")

        XCTAssertEqual(rejectedUploads, 1)
        XCTAssertEqual(model.chat, chat)
        XCTAssertEqual(model.draft, "This must stay local")
        XCTAssertTrue(model.pendingAttachments.isEmpty)
        XCTAssertNil(model.presentedError)
        XCTAssertEqual(captureStarts, 0, "A read-only chat cannot start microphone capture")
    }
#endif

    private func eventJSON(sequence: Int, type: String, payload: String) -> String {
        """
        {"protocolVersion":1,"streamId":"stream-1","sequence":\(sequence),
        "timestamp":"2026-08-19T07:00:00.000Z","type":"\(type)","terminal":false,"payload":\(payload)}
        """
    }

    private func sampleChat() -> AidenChat {
        AidenChat(
            id: "chat-1",
            workspaceId: "workspace-1",
            title: "Aiden chat",
            providerId: "openai",
            modelId: "gpt-5.6",
            messages: [
                AidenChatMessage(
                    id: "message-1",
                    role: .user,
                    text: "Hello",
                    createdAt: Date(timeIntervalSince1970: 1_787_100_000)
                ),
            ],
            createdAt: Date(timeIntervalSince1970: 1_787_100_000),
            updatedAt: Date(timeIntervalSince1970: 1_787_100_001),
            revision: "revision-1"
        )
    }
}


@MainActor
@Observable
private final class AidenChatComposerSwap {
    var showsComposer = true
    var appearances = 0
    var disappearances = 0
}

private struct AidenChatComposerSwapHost: View {
    let model: AidenChatViewModel
    let session: AidenComposerSession
    let swap: AidenChatComposerSwap
    @Namespace private var motion
    @State private var picker = AidenAttachmentPickerState()

    var body: some View {
        if swap.showsComposer {
            AidenComposerView(
                model: model,
                session: session,
                autoStartVoice: false,
                attachmentPicker: picker,
                motionNamespace: motion,
                canToggleAttachments: true,
                onToggleAttachmentPicker: {}
            )
            .onAppear { swap.appearances += 1 }
            .onDisappear { swap.disappearances += 1 }
        } else {
            Text("Which one?")
        }
    }
}

@MainActor
private final class AidenHeldAttachmentPreparation {
    private var continuation: CheckedContinuation<Void, Never>?
    /// A release before the preparation parks lets it pass straight through
    /// instead of suspending forever.
    private var released = false

    func wait(onStart: () -> Void) async {
        guard !released else { return onStart() }
        await withCheckedContinuation { continuation in
            self.continuation = continuation
            onStart()
        }
    }

    func release() {
        released = true
        continuation?.resume()
        continuation = nil
    }
}

private final class AidenHeldDraftReadFileManager: FileManager, @unchecked Sendable {
    private let lock = NSLock()
    private let release = DispatchSemaphore(value: 0)
    private var onRead: (@Sendable () -> Void)?
    private var timedOut = false

    var didTimeOut: Bool { lock.withLock { timedOut } }

    func holdNextRead(_ onRead: @escaping @Sendable () -> Void) {
        lock.withLock { self.onRead = onRead }
    }

    func releaseRead() { release.signal() }

    override func attributesOfItem(atPath path: String) throws -> [FileAttributeKey: Any] {
        let callback = lock.withLock {
            let callback = onRead
            onRead = nil
            return callback
        }
        if let callback {
            callback()
            if release.wait(timeout: .now() + 10) == .timedOut {
                lock.withLock { timedOut = true }
            }
        }
        return try super.attributesOfItem(atPath: path)
    }
}

private final class AidenChatProgressMemoryKeychain: KeychainStoring {
    private var values: [String: String] = [:]

    func save(_ value: String, forKey key: KeychainStore.Key) throws {
        values[key.rawValue] = value
    }

    func load(_ key: KeychainStore.Key) throws -> String? {
        values[key.rawValue]
    }

    func delete(_ key: KeychainStore.Key) throws {
        values[key.rawValue] = nil
    }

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

private final class AidenEpochRotationURLProtocolClient: NSObject, URLProtocolClient, @unchecked Sendable {
    enum Event: Equatable, Sendable { case response, data(Data), finished, cancelled, failed }
    private let lock = NSLock()
    private var recorded: [Event] = []
    private let onEvent: @Sendable (Event) -> Void

    init(onEvent: @escaping @Sendable (Event) -> Void) { self.onEvent = onEvent }
    var events: [Event] { lock.withLock { recorded } }
    private func record(_ event: Event) {
        lock.withLock { recorded.append(event) }
        onEvent(event)
    }
    func urlProtocol(_ protocol: URLProtocol, wasRedirectedTo request: URLRequest, redirectResponse: URLResponse) {}
    func urlProtocol(_ protocol: URLProtocol, cachedResponseIsValid cachedResponse: CachedURLResponse) {}
    func urlProtocol(_ protocol: URLProtocol, didReceive response: URLResponse, cacheStoragePolicy policy: URLCache.StoragePolicy) { record(.response) }
    func urlProtocol(_ protocol: URLProtocol, didLoad data: Data) { record(.data(data)) }
    func urlProtocolDidFinishLoading(_ protocol: URLProtocol) { record(.finished) }
    func urlProtocol(_ protocol: URLProtocol, didFailWithError error: Error) { record(aidenIsCancellation(error) ? .cancelled : .failed) }
    func urlProtocol(_ protocol: URLProtocol, didReceive challenge: URLAuthenticationChallenge) {}
    func urlProtocol(_ protocol: URLProtocol, didCancel challenge: URLAuthenticationChallenge) {}
}

private final class AidenChatProgressLifecycleURLProtocol: URLProtocol, @unchecked Sendable {
    enum Mode: Sendable, Equatable {
        case denied
        case finite
        case open
        case rosterFailsAfterFirst
        case rosterEpochRotates
        case controls
        case legacyControls
        case mismatchedStop
        case mismatchedApproval
        case cancelledControls
        case revokedControls
        case unsupportedControls
        case agentInterrupt
        /// Controls plus question prompts, with a live event stream the test
        /// can push frames into.
        case questions
    }

    typealias Override = @Sendable (URLRequest) -> (Int, String, Data)?
    /// An override status that drops the connection instead of answering,
    /// as when the Mac commits a write but its response is lost.
    static let connectionLostStatus = -1
    /// An override status that answers 200 with the given body and keeps the
    /// response open, so the test can push further frames with `pushEvent`.
    static let openEventStreamStatus = -2
    /// An override status that fails the request with `URLError(.cancelled)`,
    /// as a rejected certificate pin does, while the caller's task runs on.
    static let urlCancelledStatus = -3
    nonisolated(unsafe) private static var responseOverride: Override?
    static func setResponseOverride(_ handler: @escaping Override) {
        lock.withLock { responseOverride = handler }
    }

    private static let lock = NSLock()
    nonisolated(unsafe) private static let deliveryQueueKey = DispatchSpecificKey<Bool>()
    private static let deliveryQueue: DispatchQueue = {
        let queue = DispatchQueue(label: "AidenChatTests.fixture-delivery")
        queue.setSpecific(key: deliveryQueueKey, value: true)
        return queue
    }()

    /// Epoch changes and individual client callbacks share one order. Client
    /// code runs without `lock` and can synchronously rotate the epoch; the
    /// next callback will then fail its own check rather than continuing.
    private static func serializeDelivery<T>(_ operation: () -> T) -> T {
        let queue = deliveryQueue
        if DispatchQueue.getSpecific(key: deliveryQueueKey) == true { return operation() }
        return queue.sync(execute: operation)
    }
    nonisolated(unsafe) private static var _controlWriteCount = 0
    nonisolated(unsafe) private static var approvalID = "approval-current"
    nonisolated(unsafe) private static var approvalReadFails = false
    /// Approval reads fail as an unreachable Mac's do, until set back.
    static func failApprovalReads(_ fails: Bool = true) { lock.withLock { approvalReadFails = fails } }
    nonisolated(unsafe) private static var questionReadFails = false
    /// Question reads fail as an unreachable Mac's do, until set back.
    static func failQuestionReads(_ fails: Bool = true) { lock.withLock { questionReadFails = fails } }
    nonisolated(unsafe) private static var _approvalReadCount = 0
    static var approvalReadCount: Int { lock.withLock { _approvalReadCount } }
    static var controlWriteCount: Int { lock.withLock { _controlWriteCount } }
    nonisolated(unsafe) private static var _postPaths: [String] = []
    static var postPaths: [String] { lock.withLock { _postPaths } }
    static func setApprovalID(_ id: String) { lock.withLock { approvalID = id } }
    nonisolated(unsafe) private static var approvalResolved = false
    /// The Mac resolved the approval: later approval reads return none.
    static func resolveApproval() { lock.withLock { approvalResolved = true } }
    nonisolated(unsafe) private static var eventSink: (@Sendable (Data) -> Void)?
    static var hasOpenEventStream: Bool { lock.withLock { eventSink != nil } }
    /// Delivers one frame on the open (unfinished) stream-control event stream.
    static func pushEvent(_ frame: String) { lock.withLock { eventSink }?(Data(frame.utf8)) }
    nonisolated(unsafe) private static var mode: Mode = .denied
    nonisolated(unsafe) private static var _progressRequestCount = 0
    nonisolated(unsafe) private static var _agentRequestCount = 0

    /// Sessions carry the epoch of the test that made them. Models from
    /// earlier tests keep observing and reconnecting; their requests fail
    /// here instead of reaching this test's counters, overrides and holds.
    static let epochHeader = "X-Aiden-Test-Epoch"
    nonisolated(unsafe) private static var _epoch = UUID().uuidString
    static var epoch: String { lock.withLock { _epoch } }
    static func beginTestEpoch() {
        serializeDelivery {
            lock.withLock {
                _epoch = UUID().uuidString
                countWaiters = []
            }
        }
    }

    enum Counter: Sendable { case progress, agents }
    private struct CountWaiter {
        let counter: Counter
        let target: Int
        let reached: @Sendable () -> Void
    }
    nonisolated(unsafe) private static var countWaiters: [CountWaiter] = []

    /// Calls `reached` once `counter` has counted `target` requests.
    static func whenRequests(_ counter: Counter, reach target: Int, _ reached: @escaping @Sendable () -> Void) {
        let alreadyReached = lock.withLock {
            if count(counter) >= target { return true }
            countWaiters.append(CountWaiter(counter: counter, target: target, reached: reached))
            return false
        }
        if alreadyReached { reached() }
    }

    /// Requires `lock`.
    private static func count(_ counter: Counter) -> Int {
        switch counter {
        case .progress: _progressRequestCount
        case .agents: _agentRequestCount
        }
    }

    private static func notifyCountWaiters() {
        let reached = lock.withLock {
            let ready = countWaiters.filter { count($0.counter) >= $0.target }
            countWaiters.removeAll { count($0.counter) >= $0.target }
            return ready.map(\.reached)
        }
        reached.forEach { $0() }
    }
    nonisolated(unsafe) private static var _agentInterruptPaths: [String] = []
    static var agentInterruptPaths: [String] { lock.withLock { _agentInterruptPaths } }
    nonisolated(unsafe) private static var _attachmentDeleteCount = 0
    static var attachmentDeleteCount: Int { lock.withLock { _attachmentDeleteCount } }
    nonisolated(unsafe) private static var _uploadRequestCount = 0
    static var uploadRequestCount: Int { lock.withLock { _uploadRequestCount } }
    nonisolated(unsafe) private static var _turnRequestCount = 0
    static var turnRequestCount: Int { lock.withLock { _turnRequestCount } }
    nonisolated(unsafe) private static var heldPathSuffix: String?
    nonisolated(unsafe) private static var onHeldRequest: (@Sendable () -> Void)?
    nonisolated(unsafe) private static var heldCompletion: (@Sendable () -> Void)?
    nonisolated(unsafe) private static var _heldRequestEpochs: [String] = []
    static var heldRequestEpochs: [String] { lock.withLock { _heldRequestEpochs } }

    static func holdNextRequest(endingIn suffix: String, onRequest: @escaping @Sendable () -> Void) {
        lock.withLock {
            heldPathSuffix = suffix
            onHeldRequest = onRequest
        }
    }

    static func takeHeldRequest() -> (@Sendable () -> Void)? {
        lock.withLock {
            let completion = heldCompletion
            heldCompletion = nil
            return completion
        }
    }

    /// Ends the hold: a request already held completes, and one that has not
    /// arrived yet is no longer held when it does. Otherwise a request that
    /// arrives after the test's release, as on a slow simulator, stays parked
    /// with nobody left to release it, and the test waits on it until the
    /// session's request timeout.
    static func releaseHeldRequest() {
        let completion = lock.withLock {
            heldPathSuffix = nil
            onHeldRequest = nil
            let held = heldCompletion
            heldCompletion = nil
            return held
        }
        completion?()
    }

    static var progressRequestCount: Int {
        lock.lock()
        defer { lock.unlock() }
        return _progressRequestCount
    }

    static var agentRequestCount: Int {
        lock.lock()
        defer { lock.unlock() }
        return _agentRequestCount
    }

    static func reset(mode: Mode = .denied) {
        releaseHeldRequest()
        lock.lock()
        self.mode = mode
        _controlWriteCount = 0
        _postPaths = []
        approvalID = "approval-current"
        approvalReadFails = false
        questionReadFails = false
        approvalResolved = false
        eventSink = nil
        responseOverride = nil
        _approvalReadCount = 0
        _progressRequestCount = 0
        _agentRequestCount = 0
        _agentInterruptPaths = []
        _turnRequestCount = 0
        _uploadRequestCount = 0
        _attachmentDeleteCount = 0
        heldPathSuffix = nil
        onHeldRequest = nil
        _heldRequestEpochs = []
        lock.unlock()
    }

    override class func canInit(with request: URLRequest) -> Bool { true }

    override class func canonicalRequest(for request: URLRequest) -> URLRequest { request }

    /// A response can suspend in its override after passing the entry check.
    /// Bind every shared-fixture effect to that request's epoch under the lock.
    private func inCurrentEpoch<T>(_ operation: () -> T) -> T? {
        Self.lock.withLock {
            guard request.value(forHTTPHeaderField: Self.epochHeader) == Self._epoch else { return nil }
            return operation()
        }
    }

    private func cancelStaleRequest() {
        Self.serializeDelivery { client?.urlProtocol(self, didFailWithError: URLError(.cancelled)) }
    }

    @discardableResult
    private func deliverIfCurrent(_ callback: () -> Void) -> Bool {
        Self.serializeDelivery {
            guard inCurrentEpoch({ true }) == true else { return false }
            callback()
            return true
        }
    }

    private func failCurrentRequest(_ error: Error) {
        if !deliverIfCurrent({ client?.urlProtocol(self, didFailWithError: error) }) { cancelStaleRequest() }
    }

    private func installEventSink() -> Bool {
        inCurrentEpoch {
            Self.eventSink = { [self] data in
                deliverIfCurrent { client?.urlProtocol(self, didLoad: data) }
            }
            return true
        } == true
    }

    override func startLoading() {
        let path = request.url?.path ?? ""
        guard let handlers = inCurrentEpoch({
            if request.httpMethod == "POST" { Self._postPaths.append(path) }
            if path.contains("/attachments/"), request.httpMethod == "DELETE" { Self._attachmentDeleteCount += 1 }
            if path.hasSuffix("/attachments"), request.httpMethod == "POST" { Self._uploadRequestCount += 1 }
            if path.hasSuffix("/turns") { Self._turnRequestCount += 1 }
            return Self.responseOverride
        }) else { cancelStaleRequest(); return }
        let result: (HTTPURLResponse, Data)
        var shouldFinish = true
        if let custom = handlers?(request) {
            if custom.0 == Self.connectionLostStatus {
                failCurrentRequest(URLError(.networkConnectionLost))
                return
            }
            if custom.0 == Self.urlCancelledStatus {
                failCurrentRequest(URLError(.cancelled))
                return
            }
            if custom.0 == Self.openEventStreamStatus {
                shouldFinish = false
                guard installEventSink() else { cancelStaleRequest(); return }
                result = Self.response(for: request, status: 200, contentType: "text/event-stream", data: custom.2)
            } else {
                result = Self.response(for: request, status: custom.0, contentType: custom.1, data: custom.2)
            }
        } else {
        switch path {
        case "/api/aiden/v1/server":
            var body: [String: Any] = [
                "protocolVersion": 1, "instanceId": "instance-progress-lifecycle",
                "name": "Progress Lifecycle Mac", "appVersion": "1.0",
                "capabilities": ["server:read", "workspace:read", "chat:read", "chat:write", "tasks:read", "agents:read", "approval:respond"],
                "serverCapabilities": ["server:read", "workspace:read", "chat:read", "chat:write", "tasks:read", "agents:read", "approval:respond"],
                "features": ["chat-tasks-v1", "chat-agents-v1"],
                "connectionMode": "lan", "serverTime": "2026-09-14T12:00:00Z",
            ]
            if Self.lock.withLock({ Self.mode == .unsupportedControls }) {
                body["capabilities"] = (body["capabilities"] as! [String]).filter { $0 != "approval:respond" }
            }
            if Self.lock.withLock({ Self.mode == .agentInterrupt }) {
                body["features"] = ["chat-tasks-v1", "chat-agents-v1", "chat-agent-interrupt-v1"]
            }
            if Self.lock.withLock({ Self.mode == .questions }) {
                body["features"] = ["chat-tasks-v1", "chat-agents-v1", "chat-question-prompts-v1"]
            }
            if Self.lock.withLock({ Self.mode == .legacyControls }) {
                body.removeValue(forKey: "serverCapabilities")
                body["features"] = [String]()
                body["capabilities"] = ["server:read", "workspace:read", "chat:read", "chat:write", "approval:respond"]
            }
            result = Self.response(for: request, status: 200, contentType: "application/json", data: try! JSONSerialization.data(withJSONObject: body))
        case "/api/aiden/v1/streams/stream-control":
            result = Self.response(for: request, status: 200, contentType: "application/json", data: Data(#"{"streamId":"stream-control","chatId":"chat-progress-lifecycle","turnId":"turn-control","state":"waiting_for_approval","lastSequence":0,"updatedAt":"2026-09-22T12:00:00Z"}"#.utf8))
        case "/api/aiden/v1/streams/stream-control/events":
            shouldFinish = false
            if Self.lock.withLock({ Self.mode == .questions }) {
                guard installEventSink() else { cancelStaleRequest(); return }
            }
            result = Self.response(for: request, status: 200, contentType: "text/event-stream", data: Data(": keepalive\n\n".utf8))
        case "/api/aiden/v1/streams/stream-control/question" where Self.lock.withLock({ Self.mode == .questions }):
            if Self.lock.withLock({ Self.questionReadFails }) {
                failCurrentRequest(URLError(.networkConnectionLost))
                return
            }
            result = Self.response(for: request, status: 200, contentType: "application/json", data: Data("""
                {"question":{"promptId":"question-current","streamId":"stream-control","chatId":"chat-progress-lifecycle","toolCallId":"tool-question","questions":\(Self.questionList),"expiresAt":"2099-01-01T00:00:00Z"}}
                """.utf8))
        case "/api/aiden/v1/streams/stream-control/approval":
            guard inCurrentEpoch({ Self._approvalReadCount += 1; return true }) == true else { cancelStaleRequest(); return }
            if Self.lock.withLock({ Self.approvalReadFails }) {
                failCurrentRequest(URLError(.networkConnectionLost))
                return
            }
            let id = Self.lock.withLock { Self.approvalID }
            if Self.lock.withLock({ Self.approvalResolved }) {
                result = Self.response(for: request, status: 200, contentType: "application/json", data: Data(#"{"approval":null}"#.utf8))
                break
            }
            result = Self.response(for: request, status: 200, contentType: "application/json", data: Data("""
                {"approval":{"approvalId":"\(id)","streamId":"stream-control","chatId":"chat-progress-lifecycle","summary":"Review action","toolCallId":"tool-control","toolName":"read_file","expiresAt":"2099-01-01T00:00:00Z","canAllow":true}}
                """.utf8))
        case "/api/aiden/v1/approvals/approval-current/respond", "/api/aiden/v1/streams/stream-control/cancel":
            guard inCurrentEpoch({ Self._controlWriteCount += 1; return true }) == true else { cancelStaleRequest(); return }
            if Self.lock.withLock({ Self.mode == .questions }), path.hasSuffix("/cancel") {
                result = Self.response(for: request, status: 202, contentType: "application/json", data: Data(#"{"streamId":"stream-control","chatId":"chat-progress-lifecycle","turnId":"turn-control","state":"cancelled","lastSequence":1,"updatedAt":"2026-09-22T12:00:01Z"}"#.utf8))
            } else if Self.lock.withLock({ Self.mode == .mismatchedApproval }) {
                result = Self.response(for: request, status: 200, contentType: "application/json", data: Data(#"{"approvalId":"approval-other","decision":"allow","resolvedAt":"2026-09-22T12:00:00Z"}"#.utf8))
            } else if Self.lock.withLock({ Self.mode == .mismatchedStop }) {
                result = Self.response(for: request, status: 202, contentType: "application/json", data: Data(#"{"streamId":"stream-other","chatId":"chat-progress-lifecycle","turnId":"turn-control","state":"reconciling","lastSequence":0,"updatedAt":"2026-09-22T12:00:00Z"}"#.utf8))
            } else {
            result = Self.response(for: request, status: 503, contentType: "application/json", data: Data(#"{"error":{"code":"internal_error","message":"Unconfirmed","requestId":"request-control","retryable":true}}"#.utf8))
            }
        case "/api/aiden/v1/workspaces":
            result = Self.response(
                for: request,
                status: 200,
                contentType: "application/json",
                data: Data(#"{"workspaces":[]}"#.utf8)
            )
        case "/api/aiden/v1/chats/chat-progress-lifecycle/tasks":
            result = Self.response(
                for: request,
                status: 200,
                contentType: "application/json",
                data: Self.taskSnapshot
            )
        case "/api/aiden/v1/chats/chat-progress-lifecycle/agents/agent-live/interrupt":
            guard inCurrentEpoch({ Self._agentInterruptPaths.append("\(request.httpMethod ?? "?") \(path)"); return true }) == true else { cancelStaleRequest(); return }
            result = Self.response(
                for: request,
                status: 200,
                contentType: "application/json",
                data: Self.interruptibleRoster(stopped: true)
            )
        case "/api/aiden/v1/chats/chat-progress-lifecycle/agents"
            where Self.lock.withLock({ Self.mode == .agentInterrupt }):
            guard inCurrentEpoch({ Self._agentRequestCount += 1; return true }) == true else { cancelStaleRequest(); return }
            Self.notifyCountWaiters()
            result = Self.response(
                for: request,
                status: 200,
                contentType: "application/json",
                data: Self.interruptibleRoster(stopped: false)
            )
        case "/api/aiden/v1/chats/chat-progress-lifecycle/agents":
            let requestedTurn = URLComponents(
                url: request.url!,
                resolvingAgainstBaseURL: false
            )?.queryItems?.first(where: { $0.name == "turnId" })?.value
            guard let snapshot = inCurrentEpoch({ Self._agentRequestCount += 1; return (count: Self._agentRequestCount, mode: Self.mode) }) else { cancelStaleRequest(); return }
            let requestCount = snapshot.count
            let currentMode = snapshot.mode
            Self.notifyCountWaiters()
            if currentMode == .rosterEpochRotates, requestedTurn == "turn-old" {
                result = Self.response(
                    for: request,
                    status: 200,
                    contentType: "application/json",
                    data: Self.oldHistoricalRosterSnapshot
                )
            } else if currentMode == .rosterEpochRotates {
                let snapshot = switch requestCount {
                case 1: Self.oldRosterSnapshot
                case 2: Self.sameEpochRosterSnapshot
                default: Self.newRosterSnapshot
                }
                result = Self.response(
                    for: request,
                    status: 200,
                    contentType: "application/json",
                    data: snapshot
                )
            } else if currentMode == .rosterFailsAfterFirst, requestCount > 1 {
                result = Self.response(
                    for: request,
                    status: 500,
                    contentType: "application/json",
                    data: Data(
                        #"{"error":{"code":"internal_error","message":"Roster unavailable.","requestId":"progress-request-2","retryable":true}}"#.utf8
                    )
                )
            } else {
                result = Self.response(
                    for: request,
                    status: 200,
                    contentType: "application/json",
                    data: Self.rosterSnapshot
                )
            }
        case "/api/aiden/v1/chats/chat-progress-lifecycle/progress/events":
            guard let snapshot = inCurrentEpoch({ Self._progressRequestCount += 1; return (count: Self._progressRequestCount, mode: Self.mode) }) else { cancelStaleRequest(); return }
            let requestCount = snapshot.count
            let currentMode = snapshot.mode
            Self.notifyCountWaiters()
            if currentMode == .denied {
                result = Self.response(
                    for: request,
                    status: 403,
                    contentType: "application/json",
                    data: Data(
                        #"{"error":{"code":"capability_denied","message":"Progress access denied.","requestId":"progress-request-1","retryable":false}}"#.utf8
                    )
                )
            } else {
                let payload = String(decoding: Self.taskSnapshot, as: UTF8.self)
                shouldFinish = currentMode != .open && (currentMode != .rosterFailsAfterFirst || requestCount < 2)
                if currentMode == .rosterEpochRotates {
                    shouldFinish = requestCount < 3
                }
                result = Self.response(
                    for: request,
                    status: 200,
                    contentType: "text/event-stream",
                    data: Data("id: 1\nevent: task_update\ndata: {\"protocolVersion\":1,\"streamId\":\"chat-progress-lifecycle\",\"sequence\":1,\"timestamp\":\"2026-09-14T12:00:00Z\",\"type\":\"task_update\",\"terminal\":false,\"payload\":\(payload)}\n\n".utf8)
                )
            }
        case "/api/aiden/v1/chats/chat-progress-lifecycle/attachments":
            result = Self.response(
                for: request,
                status: 201,
                contentType: "application/json",
                data: try! JSONSerialization.data(withJSONObject: [
                    "id": "att_" + String(repeating: "a", count: 43),
                    "name": "fixture.txt", "mimeType": "text/plain", "kind": "text", "size": 7,
                    "expiresAt": ISO8601DateFormatter().string(from: Date().addingTimeInterval(3_600)),
                ])
            )
        default:
            result = Self.response(
                for: request,
                status: 404,
                contentType: "application/json",
                data: Data(#"{}"#.utf8)
            )
        }

        }
        let finishes = shouldFinish
        guard let hold = inCurrentEpoch({ () -> (callback: (@Sendable () -> Void)?, held: Bool) in
            guard let suffix = Self.heldPathSuffix, path.hasSuffix(suffix) else { return (nil, false) }
            Self._heldRequestEpochs.append(request.value(forHTTPHeaderField: Self.epochHeader) ?? "")
            Self.heldPathSuffix = nil
            let onHold = Self.onHeldRequest
            Self.onHeldRequest = nil
            Self.heldCompletion = { [self] in complete(result, shouldFinish: finishes) }
            return (onHold, true)
        }) else { cancelStaleRequest(); return }
        if hold.held {
            hold.callback?()
            return
        }
        complete(result, shouldFinish: shouldFinish)
    }

    private func complete(_ result: (HTTPURLResponse, Data), shouldFinish: Bool) {
        guard let mode = inCurrentEpoch({ Self.mode }) else { cancelStaleRequest(); return }
        let path = request.url?.path ?? ""
        if mode == .cancelledControls,
           path.hasSuffix("/respond") || path.hasSuffix("/cancel") {
            failCurrentRequest(URLError(.cancelled))
            return
        }
        guard deliverIfCurrent({ client?.urlProtocol(self, didReceive: result.0, cacheStoragePolicy: .notAllowed) }) else { cancelStaleRequest(); return }
        guard deliverIfCurrent({ client?.urlProtocol(self, didLoad: result.1) }) else { cancelStaleRequest(); return }
        if shouldFinish {
            if !deliverIfCurrent({ client?.urlProtocolDidFinishLoading(self) }) { cancelStaleRequest() }
        }
    }

    override func stopLoading() {}

    static let questionList = #"[{"question":"Which branch?","header":"Branch","multiSelect":false,"options":[{"label":"main","description":"Default"},{"label":"dev","description":"Work"}]}]"#

    private static let taskSnapshot = Data(
        """
        {"version":1,"chatId":"chat-progress-lifecycle","availability":"ready","epoch":"epoch-lifecycle","revision":1,"updatedAt":"2026-09-14T12:00:00Z","tasks":[{"id":1,"subject":"Observe lifecycle","status":"in_progress","activeForm":"Observing lifecycle"}]}
        """.utf8
    )

    /// A ready current-turn roster with one live and one finished agent. The
    /// stopped variant is what the Mac returns after a confirmed interrupt.
    static func interruptibleRoster(stopped: Bool) -> Data {
        let live = stopped
            ? #""state":"stopped","updatedAt":"2026-09-14T12:00:05Z","finishedAt":"2026-09-14T12:00:05Z","revision":3"#
            : #""state":"running","activity":"Reading sources","updatedAt":"2026-09-14T12:00:02Z","revision":2"#
        return Data("""
            {"version":1,"chatId":"chat-progress-lifecycle","turnId":"turn-live","availability":"ready","epoch":"epoch-lifecycle","revision":\(stopped ? 3 : 2),"updatedAt":"2026-09-14T12:00:0\(stopped ? 5 : 2)Z","agents":[{"agentId":"agent-live","depth":1,"role":"implementer","label":"Implement","taskPreview":"Make the change","startedAt":"2026-09-14T12:00:01Z","modelId":"model-a","turns":1,"tools":1,"tokens":10,\(live)},{"agentId":"agent-done","depth":1,"revision":2,"role":"reviewer","label":"Review","taskPreview":"Review it","state":"completed","startedAt":"2026-09-14T12:00:01Z","updatedAt":"2026-09-14T12:00:02Z","finishedAt":"2026-09-14T12:00:02Z","modelId":"model-a","turns":1,"tools":0,"tokens":5}]}
            """.utf8)
    }

    private static let rosterSnapshot = Data(
        """
        {"version":1,"chatId":"chat-progress-lifecycle","availability":"unavailable","unavailableReason":"unsupported","epoch":"epoch-lifecycle","revision":1,"updatedAt":"2026-09-14T12:00:00Z","agents":[]}
        """.utf8
    )

    private static let oldRosterSnapshot = Data(
        """
        {"version":1,"chatId":"chat-progress-lifecycle","turnId":"turn-current-old","previousTurns":[{"turnId":"turn-old","startedAt":"2026-09-14T11:00:00Z"}],"availability":"ready","epoch":"epoch-old","revision":4,"updatedAt":"2026-09-14T12:00:00Z","agents":[]}
        """.utf8
    )

    private static let newRosterSnapshot = Data(
        """
        {"version":1,"chatId":"chat-progress-lifecycle","turnId":"turn-current-new","previousTurns":[],"availability":"ready","epoch":"epoch-new","revision":1,"updatedAt":"2026-09-14T12:01:00Z","agents":[]}
        """.utf8
    )

    private static let sameEpochRosterSnapshot = Data(
        """
        {"version":1,"chatId":"chat-progress-lifecycle","turnId":"turn-current-middle","previousTurns":[{"turnId":"turn-current-old","startedAt":"2026-09-14T12:00:00Z"},{"turnId":"turn-old","startedAt":"2026-09-14T11:00:00Z"}],"availability":"ready","epoch":"epoch-old","revision":5,"updatedAt":"2026-09-14T12:00:30Z","agents":[]}
        """.utf8
    )

    private static let oldHistoricalRosterSnapshot = Data(
        """
        {"version":1,"chatId":"chat-progress-lifecycle","turnId":"turn-old","previousTurns":[],"availability":"ready","epoch":"epoch-old","revision":5,"updatedAt":"2026-09-14T11:30:00Z","agents":[]}
        """.utf8
    )

    private static func response(
        for request: URLRequest,
        status: Int,
        contentType: String,
        data: Data
    ) -> (HTTPURLResponse, Data) {
        var headers = ["Content-Type": contentType]
        // Media routes answer as the Mac does (revision 46 recordings).
        if contentType.hasPrefix("video/") {
            headers["Cache-Control"] = "no-store"
            headers["X-Content-Type-Options"] = "nosniff"
        }
        let response = HTTPURLResponse(
            url: request.url!,
            statusCode: status,
            httpVersion: nil,
            headerFields: headers
        )!
        return (response, data)
    }
}

private final class AidenChatReadStateHTTPFixture: @unchecked Sendable {
    private let lock = NSLock()
    private var chat: AidenChat
    private var readMessageIDs: [String] = []

    init(chat: AidenChat) { self.chat = chat }

    var reportedMessageIDs: [String] {
        lock.withLock { readMessageIDs }
    }

    func setChat(_ chat: AidenChat) {
        lock.withLock { self.chat = chat }
    }

    func response(_ request: URLRequest) -> (Int, String, Data)? {
        let path = request.url?.path ?? ""
        switch path {
        case "/api/aiden/v1/server":
            let body: [String: Any] = [
                "protocolVersion": 1,
                "instanceId": "instance-progress-lifecycle",
                "name": "Read State Mac",
                "appVersion": "1.0",
                "capabilities": ["server:read", "workspace:read", "chat:read", "chat:write"],
                "serverCapabilities": ["server:read", "workspace:read", "chat:read", "chat:write"],
                "features": ["chat-read-state-v1"],
                "connectionMode": "lan",
                "serverTime": "2026-09-27T12:00:00Z",
            ]
            return (200, "application/json", try! JSONSerialization.data(withJSONObject: body))
        case "/api/aiden/v1/models":
            return (200, "application/json", Data(#"{"providers":[],"defaults":{}}"#.utf8))
        case "/api/aiden/v1/chats/chat-progress-lifecycle":
            let snapshot = lock.withLock { chat }
            let encoder = JSONEncoder()
            encoder.dateEncodingStrategy = .iso8601
            return (200, "application/json", try! encoder.encode(snapshot))
        default:
            guard path.hasSuffix("/read"), request.httpMethod == "POST" else { return nil }
            let data: Data
            if let body = request.httpBody {
                data = body
            } else if let stream = request.httpBodyStream {
                stream.open()
                defer { stream.close() }
                var received = Data()
                var buffer = [UInt8](repeating: 0, count: 4_096)
                while stream.hasBytesAvailable {
                    let count = stream.read(&buffer, maxLength: buffer.count)
                    guard count >= 0 else { return (400, "application/json", Data(#"{"error":"invalid body stream"}"#.utf8)) }
                    if count == 0 { break }
                    received.append(buffer, count: count)
                }
                data = received
            } else {
                data = Data()
            }
            let body = (try? JSONSerialization.jsonObject(with: data)) as? [String: Any]
            guard let messageID = body?["throughMessageId"] as? String else {
                return (400, "application/json", Data(#"{"error":"missing message boundary"}"#.utf8))
            }
            lock.withLock { readMessageIDs.append(messageID) }
            return (204, "application/json", Data())
        }
    }
}

/// A Mac that serves `GET /chats/{chatId}/messages` pages over a transcript
/// it can rewrite between reads, and records which reads the phone made.
private final class AidenChatMessagesWindowHTTPFixture: @unchecked Sendable {
    private let lock = NSLock()
    private var messages: [AidenChatMessage]
    private var revision: String
    private let advertisesWindow: Bool
    private let advertisesWindowMetadata: Bool
    private var conflictsOnCursor = false
    private var windowQueries: [[String: String]] = []
    private var fullReadCount = 0
    private var title = "Windowed"
    private var selection: (providerId: String, modelId: String)?
    private var updatedAt = "2026-09-27T12:00:00Z"

    init(
        messages: [AidenChatMessage],
        revision: String,
        advertisesWindow: Bool,
        advertisesWindowMetadata: Bool = true
    ) {
        self.messages = messages
        self.revision = revision
        self.advertisesWindow = advertisesWindow
        self.advertisesWindowMetadata = advertisesWindowMetadata
    }

    /// The desktop renames the chat and picks another model; the transcript
    /// is untouched, so only the revision and metadata move.
    func changeMetadata(title: String, providerId: String, modelId: String, updatedAt: String, revision: String) {
        lock.withLock {
            self.title = title
            self.selection = (providerId, modelId)
            self.updatedAt = updatedAt
            self.revision = revision
        }
    }

    var windowRequests: [[String: String]] { lock.withLock { windowQueries } }
    var fullChatReads: Int { lock.withLock { fullReadCount } }

    func replaceTranscript(_ messages: [AidenChatMessage], revision: String) {
        lock.withLock {
            self.messages = messages
            self.revision = revision
        }
    }

    /// The next cursor read answers `409 revision_conflict`, as when the Mac
    /// no longer has the message the phone paged from.
    func conflictNextCursorRead() { lock.withLock { conflictsOnCursor = true } }

    func response(_ request: URLRequest) -> (Int, String, Data)? {
        guard let url = request.url else { return nil }
        let encoder = JSONEncoder()
        encoder.dateEncodingStrategy = .iso8601
        switch url.path {
        case "/api/aiden/v1/server":
            let body: [String: Any] = [
                "protocolVersion": 1,
                "instanceId": "instance-progress-lifecycle",
                "name": "Window Mac",
                "appVersion": "1.0",
                "capabilities": ["server:read", "workspace:read", "chat:read", "chat:write"],
                "serverCapabilities": ["server:read", "workspace:read", "chat:read", "chat:write"],
                "features": !advertisesWindow ? []
                    : advertisesWindowMetadata ? ["chat-messages-window-v1", "chat-messages-window-metadata-v1"]
                    : ["chat-messages-window-v1"],
                "connectionMode": "lan",
                "serverTime": "2026-09-27T12:00:00Z",
            ]
            return (200, "application/json", try! JSONSerialization.data(withJSONObject: body))
        case "/api/aiden/v1/models":
            return (200, "application/json", Data(#"{"providers":[],"defaults":{}}"#.utf8))
        case "/api/aiden/v1/chats/chat-progress-lifecycle":
            let snapshot = lock.withLock { () -> AidenChat in
                fullReadCount += 1
                let date = ISO8601DateFormatter().date(from: "2026-09-27T12:00:00Z")!
                return AidenChat(
                    id: "chat-progress-lifecycle", workspaceId: "workspace-1", title: title,
                    providerId: selection?.providerId, modelId: selection?.modelId, messages: messages,
                    createdAt: date, updatedAt: ISO8601DateFormatter().date(from: updatedAt)!, revision: revision
                )
            }
            return (200, "application/json", try! encoder.encode(snapshot))
        case "/api/aiden/v1/chats/chat-progress-lifecycle/messages":
            guard advertisesWindow else { return (404, "application/json", Data()) }
            let items = URLComponents(url: url, resolvingAgainstBaseURL: false)?.queryItems ?? []
            var query: [String: String] = [:]
            for item in items { query[item.name] = item.value ?? "" }
            return lock.withLock { () -> (Int, String, Data) in
                windowQueries.append(query)
                let limit = Int(query["limit"] ?? "") ?? 50
                var end = messages.count
                if let before = query["before"] {
                    guard !conflictsOnCursor, let index = messages.firstIndex(where: { $0.id == before }) else {
                        conflictsOnCursor = false
                        return (409, "application/json", Data(#"{"error":{"code":"revision_conflict","message":"The transcript changed.","requestId":"window","retryable":false}}"#.utf8))
                    }
                    end = index
                }
                let start = max(0, end - limit)
                var page: [String: Any] = [
                    "chatId": "chat-progress-lifecycle",
                    "revision": revision,
                    "messages": try! JSONSerialization.jsonObject(with: encoder.encode(Array(messages[start..<end]))),
                    "hasOlder": start > 0,
                ]
                if advertisesWindowMetadata {
                    page["workspaceId"] = "workspace-1"
                    page["title"] = title
                    page["createdAt"] = "2026-09-27T12:00:00Z"
                    page["updatedAt"] = updatedAt
                    if let selection {
                        page["providerId"] = selection.providerId
                        page["modelId"] = selection.modelId
                    }
                }
                return (200, "application/json", try! JSONSerialization.data(withJSONObject: page))
            }
        default:
            return nil
        }
    }
}

final class AidenChatSummaryPerformanceTests: XCTestCase {
    private enum Profile: CaseIterable {
        case small, medium, large, pathological

        var chatCount: Int {
            switch self {
            case .small: 50
            case .medium: 250
            case .large: 1_000
            case .pathological: 2_000
            }
        }

        var messagesPerChat: Int {
            switch self {
            case .small: 10
            case .medium: 50
            case .large: 100
            case .pathological: 100
            }
        }

        var includesMaximumSizedMessages: Bool { self == .pathological }

        func messageCount(chatIndex: Int) -> Int {
            guard self == .pathological else { return messagesPerChat }
            return [1, 10, 100][chatIndex % 3]
        }
    }

    private struct FullChatList: Codable {
        let chats: [AidenChat]
    }

    private struct SummaryPageList: Codable {
        let pages: [AidenChatSummaryPage]
    }

    private struct Fixture {
        let full: Data
        let firstSummaryPage: Data
        let allSummaryPages: Data
        let cachedSummarySnapshot: Data
    }

    private static let fixture: Fixture = makeFixture(profile: .medium)

    func testDeterministicFixtureProfilesCoverRequiredScales() throws {
        XCTAssertEqual(Profile.allCases.map(\.chatCount), [50, 250, 1_000, 2_000])
        XCTAssertEqual(Profile.allCases.map(\.messagesPerChat), [10, 50, 100, 100])
        XCTAssertEqual(Profile.allCases.map(\.includesMaximumSizedMessages), [false, false, false, true])
        for profile in Profile.allCases {
            let fixture = Self.makeFixture(profile: profile)
            let full = try JSONDecoder.aidenRemote().decode(FullChatList.self, from: fixture.full)
            let pages = try JSONDecoder.aidenRemote().decode(
                SummaryPageList.self,
                from: fixture.allSummaryPages
            )
            XCTAssertEqual(full.chats.count, profile.chatCount)
            XCTAssertEqual(pages.pages.flatMap(\.summaries).count, profile.chatCount)
            XCTAssertTrue(pages.pages.allSatisfy { $0.summaries.count <= 200 })
            XCTAssertNil(pages.pages.last?.nextCursor)
        }
    }

    func testDeterministicSummaryFixtureIsMateriallySmallerThanFullChats() throws {
        let fixture = Self.fixture
        let full = try JSONDecoder.aidenRemote().decode(FullChatList.self, from: fixture.full)
        let pages = try JSONDecoder.aidenRemote().decode(SummaryPageList.self, from: fixture.allSummaryPages)

        XCTAssertEqual(full.chats.count, 250)
        XCTAssertEqual(pages.pages.flatMap(\.summaries).count, 250)
        XCTAssertLessThan(fixture.allSummaryPages.count * 5, fixture.full.count)
    }

    func testFullChatJSONDecoderPerformance() {
        let data = Self.fixture.full
        measure(metrics: [XCTClockMetric(), XCTMemoryMetric()]) {
            _ = try! JSONDecoder.aidenRemote().decode(FullChatList.self, from: data)
        }
    }

    func testFirstSummaryPageJSONDecoderPerformance() {
        let data = Self.fixture.firstSummaryPage
        measure(metrics: [XCTClockMetric(), XCTMemoryMetric()]) {
            _ = try! JSONDecoder.aidenRemote().decode(AidenChatSummaryPage.self, from: data)
        }
    }

    func testAllSummaryPagesJSONDecoderPerformance() {
        let data = Self.fixture.allSummaryPages
        measure(metrics: [XCTClockMetric(), XCTMemoryMetric()]) {
            _ = try! JSONDecoder.aidenRemote().decode(SummaryPageList.self, from: data)
        }
    }

    func testCachedSummarySnapshotJSONDecoderPerformance() {
        let data = Self.fixture.cachedSummarySnapshot
        let decoder = JSONDecoder()
        decoder.dateDecodingStrategy = .iso8601
        measure(metrics: [XCTClockMetric(), XCTMemoryMetric()]) {
            _ = try! decoder.decode(AidenChatCache.SummarySnapshot.self, from: data)
        }
    }

    private static func makeFixture(profile: Profile) -> Fixture {
        let chatCount = profile.chatCount
        let base = Date(timeIntervalSince1970: 1_787_100_000)
        let chats = (0..<chatCount).map { chatIndex in
            let messageCount = profile.messageCount(chatIndex: chatIndex)
            return AidenChat(
                id: String(format: "chat-%04d", chatIndex),
                workspaceId: String(format: "workspace-%03d", chatIndex % 25),
                title: "Deterministic performance chat \(chatIndex)",
                providerId: "openai",
                modelId: "gpt-5.6",
                messages: (0..<messageCount).map { messageIndex in
                    AidenChatMessage(
                        id: String(format: "message-%04d-%04d", chatIndex, messageIndex),
                        role: messageIndex.isMultiple(of: 2) ? .user : .assistant,
                        text: fixtureMessage(
                            profile: profile,
                            chatIndex: chatIndex,
                            messageIndex: messageIndex
                        ),
                        createdAt: base.addingTimeInterval(Double(chatIndex * 100 + messageIndex))
                    )
                },
                createdAt: base.addingTimeInterval(Double(chatIndex * 100)),
                updatedAt: base.addingTimeInterval(Double(chatIndex * 100 + messageCount + 1)),
                revision: summaryRevision(chatIndex),
                titlePending: chatIndex.isMultiple(of: 11) ? true : nil
            )
        }
        let summaries = chats.map { AidenChatSummary(chat: $0) }
            .sorted(by: AidenChatSummaryPage.areInCanonicalOrder)
        let pages = stride(from: 0, to: summaries.count, by: 200).enumerated().map { page, start in
            let end = min(start + 200, summaries.count)
            let nextCursor = end < summaries.count
                ? "cur_page_\(page + 2)." + String(repeating: "C", count: 43)
                : nil
            return try! AidenChatSummaryPage(
                summaries: Array(summaries[start..<end]),
                nextCursor: nextCursor
            )
        }
        let first = pages[0]
        let remoteEncoder = JSONEncoder()
        remoteEncoder.dateEncodingStrategy = .iso8601
        let cacheEncoder = JSONEncoder()
        cacheEncoder.dateEncodingStrategy = .iso8601
        return Fixture(
            full: try! remoteEncoder.encode(FullChatList(chats: chats)),
            firstSummaryPage: try! remoteEncoder.encode(first),
            allSummaryPages: try! remoteEncoder.encode(SummaryPageList(pages: pages)),
            cachedSummarySnapshot: try! cacheEncoder.encode(AidenChatCache.SummarySnapshot(
                summaries: summaries,
                nextCursor: nil
            ))
        )
    }

    private static func fixtureMessage(
        profile: Profile,
        chatIndex: Int,
        messageIndex: Int
    ) -> String {
        let prefix = "Deterministic message \(messageIndex) for chat \(chatIndex). "
        guard profile.includesMaximumSizedMessages,
              chatIndex == 0,
              messageIndex == 0 else {
            return prefix + String(repeating: "fixture ", count: 8)
        }
        return prefix + String(
            repeating: "x",
            count: AidenRemoteProtocol.maxTextLength - prefix.unicodeScalars.count
        )
    }

    private static func summaryRevision(_ chatIndex: Int) -> String {
        "rev_" + String(format: "%043d", chatIndex)
    }
}

final class AidenHapticTests: XCTestCase {
    @MainActor
    private final class RecordingEmitter: AidenHapticEmitting {
        private(set) var events: [AidenHapticEvent] = []

        func activate(scope: UUID) {}
        func deactivate(scope: UUID) {}

        func emit(_ event: AidenHapticEvent, scope: UUID?, dedupeKey: String?) {
            events.append(event)
        }
    }

    @MainActor
    func testPreferenceDefaultsOnAndPersistsDeviceLocally() throws {
        let suiteName = "AidenHapticTests.\(UUID().uuidString)"
        let defaults = try XCTUnwrap(UserDefaults(suiteName: suiteName))
        defer { defaults.removePersistentDomain(forName: suiteName) }

        let initial = AidenHapticCenter(
            defaults: defaults,
            isApplicationActive: { true },
            isAudioCaptureActive: { false },
            supportsHaptics: true
        )
        XCTAssertTrue(initial.isEnabled)
        initial.isEnabled = false

        let restored = AidenHapticCenter(
            defaults: defaults,
            isApplicationActive: { true },
            isAudioCaptureActive: { false },
            supportsHaptics: true
        )
        XCTAssertFalse(restored.isEnabled)
    }

    @MainActor
    func testDeliveryRequiresHardwareForegroundPreferenceAudioSilenceAndActiveScope() throws {
        let suiteName = "AidenHapticGateTests.\(UUID().uuidString)"
        let defaults = try XCTUnwrap(UserDefaults(suiteName: suiteName))
        defer { defaults.removePersistentDomain(forName: suiteName) }
        var isActive = false
        var isCapturing = false
        let center = AidenHapticCenter(
            defaults: defaults,
            isApplicationActive: { isActive },
            isAudioCaptureActive: { isCapturing },
            supportsHaptics: true
        )
        let scope = UUID()

        center.play(.success, scope: scope)
        XCTAssertEqual(center.pulse.sequence, 0)
        isActive = true
        center.play(.success, scope: scope)
        XCTAssertEqual(center.pulse.sequence, 0)
        center.activate(scope: scope)
        isCapturing = true
        center.play(.success, scope: scope)
        XCTAssertEqual(center.pulse.sequence, 0)
        isCapturing = false
        center.isEnabled = false
        center.play(.success, scope: scope)
        XCTAssertEqual(center.pulse.sequence, 0)
        center.isEnabled = true
        center.play(.success, scope: scope)
        XCTAssertEqual(center.pulse.sequence, 1)
        center.deactivate(scope: scope)
        center.play(.error, scope: scope)
        XCTAssertEqual(center.pulse.sequence, 1)
    }

    @MainActor
    func testUnsupportedHardwareNeverAdvancesPulse() throws {
        let defaults = try XCTUnwrap(UserDefaults(suiteName: "AidenHapticUnsupportedTests.\(UUID().uuidString)"))
        let center = AidenHapticCenter(
            defaults: defaults,
            isApplicationActive: { true },
            isAudioCaptureActive: { false },
            supportsHaptics: false
        )
        center.play(.success)
        XCTAssertEqual(center.pulse.sequence, 0)
    }

    @MainActor
    func testDedupeIsConsumedBeforeDeliveryGatesAndIncludesSemanticEvent() throws {
        let suiteName = "AidenHapticDedupeTests.\(UUID().uuidString)"
        let defaults = try XCTUnwrap(UserDefaults(suiteName: suiteName))
        defer { defaults.removePersistentDomain(forName: suiteName) }
        var isActive = false
        let center = AidenHapticCenter(
            defaults: defaults,
            isApplicationActive: { isActive },
            isAudioCaptureActive: { false },
            supportsHaptics: true
        )

        center.play(.warning, dedupeKey: "operation-1")
        isActive = true
        center.play(.warning, dedupeKey: "operation-1")
        XCTAssertEqual(center.pulse.sequence, 0, "A background observation must never replay later")
        center.play(.success, dedupeKey: "operation-1")
        XCTAssertEqual(center.pulse.sequence, 1, "A different semantic outcome may share a caller key")
        center.play(.success, dedupeKey: "operation-1")
        XCTAssertEqual(center.pulse.sequence, 1)
    }

    @MainActor
    func testProtocolConveniencePlayDelegatesOnceWithoutRecursion() {
        let emitter = RecordingEmitter()
        emitter.play(.warning, dedupeKey: "approval-1")
        XCTAssertEqual(emitter.events, [.warning])
    }

    @MainActor
    func testDeliveryTimeGateRechecksForegroundAudioCaptureAndOriginatingScope() throws {
        let suiteName = "AidenHapticDeliveryRaceTests.\(UUID().uuidString)"
        let defaults = try XCTUnwrap(UserDefaults(suiteName: suiteName))
        defer { defaults.removePersistentDomain(forName: suiteName) }
        var isActive = true
        var isCapturing = false
        let center = AidenHapticCenter(
            defaults: defaults,
            isApplicationActive: { isActive },
            isAudioCaptureActive: { isCapturing },
            supportsHaptics: true
        )
        let scope = UUID()

        center.activate(scope: scope)
        center.play(.success, scope: scope)
        XCTAssertEqual(center.pulse.scope, scope)
        XCTAssertTrue(center.shouldDeliverNow(scope: center.pulse.scope))
        center.deactivate(scope: scope)
        XCTAssertFalse(
            center.shouldDeliverNow(scope: center.pulse.scope),
            "A queued pulse must not survive its view being dismissed in the same render batch"
        )
        center.activate(scope: scope)
        isActive = false
        XCTAssertFalse(center.shouldDeliverNow(scope: center.pulse.scope))
        isActive = true
        isCapturing = true
        XCTAssertFalse(center.shouldDeliverNow(scope: center.pulse.scope))
    }

    func testCancellationRecognitionIncludesURLSessionCancellation() {
        XCTAssertTrue(aidenIsCancellation(CancellationError()))
        XCTAssertTrue(aidenIsCancellation(URLError(.cancelled)))
        XCTAssertFalse(aidenIsCancellation(URLError(.timedOut)))
    }

    func testOnlyLocallyStartedStreamsMayAnnounceFeedback() {
        XCTAssertTrue(AidenStreamFeedbackPolicy.localTurn.allowsFeedback)
        XCTAssertFalse(AidenStreamFeedbackPolicy.restoredStream.allowsFeedback)
        XCTAssertTrue(AidenStreamFeedbackDecision.announcesApproval(.localTurn))
        XCTAssertFalse(AidenStreamFeedbackDecision.announcesApproval(.restoredStream))
        XCTAssertEqual(
            AidenStreamFeedbackDecision.terminalEvent(for: .failed, policy: .localTurn),
            .error
        )
        XCTAssertEqual(
            AidenStreamFeedbackDecision.terminalEvent(for: .interrupted, policy: .localTurn),
            .error
        )
        XCTAssertNil(AidenStreamFeedbackDecision.terminalEvent(for: .failed, policy: .restoredStream))
        XCTAssertNil(AidenStreamFeedbackDecision.terminalEvent(for: .cancelled, policy: .localTurn))
        XCTAssertNil(AidenStreamFeedbackDecision.terminalEvent(for: .complete, policy: .localTurn))
    }

    @MainActor
    func testLocalStreamFeedbackIsExactlyOnceWhileRestoredAndDismissedFlowsStaySilent() throws {
        let suiteName = "AidenHapticStreamRaceTests.\(UUID().uuidString)"
        let defaults = try XCTUnwrap(UserDefaults(suiteName: suiteName))
        defer { defaults.removePersistentDomain(forName: suiteName) }
        let center = AidenHapticCenter(
            defaults: defaults,
            isApplicationActive: { true },
            isAudioCaptureActive: { false },
            supportsHaptics: true
        )
        let scope = UUID()
        center.activate(scope: scope)

        if AidenStreamFeedbackDecision.announcesApproval(.localTurn) {
            center.play(.warning, scope: scope, dedupeKey: "approval:approval-1")
        }
        if AidenStreamFeedbackDecision.announcesApproval(.restoredStream) {
            center.play(.warning, scope: scope, dedupeKey: "approval:approval-1")
        }
        XCTAssertEqual(center.pulse.sequence, 1)

        if let event = AidenStreamFeedbackDecision.terminalEvent(for: .failed, policy: .localTurn) {
            center.play(event, scope: scope, dedupeKey: "terminal:stream-1")
            center.play(event, scope: scope, dedupeKey: "terminal:stream-1")
        }
        XCTAssertEqual(center.pulse.sequence, 2, "Response and SSE convergence must announce one terminal outcome")

        if let event = AidenStreamFeedbackDecision.terminalEvent(for: .failed, policy: .restoredStream) {
            center.play(event, scope: scope, dedupeKey: "terminal:restored-stream")
        }
        center.play(.actionStopped, scope: scope, dedupeKey: "turn-stop:stream-1")
        center.play(.actionStopped, scope: scope, dedupeKey: "turn-stop:stream-1")
        XCTAssertEqual(center.pulse.sequence, 3, "Stop response and SSE convergence must announce once")

        center.play(.success, scope: scope, dedupeKey: "pairing:pair-1")
        center.deactivate(scope: scope)
        XCTAssertFalse(center.shouldDeliverNow(scope: center.pulse.scope), "Dismissed pairing must not vibrate")
    }

    func testMutationOutcomesSeparateDefinitiveFailureFromSilentNonOutcomes() {
        let success = AidenRemoteMutationOutcome.success("workspace-1")
        let failure = AidenRemoteMutationOutcome<String>.failure
        let cancelled = AidenRemoteMutationOutcome<String>.cancelled
        let stale = AidenRemoteMutationOutcome<String>.stale
        let busy = AidenRemoteMutationOutcome<String>.busy

        XCTAssertEqual(success.value, "workspace-1")
        XCTAssertFalse(success.isDefinitiveFailure)
        XCTAssertTrue(failure.isDefinitiveFailure)
        XCTAssertFalse(cancelled.isDefinitiveFailure)
        XCTAssertFalse(stale.isDefinitiveFailure)
        XCTAssertFalse(busy.isDefinitiveFailure)
    }
}

final class AidenAppearanceTests: XCTestCase {
    private struct Fixture: Decodable {
        let version: Int
        let presets: [Preset]
    }

    private struct Preset: Decodable {
        let id: String
        let label: String
        let light: Palette
        let dark: Palette
    }

    private struct Palette: Decodable, Equatable {
        let canvas: String
        let sidebar: String
        let raised: String
        let foreground: String
        let secondary: String
        var accent: String
        let success: String
        let warning: String
        let danger: String

        init(_ value: AidenPalette) {
            canvas = value.canvasHex
            sidebar = value.sidebarHex
            raised = value.raisedHex
            foreground = value.foregroundHex
            secondary = value.secondaryHex
            accent = value.accentHex
            success = value.successHex
            warning = value.warningHex
            danger = value.dangerHex
        }
    }

    func testSwiftPalettesExactlyMatchSharedElectronFixture() throws {
        let bundle = Bundle(for: AidenAppearanceTests.self)
        let url = try XCTUnwrap(bundle.url(forResource: "aiden-appearance-v1", withExtension: "json"))
        let fixture = try JSONDecoder().decode(Fixture.self, from: Data(contentsOf: url))
        XCTAssertEqual(fixture.version, 1)
        XCTAssertEqual(fixture.presets.map(\.id), AidenThemePresetID.allCases.map(\.rawValue))

        for entry in fixture.presets {
            let preset = try XCTUnwrap(AidenThemePresetID(rawValue: entry.id))
            XCTAssertEqual(entry.label, preset.title)
            var light = Palette(AidenThemeCatalog.palette(preset: preset, scheme: .light))
            var dark = Palette(AidenThemeCatalog.palette(preset: preset, scheme: .dark))
            if preset == .aiden {
                // The phone's Aiden accent is muted ink while the desktop's stays
                // blue; `testTheDefaultAccentIsMutedInkThatFollowsTheScheme` holds it.
                // Every other token still matches the desktop.
                XCTAssertNotEqual(light.accent, entry.light.accent)
                light.accent = entry.light.accent
                dark.accent = entry.dark.accent
            }
            XCTAssertEqual(entry.light, light)
            XCTAssertEqual(entry.dark, dark)
        }
    }

    func testChromeGlassResolvesToSolidFillUnderReduceTransparency() {
        typealias Modifier = AidenChromeGlassModifier<Capsule>
        for isInteractive in [true, false] {
            XCTAssertEqual(
                Modifier.mode(reduceTransparency: true, isInteractive: isInteractive),
                .opaque
            )
            XCTAssertEqual(
                Modifier.mode(reduceTransparency: false, isInteractive: isInteractive),
                .glass(interactive: isInteractive)
            )
        }
    }

    func testSolidFillsCarryReadableContentInEveryStateForEveryPreset() {
        for preset in AidenThemePresetID.allCases {
            for scheme in [ColorScheme.light, .dark] {
                let palette = AidenThemeCatalog.palette(preset: preset, scheme: scheme)
                for (tone, fill) in [("accent", palette.accentSolidFill), ("danger", palette.dangerSolidFill)] {
                    let context = "\(preset) \(scheme) \(tone)"
                    XCTAssertTrue(["#FFFFFF", "#000000"].contains(fill.contentHex), context)
                    XCTAssertGreaterThanOrEqual(Self.contrast(fill.fillHex, fill.contentHex), 4.5, context)
                    XCTAssertGreaterThanOrEqual(Self.contrast(fill.pressedHex, fill.contentHex), 4.5, context)
                    XCTAssertNotEqual(fill.pressedHex, fill.fillHex, "\(context): pressed state must be visible")
                }
            }
        }
    }

    func testDarkChromaticFillsDeepenForWhiteContentAndKeepTheirHue() {
        for preset in AidenThemePresetID.allCases {
            let palette = AidenThemeCatalog.palette(preset: preset, scheme: .dark)
            var fills = [("danger", palette.dangerHex, palette.dangerSolidFill)]
            // Monochrome's and Aiden's accents are ink, not a hue.
            if preset != .monochrome, preset != .aiden {
                fills.append(("accent", palette.accentHex, palette.accentSolidFill))
            }
            for (tone, rawHex, fill) in fills {
                let context = "\(preset) dark \(tone)"
                XCTAssertEqual(fill.contentHex, "#FFFFFF", context)
                // The bright dark-theme hue cannot carry white on its own, so the fill must be deeper.
                XCTAssertLessThan(Self.contrast(rawHex, "#FFFFFF"), 4.5, context)
                XCTAssertLessThan(Self.luminance(fill.fillHex), Self.luminance(rawHex), context)
                XCTAssertLessThan(Self.hueDistance(fill.fillHex, rawHex), 3, context)
                XCTAssertLessThan(Self.luminance(fill.pressedHex), Self.luminance(fill.fillHex), context)
            }
        }
    }

    func testDarkFillsMatchTheDesktopResolver() {
        // Values produced by the desktop `solidFill()` in renderer/shared/appearance.ts.
        // Aiden's accent is ink on the phone, so only its danger fill is shared.
        let expected: [(AidenThemePresetID, accent: String?, danger: String)] = [
            (.aiden, nil, "#CC4B46"),
            (.berry, "#BE5082", "#B9575E"),
            (.paper, "#897354", "#BC5656"),
        ]
        for (preset, accent, danger) in expected {
            let palette = AidenThemeCatalog.palette(preset: preset, scheme: .dark)
            if let accent { XCTAssertEqual(palette.accentSolidFill.fillHex, accent, "\(preset)") }
            XCTAssertEqual(palette.dangerSolidFill.fillHex, danger, "\(preset)")
        }
        XCTAssertEqual(AidenThemeCatalog.palette(preset: .monochrome, scheme: .dark).dangerSolidFill.fillHex, "#D4404E")
    }

    func testMonochromeDarkAccentStaysWhiteWithBlackContent() {
        let fill = AidenThemeCatalog.palette(preset: .monochrome, scheme: .dark).accentSolidFill
        XCTAssertEqual(fill.fillHex, "#FFFFFF")
        XCTAssertEqual(fill.contentHex, "#000000")
    }

    func testLightPresetsKeepTheirAccentWithWhiteContent() {
        for preset in AidenThemePresetID.allCases {
            let palette = AidenThemeCatalog.palette(preset: preset, scheme: .light)
            XCTAssertEqual(palette.accentSolidFill.fillHex, palette.accentHex, "\(preset)")
            XCTAssertEqual(palette.accentSolidFill.contentHex, "#FFFFFF", "\(preset)")
            XCTAssertEqual(palette.dangerSolidFill.contentHex, "#FFFFFF", "\(preset)")
            XCTAssertLessThan(Self.hueDistance(palette.dangerSolidFill.fillHex, palette.dangerHex), 3, "\(preset)")
        }
    }

    private static func channels(_ hex: String) -> [Double] {
        let value = Int(hex.dropFirst(), radix: 16) ?? 0
        return [(value >> 16) & 0xFF, (value >> 8) & 0xFF, value & 0xFF].map { Double($0) / 255 }
    }

    private static func luminance(_ hex: String) -> Double {
        let linear = channels(hex).map { $0 <= 0.04045 ? $0 / 12.92 : pow(($0 + 0.055) / 1.055, 2.4) }
        return 0.2126 * linear[0] + 0.7152 * linear[1] + 0.0722 * linear[2]
    }

    private static func contrast(_ first: String, _ second: String) -> Double {
        let a = luminance(first)
        let b = luminance(second)
        return (max(a, b) + 0.05) / (min(a, b) + 0.05)
    }

    private static func hue(_ hex: String) -> Double {
        let rgb = channels(hex)
        let high = rgb.max()!
        let delta = high - rgb.min()!
        guard delta > 0 else { return 0 }
        let sector: Double = switch high {
        case rgb[0]: (rgb[1] - rgb[2]) / delta
        case rgb[1]: (rgb[2] - rgb[0]) / delta + 2
        default: (rgb[0] - rgb[1]) / delta + 4
        }
        return (sector * 60 + 360).truncatingRemainder(dividingBy: 360)
    }

    private static func hueDistance(_ first: String, _ second: String) -> Double {
        let distance = abs(hue(first) - hue(second))
        return min(distance, 360 - distance)
    }

    @MainActor
    func testAppearanceSelectionIsDeviceLocalAndPersistsAllChoices() throws {
        let suiteName = "AidenAppearanceTests.\(UUID().uuidString)"
        let defaults = try XCTUnwrap(UserDefaults(suiteName: suiteName))
        defer { defaults.removePersistentDomain(forName: suiteName) }

        let initial = AidenAppearanceStore(defaults: defaults)
        XCTAssertEqual(initial.mode, .system)
        XCTAssertEqual(initial.lightPreset, .aiden)
        XCTAssertEqual(initial.darkPreset, .aiden)
        initial.mode = .dark
        initial.lightPreset = .berry
        initial.darkPreset = .moss
        initial.lightUIFont = .rounded
        initial.darkUIFont = .humanist
        initial.lightCodeFont = .menlo
        initial.darkCodeFont = .monaco
        initial.lightContrast = 72
        initial.darkContrast = 84
        initial.lightTranslucentSidebar = false
        initial.darkTranslucentSidebar = false
        initial.reduceMotion = .on
        initial.uiFontSize = 18
        initial.codeFontSize = 17
        initial.diffMarkers = .color

        let restored = AidenAppearanceStore(defaults: defaults)
        XCTAssertEqual(restored.mode, .dark)
        XCTAssertEqual(restored.lightPreset, .berry)
        XCTAssertEqual(restored.darkPreset, .moss)
        XCTAssertEqual(restored.lightUIFont, .rounded)
        XCTAssertEqual(restored.darkUIFont, .humanist)
        XCTAssertEqual(restored.lightCodeFont, .menlo)
        XCTAssertEqual(restored.darkCodeFont, .monaco)
        XCTAssertEqual(restored.lightContrast, 72)
        XCTAssertEqual(restored.darkContrast, 84)
        XCTAssertFalse(restored.lightTranslucentSidebar)
        XCTAssertFalse(restored.darkTranslucentSidebar)
        XCTAssertEqual(restored.reduceMotion, .on)
        XCTAssertEqual(restored.uiFontSize, 18)
        XCTAssertEqual(restored.codeFontSize, 17)
        XCTAssertEqual(restored.diffMarkers, .color)
        XCTAssertEqual(restored.palette(for: .light).accentHex, "#B42C70")
        XCTAssertEqual(restored.palette(for: .dark).accentHex, "#42B596")
        XCTAssertNotEqual(restored.palette(for: .light).secondaryHex, "#6E6470")
        XCTAssertTrue(restored.resolvedReduceMotion(system: false))

        restored.lightContrast = -10
        restored.darkContrast = 110
        restored.uiFontSize = 99
        restored.codeFontSize = 1
        let normalized = AidenAppearanceStore(defaults: defaults)
        XCTAssertEqual(normalized.lightContrast, 0)
        XCTAssertEqual(normalized.darkContrast, 100)
        XCTAssertEqual(normalized.uiFontSize, 18)
        XCTAssertEqual(normalized.codeFontSize, 10)
    }

    @MainActor
    func testThemeTileSelectionAppliesPresetToBothSchemes() throws {
        let suiteName = "AidenAppearanceTests.\(UUID().uuidString)"
        let defaults = try XCTUnwrap(UserDefaults(suiteName: suiteName))
        defer { defaults.removePersistentDomain(forName: suiteName) }

        let store = AidenAppearanceStore(defaults: defaults)
        store.lightPreset = .berry
        store.darkPreset = .moss
        store.selectTheme(.dusk)
        XCTAssertEqual(store.lightPreset, .dusk)
        XCTAssertEqual(store.darkPreset, .dusk)

        let restored = AidenAppearanceStore(defaults: defaults)
        XCTAssertEqual(restored.lightPreset, .dusk)
        XCTAssertEqual(restored.darkPreset, .dusk)
    }

    /// Every theme has a light and a dark look; its tile shows the one the mode gives it,
    /// so Graphite, Dusk and Midnight read light in Light mode and the rest read dark in Dark.
    @MainActor
    func testThemeTilesPreviewTheLookTheModeGivesEveryTheme() throws {
        /// WCAG relative luminance of the drawn tile, sampled inside its top-left, clear of
        /// the rounded corner, the "Aa" and the selection badge.
        func drawnLuminance(_ preset: AidenThemePresetID, mode: AidenAppearanceMode, phone: ColorScheme) throws -> Double {
            let swatch = AidenThemeTileSwatch(preset: preset, mode: mode, selected: false)
                .frame(width: 120)
                .environment(\.colorScheme, phone)
            let renderer = ImageRenderer(content: swatch)
            renderer.scale = 1
            let image = try XCTUnwrap(renderer.cgImage, "\(preset) drew nothing")
            var pixel = [UInt8](repeating: 0, count: 4)
            let context = try XCTUnwrap(CGContext(
                data: &pixel, width: 1, height: 1, bitsPerComponent: 8, bytesPerRow: 4,
                space: CGColorSpace(name: CGColorSpace.sRGB)!,
                bitmapInfo: CGImageAlphaInfo.premultipliedLast.rawValue
            ))
            let (x, y) = (image.width / 5, image.height / 6)
            context.draw(image, in: CGRect(x: -x, y: y - image.height + 1, width: image.width, height: image.height))
            func channel(_ value: UInt8) -> Double {
                let unit = Double(value) / 255
                return unit <= 0.03928 ? unit / 12.92 : pow((unit + 0.055) / 1.055, 2.4)
            }
            XCTAssertEqual(pixel[3], 255, "\(preset) left its preview transparent")
            return 0.2126 * channel(pixel[0]) + 0.7152 * channel(pixel[1]) + 0.0722 * channel(pixel[2])
        }
        let cases: [(AidenAppearanceMode, ColorScheme, Bool)] = [
            (.light, .dark, false), (.dark, .light, true), (.system, .light, false), (.system, .dark, true),
        ]
        for preset in AidenThemePresetID.allCases {
            for (mode, phone, dark) in cases {
                let luminance = try drawnLuminance(preset, mode: mode, phone: phone)
                if dark {
                    XCTAssertLessThan(luminance, 0.1, "\(preset) in \(mode) on a \(phone) phone should preview dark")
                } else {
                    XCTAssertGreaterThan(luminance, 0.5, "\(preset) in \(mode) on a \(phone) phone should preview light")
                }
            }
        }
    }

    /// A v1 snapshot from an older build carries keys this build dropped
    /// (areas, sidebar views, expanded rows). The rest still restores, so the
    /// v2 store can migrate it.
    @MainActor
    func testAnOlderNavigationSnapshotStillRestoresItsWorkspace() throws {
        let suiteName = "AidenWorkspaceSidebarTests.\(UUID().uuidString)"
        let defaults = try XCTUnwrap(UserDefaults(suiteName: suiteName))
        defer { defaults.removePersistentDomain(forName: suiteName) }
        let saved = #"""
        {"areasByInstance":{"mac-one":"workspaces"},"selectedWorkspaceByInstance":{"mac-one":"alpha"},
         "compactWorkspacePathByInstance":{"mac-one":["alpha"]},"compactBotPathByInstance":{},
         "workspaceSidebarOrganizationsByInstance":{"mac-one":"recent","mac-two":"kanban"},
         "expandedSidebarWorkspaceIDsByInstance":{"mac-one":["alpha"]}}
        """#
        defaults.set(Data(saved.utf8), forKey: "aiden.product-navigation.v1")

        let store = AidenProductNavigationStore(defaults: defaults)

        XCTAssertEqual(store.selectedWorkspace(for: "mac-one"), "alpha")
        XCTAssertEqual(store.compactWorkspacePath(for: "mac-one"), ["alpha"])
    }

    @MainActor
    func testWorkspaceArchivesAreDeviceLocalPersistentAndInstallationScoped() throws {
        let suiteName = "AidenWorkspaceArchiveTests.\(UUID().uuidString)"
        let defaults = try XCTUnwrap(UserDefaults(suiteName: suiteName))
        defer { defaults.removePersistentDomain(forName: suiteName) }

        let store = AidenWorkspaceArchiveStore(defaults: defaults)
        XCTAssertFalse(store.hasAcknowledgedDeviceOnlyArchive)
        XCTAssertEqual(store.archivedWorkspaceIDs(for: "mac-one"), [])

        store.acknowledgeDeviceOnlyArchive()
        store.archive(workspaceID: "workspace-a", instanceID: "mac-one")
        store.archive(workspaceID: "workspace-b", instanceID: "mac-one")
        store.archive(workspaceID: "workspace-a", instanceID: "mac-two")

        let restored = AidenWorkspaceArchiveStore(defaults: defaults)
        XCTAssertTrue(restored.hasAcknowledgedDeviceOnlyArchive)
        XCTAssertEqual(restored.archivedWorkspaceIDs(for: "mac-one"), ["workspace-a", "workspace-b"])
        XCTAssertEqual(restored.archivedWorkspaceIDs(for: "mac-two"), ["workspace-a"])
        XCTAssertEqual(restored.archivedWorkspaceIDs(for: nil), [])

        restored.unarchive(workspaceID: "workspace-a", instanceID: "mac-one")
        XCTAssertEqual(restored.archivedWorkspaceIDs(for: "mac-one"), ["workspace-b"])
        XCTAssertEqual(restored.archivedWorkspaceIDs(for: "mac-two"), ["workspace-a"])
    }

    @MainActor
    func testWorkspaceArchivePruningOnlyDropsMissingServerRecordsForActiveInstallation() throws {
        let suiteName = "AidenWorkspaceArchivePruneTests.\(UUID().uuidString)"
        let defaults = try XCTUnwrap(UserDefaults(suiteName: suiteName))
        defer { defaults.removePersistentDomain(forName: suiteName) }

        let store = AidenWorkspaceArchiveStore(defaults: defaults)
        store.archive(workspaceID: "keep", instanceID: "mac-one")
        store.archive(workspaceID: "removed", instanceID: "mac-one")
        store.archive(workspaceID: "other-installation", instanceID: "mac-two")

        store.prune(instanceID: "mac-one", validWorkspaceIDs: ["keep", "active"])

        XCTAssertEqual(store.archivedWorkspaceIDs(for: "mac-one"), ["keep"])
        XCTAssertEqual(store.archivedWorkspaceIDs(for: "mac-two"), ["other-installation"])

        let restored = AidenWorkspaceArchiveStore(defaults: defaults)
        XCTAssertEqual(restored.archivedWorkspaceIDs(for: "mac-one"), ["keep"])
        XCTAssertEqual(restored.archivedWorkspaceIDs(for: "mac-two"), ["other-installation"])
    }

    func testPhotoLibraryUsageDescriptionCoversPickerAndSaveActions() throws {
        let saveValue = try XCTUnwrap(
            Bundle.main.object(forInfoDictionaryKey: "NSPhotoLibraryAddUsageDescription") as? String
        )
        XCTAssertTrue(saveValue.contains("only when you choose"))
        XCTAssertTrue(saveValue.contains("Save Image"))

        let pickerValue = try XCTUnwrap(
            Bundle.main.object(forInfoDictionaryKey: "NSPhotoLibraryUsageDescription") as? String
        )
        XCTAssertTrue(pickerValue.contains("when you open the attachment picker"))
        XCTAssertTrue(pickerValue.contains("paired computer"))
    }

    func testAttachmentPickerSelectionPreservesTapOrderAndHonorsCapacity() {
        var selected: [String] = []
        selected = AidenAttachmentPickerPolicy.toggledSelection(selected, id: "photo-2", capacity: 2)
        selected = AidenAttachmentPickerPolicy.toggledSelection(selected, id: "photo-1", capacity: 2)
        XCTAssertEqual(selected, ["photo-2", "photo-1"])

        selected = AidenAttachmentPickerPolicy.toggledSelection(selected, id: "photo-3", capacity: 2)
        XCTAssertEqual(selected, ["photo-2", "photo-1"])

        selected = AidenAttachmentPickerPolicy.toggledSelection(selected, id: "photo-2", capacity: 2)
        XCTAssertEqual(selected, ["photo-1"])
    }

    func testAttachmentPickerRefreshDropsInaccessibleSelectionAndKeepsOrder() {
        let selected = ["first", "removed", "last"]
        XCTAssertEqual(
            AidenAttachmentPickerPolicy.visibleSelection(selected, visibleIDs: ["last", "first"]),
            ["first", "last"]
        )
        XCTAssertTrue(AidenAttachmentPickerPolicy.visibleSelection(selected, visibleIDs: []).isEmpty)
    }

    func testPhotoLibraryBoundedRenderingKeepsTransparency() throws {
        XCTAssertEqual(AidenPhotoLibraryImageLoader.maximumRequestedPixelDimension, 2_048)
        let format = UIGraphicsImageRendererFormat.default()
        format.opaque = false
        let transparent = UIGraphicsImageRenderer(
            size: CGSize(width: 32, height: 32), format: format
        ).image { context in
            UIColor.red.withAlphaComponent(0.5).setFill()
            context.fill(CGRect(x: 0, y: 0, width: 32, height: 32))
        }
        let data = try AidenPhotoLibraryImageLoader.encodedData(from: transparent)
        XCTAssertTrue(data.starts(with: [0x89, 0x50, 0x4E, 0x47]))

        let opaqueFormat = UIGraphicsImageRendererFormat.default()
        opaqueFormat.opaque = true
        let opaque = UIGraphicsImageRenderer(
            size: CGSize(width: 32, height: 32), format: opaqueFormat
        ).image { context in
            UIColor.blue.setFill()
            context.fill(CGRect(x: 0, y: 0, width: 32, height: 32))
        }
        let jpeg = try AidenPhotoLibraryImageLoader.encodedData(from: opaque)
        XCTAssertTrue(jpeg.starts(with: [0xFF, 0xD8]))
    }

    func testPhotoLibraryTerminalCallbacksAreNotDiscardedAsDegraded() {
        let degraded: [AnyHashable: Any] = [PHImageResultIsDegradedKey: true]
        XCTAssertTrue(AidenPhotoLibraryImageLoader.isNonterminalDegradedResult(degraded))
        XCTAssertFalse(AidenPhotoLibraryImageLoader.isNonterminalDegradedResult([
            PHImageResultIsDegradedKey: true,
            PHImageCancelledKey: true,
        ]))
        XCTAssertFalse(AidenPhotoLibraryImageLoader.isNonterminalDegradedResult([
            PHImageResultIsDegradedKey: true,
            PHImageErrorKey: NSError(domain: "PhotoKitTest", code: 1),
        ]))
    }

    func testAttachmentPickerCapacityAndConfirmationCopyAreBounded() {
        XCTAssertEqual(AidenAttachmentPickerPolicy.availableCapacity(pendingCount: 0), 10)
        XCTAssertEqual(AidenAttachmentPickerPolicy.availableCapacity(pendingCount: 9), 1)
        XCTAssertEqual(AidenAttachmentPickerPolicy.availableCapacity(pendingCount: 12), 0)
        XCTAssertEqual(AidenAttachmentPickerPolicy.confirmationLabel(count: 1), "Add 1 Photo")
        XCTAssertEqual(AidenAttachmentPickerPolicy.confirmationLabel(count: 3), "Add 3 Photos")
    }

    func testAttachmentPickerPresentationIsSubtleAsymmetricAndReducedMotionAware() {
        XCTAssertEqual(AidenAttachmentPickerPresentationMotion.hiddenScale, 0.96, accuracy: 0.001)
        XCTAssertEqual(AidenAttachmentPickerPresentationMotion.hiddenVerticalOffset, 8, accuracy: 0.001)
        XCTAssertEqual(AidenAttachmentPickerPresentationMotion.entranceDuration, 0.2, accuracy: 0.001)
        XCTAssertEqual(AidenAttachmentPickerPresentationMotion.exitDuration, 0.16, accuracy: 0.001)
        XCTAssertLessThan(
            AidenAttachmentPickerPresentationMotion.exitDuration,
            AidenAttachmentPickerPresentationMotion.entranceDuration
        )
        XCTAssertNil(AidenAttachmentPickerPresentationMotion.transition(
            isPresented: true,
            reduceMotion: true
        ))
        XCTAssertNotNil(AidenAttachmentPickerPresentationMotion.transition(
            isPresented: false,
            reduceMotion: false
        ))
    }

    func testAttachmentLifecycleFenceRejectsLateWorkWithoutClearingANewerOperation() {
        var fence = AidenAttachmentLifecycleFence()
        let first = fence.begin()
        fence.invalidate()
        let second = fence.begin()

        XCTAssertFalse(fence.consume(first))
        XCTAssertEqual(fence.activeID, second)
        XCTAssertTrue(fence.consume(second))
        XCTAssertNil(fence.activeID)
    }

    func testAttachmentPickerRespectsReadOnlyAndBusyStates() {
        XCTAssertTrue(AidenAttachmentPickerPolicy.canPresent(
            isReadOnly: false,
            isStreaming: false,
            isUploading: false,
            isPreparing: false,
            capacity: 10
        ))
        XCTAssertFalse(AidenAttachmentPickerPolicy.canPresent(
            isReadOnly: true,
            isStreaming: false,
            isUploading: false,
            isPreparing: false,
            capacity: 10
        ))
        XCTAssertFalse(AidenAttachmentPickerPolicy.canPresent(
            isReadOnly: false,
            isStreaming: true,
            isUploading: false,
            isPreparing: false,
            capacity: 10
        ))
        XCTAssertFalse(AidenAttachmentPickerPolicy.canPresent(
            isReadOnly: false,
            isStreaming: false,
            isUploading: false,
            isPreparing: true,
            capacity: 10
        ))
        XCTAssertFalse(AidenAttachmentPickerPolicy.canPresent(
            isReadOnly: false,
            isStreaming: false,
            isUploading: false,
            isPreparing: false,
            capacity: 0
        ))
    }

    func testAttachmentPickerLayoutStaysBoundedAcrossRegularWidthWindowSizes() {
        let fullSize = AidenAttachmentPickerLayout.resolve(
            containerSize: CGSize(width: 1_024, height: 1_260),
            mode: .photos,
            attachmentButtonCenter: CGPoint(x: 50, y: 1_224),
            widthIsRegular: true
        )
        XCTAssertEqual(fullSize.panelSize.width, 620, accuracy: 0.001)
        XCTAssertEqual(fullSize.panelSize.height, 700, accuracy: 0.001)
        XCTAssertEqual(AidenAttachmentPickerLayout.photoCellSide(panelWidth: fullSize.panelSize.width), 205)

        let splitView = AidenAttachmentPickerLayout.resolve(
            containerSize: CGSize(width: 540, height: 720),
            mode: .camera,
            attachmentButtonCenter: CGPoint(x: 50, y: 684),
            widthIsRegular: true
        )
        XCTAssertEqual(splitView.panelSize.width, 516, accuracy: 0.001)
        XCTAssertLessThanOrEqual(splitView.panelSize.height + splitView.bottomPadding, 720)
        XCTAssertEqual(AidenAttachmentPickerLayout.photoColumnCount, 3)

        let narrowDetailInLandscapeWindow = AidenAttachmentPickerLayout.resolve(
            containerSize: CGSize(width: 540, height: 720),
            windowSize: CGSize(width: 1_024, height: 768),
            mode: .photos,
            attachmentButtonCenter: CGPoint(x: 50, y: 684),
            widthIsRegular: true
        )
        XCTAssertEqual(narrowDetailInLandscapeWindow.panelSize.width, 488, accuracy: 0.001)
        XCTAssertEqual(narrowDetailInLandscapeWindow.leadingPadding, 26, accuracy: 0.001)

        let unknownWindow = AidenChatReadableLayout.contentWidth(
            containerSize: CGSize(width: 1_024, height: 768),
            windowSize: .zero,
            widthIsRegular: true
        )
        XCTAssertEqual(unknownWindow, 512, accuracy: 0.001)
    }

    func testAttachmentPickerLayoutHandlesRotationAndCompactHeight() {
        let landscape = AidenAttachmentPickerLayout.resolve(
            containerSize: CGSize(width: 1_366, height: 900),
            mode: .photos,
            attachmentButtonCenter: CGPoint(x: 50, y: 864),
            widthIsRegular: true
        )
        XCTAssertEqual(landscape.panelSize.width, 620, accuracy: 0.001)
        XCTAssertEqual(landscape.panelSize.height, 594, accuracy: 0.001)

        let compactHeight = AidenAttachmentPickerLayout.resolve(
            containerSize: CGSize(width: 375, height: 300),
            mode: .camera,
            attachmentButtonCenter: CGPoint(x: 50, y: 264),
            widthIsRegular: false
        )
        XCTAssertEqual(compactHeight.panelSize.width, 351, accuracy: 0.001)
        XCTAssertEqual(compactHeight.panelSize.height, 280, accuracy: 0.001)
        XCTAssertLessThanOrEqual(compactHeight.panelSize.height + compactHeight.bottomPadding, 300)
    }

    @MainActor
    func testAttachmentPickerMovesBetweenMenuCameraAndPhotos() {
        let picker = AidenAttachmentPickerState()
        picker.openMenu()
        XCTAssertEqual(picker.mode, .menu)

        picker.beginShowingCamera()
        XCTAssertEqual(picker.mode, .camera)

        picker.backToMenu()
        picker.beginShowingPhotos()
        XCTAssertEqual(picker.mode, .photos)
        picker.markLibraryForRefresh()
        XCTAssertEqual(picker.libraryStatus, .loading)
    }

    @MainActor
    func testAttachmentPickerDismissalImmediatelyInvalidatesLibraryLoad() {
        let picker = AidenAttachmentPickerState()
        picker.openMenu()
        picker.beginShowingPhotos()
        let generation = picker.markLibraryForRefresh()

        picker.dismiss()

        XCTAssertEqual(picker.mode, .closed)
        XCTAssertFalse(picker.isPresented)
        XCTAssertFalse(picker.isCurrentLibraryLoad(generation))
        XCTAssertTrue(picker.selectedAssetIDs.isEmpty)
    }

    @MainActor
    func testAttachmentPickerIgnoresSupersededAndDismissedLibraryLoads() {
        let picker = AidenAttachmentPickerState()
        picker.openMenu()
        picker.beginShowingPhotos()
        let first = picker.markLibraryForRefresh()
        let second = picker.markLibraryForRefresh()
        picker.applyLibraryResult([], authorization: .denied, generation: first)
        XCTAssertEqual(picker.libraryStatus, .loading)
        picker.applyLibraryResult([], authorization: .authorized, generation: second)
        XCTAssertEqual(picker.libraryStatus, .empty)

        picker.dismiss()
        picker.openMenu()
        picker.beginShowingPhotos()
        let reopened = picker.markLibraryForRefresh()
        picker.applyLibraryResult([], authorization: .denied, generation: second)
        XCTAssertEqual(picker.libraryStatus, .loading)
        picker.applyLibraryResult([], authorization: .denied, generation: reopened)
        XCTAssertEqual(picker.libraryStatus, .denied)
    }

    func testCameraAuthorizationPolicyMapsEveryKnownState() {
        XCTAssertEqual(AidenAttachmentCameraPermissionPolicy.status(for: .authorized), .configuring)
        XCTAssertEqual(AidenAttachmentCameraPermissionPolicy.status(for: .notDetermined), .requestingPermission)
        XCTAssertEqual(AidenAttachmentCameraPermissionPolicy.status(for: .denied), .denied)
        XCTAssertEqual(AidenAttachmentCameraPermissionPolicy.status(for: .restricted), .restricted)
    }

    // MARK: - Remote Slice 2 busy-composer run input

    private func runInputResult(
        status: AidenStreamInputStatus,
        queue: AidenStreamInputQueue? = nil,
        reason: AidenStreamInputRejectionReason? = nil,
        committed: Bool = false
    ) -> AidenStreamInputResult {
        AidenStreamInputResult(
            streamId: "stream-1",
            chatId: "chat-1",
            turnId: "turn-1",
            mode: .steer,
            status: status,
            queue: queue,
            reason: reason,
            committed: committed,
            messageId: committed ? "message-1" : nil
        )
    }

    func testRunInputPillRequiresBusyControlledSupportedRun() {
        XCTAssertTrue(AidenRunInputPresentation.offersRunInput(
            isStreaming: true, canControl: true, supports: true
        ))
        // Old servers keep the Stop-only control.
        XCTAssertFalse(AidenRunInputPresentation.offersRunInput(
            isStreaming: true, canControl: true, supports: false
        ))
        XCTAssertFalse(AidenRunInputPresentation.offersRunInput(
            isStreaming: false, canControl: true, supports: true
        ))
        XCTAssertFalse(AidenRunInputPresentation.offersRunInput(
            isStreaming: true, canControl: false, supports: true
        ))
    }

    func testRunInputDraftConsumedOnlyForCommittedOutcomes() {
        XCTAssertTrue(AidenRunInputPresentation.consumesDraft(runInputResult(status: .admitted)))
        XCTAssertTrue(AidenRunInputPresentation.consumesDraft(
            runInputResult(status: .rejected, reason: .runNotActive, committed: true)
        ))
        XCTAssertFalse(AidenRunInputPresentation.consumesDraft(
            runInputResult(status: .rejected, reason: .capacity, committed: false)
        ))
    }

    func testRunInputConsumedDraftPreservesInFlightTyping() {
        XCTAssertEqual(
            AidenRunInputPresentation.consumedDraft(submitted: "fix it", current: "fix it"),
            ""
        )
        XCTAssertEqual(
            AidenRunInputPresentation.consumedDraft(submitted: "fix it", current: "fix it\nplease"),
            "please"
        )
        // A diverged draft (user replaced the text entirely) is left alone.
        XCTAssertEqual(
            AidenRunInputPresentation.consumedDraft(submitted: "fix it", current: "different"),
            "different"
        )
    }

    func testRunInputReceiptsCoverAdmittedAndCommittedRejections() {
        XCTAssertEqual(
            AidenRunInputPresentation.receipt(for: runInputResult(status: .admitted, queue: .steer)),
            "Steering the current run"
        )
        XCTAssertEqual(
            AidenRunInputPresentation.receipt(for: runInputResult(status: .admitted, queue: .followUp)),
            "Queued to run next"
        )
        XCTAssertEqual(
            AidenRunInputPresentation.receipt(
                for: runInputResult(status: .rejected, reason: .runNotActive, committed: true)
            ),
            "Saved to the chat — the run ended before it could use it"
        )
        XCTAssertEqual(
            AidenRunInputPresentation.receipt(
                for: runInputResult(status: .rejected, reason: .invalid, committed: true)
            ),
            "Saved to the chat — it wasn't sent to the run"
        )
        XCTAssertNil(AidenRunInputPresentation.receipt(
            for: runInputResult(status: .rejected, reason: .capacity, committed: false)
        ))
    }

    func testRunInputRejectionMessagesKeepDraftSemantics() {
        for reason in [AidenStreamInputRejectionReason.runNotActive, .cancelled, .capacity, .invalid] {
            XCTAssertTrue(
                AidenRunInputPresentation.rejectionMessage(reason).contains("unchanged"),
                "\(reason) must promise draft retention"
            )
        }
        XCTAssertTrue(AidenRunInputPresentation.rejectionMessage(nil).contains("unchanged"))
    }

    func testRunInputIdempotencyKeyReusesOnlyIdenticalAttempts() {
        let attempt = AidenRunInputPresentation.Attempt(
            key: UUID(), streamId: "stream-1", mode: .steer, text: "hold on"
        )
        XCTAssertTrue(AidenRunInputPresentation.reusesIdempotencyKey(
            last: attempt, streamId: "stream-1", mode: .steer, text: "hold on"
        ))
        XCTAssertFalse(AidenRunInputPresentation.reusesIdempotencyKey(
            last: attempt, streamId: "stream-1", mode: .queue, text: "hold on"
        ))
        XCTAssertFalse(AidenRunInputPresentation.reusesIdempotencyKey(
            last: attempt, streamId: "stream-1", mode: .steer, text: "different"
        ))
        XCTAssertFalse(AidenRunInputPresentation.reusesIdempotencyKey(
            last: attempt, streamId: "stream-2", mode: .steer, text: "hold on"
        ))
        XCTAssertFalse(AidenRunInputPresentation.reusesIdempotencyKey(
            last: nil, streamId: "stream-1", mode: .steer, text: "hold on"
        ))
    }
}

extension AidenChatTests {
    @MainActor
    func testBackgroundReconciliationReportsTheCurrentMessageWhenChatResumes() async throws {
        let root = FileManager.default.temporaryDirectory.appending(path: "aiden-read-admission-\(UUID())")
        defer {
            try? FileManager.default.removeItem(at: root)
            AidenChatProgressLifecycleURLProtocol.reset()
        }
        let date = ISO8601DateFormatter().date(from: "2026-09-27T12:00:00Z")!
        let first = AidenChat(
            id: "chat-progress-lifecycle", workspaceId: "workspace-1", title: "Read boundary",
            providerId: nil, modelId: nil,
            messages: [AidenChatMessage(id: "reply-one", role: .assistant, text: "First", createdAt: date)],
            createdAt: date, updatedAt: date, revision: "read-r1"
        )
        let fixture = AidenChatReadStateHTTPFixture(chat: first)
        let cache = AidenChatCache(root: root)
        let model = try await makeProgressLifecycleModel(
            mode: .denied,
            cache: cache,
            initialChat: first,
            responseOverride: { fixture.response($0) }
        )

        model.setSceneActive(true)
        await model.load(observeProgress: false)
        XCTAssertTrue(fixture.reportedMessageIDs.isEmpty, "a hidden chat must not be marked read")

        model.setChatForegrounded(true)
        for _ in 0..<100 where fixture.reportedMessageIDs.isEmpty {
            try await Task.sleep(for: .milliseconds(20))
        }
        XCTAssertEqual(fixture.reportedMessageIDs, ["reply-one"])

        model.setSceneActive(false)
        var second = first
        second.revision = "read-r2"
        second.messages.append(AidenChatMessage(id: "reply-two", role: .assistant, text: "Unseen", createdAt: date))
        fixture.setChat(second)
        await model.load(observeProgress: false)
        XCTAssertEqual(model.chat.revision, "read-r2")
        XCTAssertEqual(fixture.reportedMessageIDs, ["reply-one"], "background reconciliation must leave the new reply unread")

        model.setSceneActive(true)
        for _ in 0..<100 where fixture.reportedMessageIDs.count < 2 {
            try await Task.sleep(for: .milliseconds(20))
        }
        model.setSceneActive(true)
        try await Task.sleep(for: .milliseconds(80))
        XCTAssertEqual(fixture.reportedMessageIDs, ["reply-one", "reply-two"], "resuming reports the current snapshot once")
        model.setChatForegrounded(false)
        model.setSceneActive(false)
    }

    private func questionFixture(
        multiSelect: Bool = false,
        options: [AidenRemoteQuestionOption]? = nil
    ) -> AidenRemoteQuestion {
        AidenRemoteQuestion(
            question: "Which tolerance?",
            header: "Chamfer",
            multiSelect: multiSelect,
            options: options ?? [
                AidenRemoteQuestionOption(label: "0.5 mm", description: "Standard."),
                AidenRemoteQuestionOption(label: "1.0 mm", description: "Heavy."),
            ]
        )
    }

    func testQuestionTabsRetainCustomAndMultiSelectAnswersWhenRevisited() {
        let questions = [questionFixture(), questionFixture(multiSelect: true)]
        var draft = AidenQuestionComposerDraft()
        draft.customOpen.insert(0)
        draft.customAnswers[0] = "  Make it 2 mm  "
        draft.move(to: 1, questions: questions)
        draft.toggle("0.5 mm", questions: questions)
        draft.toggle("1.0 mm", questions: questions)
        draft.move(to: 0, questions: questions)
        XCTAssertEqual(draft.activeIndex, 0)
        XCTAssertTrue(draft.customOpen.contains(0))
        XCTAssertEqual(draft.customAnswers[0], "  Make it 2 mm  ")
        draft.move(to: 7, questions: questions)
        XCTAssertEqual(draft.activeIndex, 0)
        XCTAssertEqual(draft.answers(for: questions), [
            .custom(questionIndex: 0, answer: "Make it 2 mm"),
            .multi(questionIndex: 1, selected: ["0.5 mm", "1.0 mm"]),
        ])
    }

    func testRecommendedOptionsStartSelectedAndShowWithoutTheMarker() {
        XCTAssertTrue(AidenQuestionAnswerDraft.recommendedLabel("Postgres (Recommended)") == ("Postgres", true))
        XCTAssertTrue(AidenQuestionAnswerDraft.recommendedLabel("Postgres(recommended)") == ("Postgres", true))
        XCTAssertTrue(AidenQuestionAnswerDraft.recommendedLabel("(Recommended)") == ("(Recommended)", false))
        XCTAssertTrue(AidenQuestionAnswerDraft.recommendedLabel("(Recommended) Postgres") == ("(Recommended) Postgres", false))

        let questions = [
            questionFixture(options: [
                AidenRemoteQuestionOption(label: "0.5 mm", description: "Standard."),
                AidenRemoteQuestionOption(label: "1.0 mm (Recommended)", description: "Heavy."),
                AidenRemoteQuestionOption(label: "2.0 mm (Recommended)", description: "Heavier."),
            ]),
            questionFixture(multiSelect: true, options: [
                AidenRemoteQuestionOption(label: "Top (Recommended)", description: "Top edge."),
                AidenRemoteQuestionOption(label: "Side", description: "Side edge."),
                AidenRemoteQuestionOption(label: "Bottom (Recommended)", description: "Bottom edge."),
            ]),
            questionFixture(),
        ]
        let draft = AidenQuestionComposerDraft(questions: questions)
        // Accepting them sends the full labels, which are the options' identities.
        XCTAssertEqual(draft.answers(for: questions), [
            .option(questionIndex: 0, answer: "1.0 mm (Recommended)"),
            .multi(questionIndex: 1, selected: ["Top (Recommended)", "Bottom (Recommended)"]),
        ])
    }

    func testQuestionAnswerDraftBuildsWireAnswersInOrder() {
        let questions = [questionFixture(), questionFixture(multiSelect: true)]
        let answers = AidenQuestionAnswerDraft.answers(
            for: questions,
            selections: [0: ["0.5 mm"], 1: ["0.5 mm", "1.0 mm"]],
            customAnswers: [:]
        )
        XCTAssertEqual(answers, [
            .option(questionIndex: 0, answer: "0.5 mm"),
            .multi(questionIndex: 1, selected: ["0.5 mm", "1.0 mm"]),
        ])
    }

    func testQuestionAnswerDraftCustomTextWinsAndTrims() {
        let questions = [questionFixture()]
        let answers = AidenQuestionAnswerDraft.answers(
            for: questions,
            selections: [0: ["0.5 mm"]],
            customAnswers: [0: "  make it 2 mm  "]
        )
        XCTAssertEqual(answers, [.custom(questionIndex: 0, answer: "make it 2 mm")])
    }

    func testQuestionAnswerDraftSkipsUnaddressedQuestions() {
        let questions = [questionFixture(), questionFixture()]
        let answers = AidenQuestionAnswerDraft.answers(
            for: questions,
            selections: [1: ["1.0 mm"]],
            customAnswers: [0: "   "]
        )
        XCTAssertEqual(answers, [.option(questionIndex: 1, answer: "1.0 mm")])
    }

    func testQuestionToggleReplacesSingleSelectAndAccumulatesMulti() {
        var selections = AidenQuestionAnswerDraft.toggled(
            selections: [:], questionIndex: 0, label: "0.5 mm", multiSelect: false
        )
        selections = AidenQuestionAnswerDraft.toggled(
            selections: selections, questionIndex: 0, label: "1.0 mm", multiSelect: false
        )
        XCTAssertEqual(selections[0], ["1.0 mm"])

        selections = AidenQuestionAnswerDraft.toggled(
            selections: selections, questionIndex: 0, label: "0.5 mm", multiSelect: true
        )
        XCTAssertEqual(selections[0], ["1.0 mm", "0.5 mm"])
        selections = AidenQuestionAnswerDraft.toggled(
            selections: selections, questionIndex: 0, label: "1.0 mm", multiSelect: true
        )
        XCTAssertEqual(selections[0], ["0.5 mm"])
        selections = AidenQuestionAnswerDraft.toggled(
            selections: selections, questionIndex: 0, label: "0.5 mm", multiSelect: true
        )
        XCTAssertNil(selections[0])
    }

    func testPendingQuestionResolutionBindsIdentityAndExpiry() throws {
        let pending = try AidenRemoteJSONDecoder.decode(
            AidenStreamPendingQuestion.self,
            from: Data(#"""
            {
              "promptId": "q-1", "streamId": "stream-1", "chatId": "chat-1",
              "toolCallId": "tool-1", "expiresAt": "2026-08-18T19:06:10.000Z",
              "questions": [{
                "question": "Which tolerance?", "header": "Chamfer",
                "multiSelect": false,
                "options": [
                  {"label": "0.5 mm", "description": "Standard."},
                  {"label": "1.0 mm", "description": "Heavy."}
                ]
              }]
            }
            """#.utf8)
        )
        let resolved = AidenPendingQuestionResolution.resolve(
            pending, streamId: "stream-1", chatId: "chat-1",
            now: ISO8601DateFormatter().date(from: "2026-08-18T19:00:00Z")!
        )
        XCTAssertEqual(resolved?.id, "q-1")
        XCTAssertEqual(resolved?.questions.count, 1)
        XCTAssertTrue(resolved?.canRespond == true)

        XCTAssertNil(AidenPendingQuestionResolution.resolve(
            pending, streamId: "other", chatId: "chat-1",
            now: ISO8601DateFormatter().date(from: "2026-08-18T19:00:00Z")!
        ))
        XCTAssertNil(AidenPendingQuestionResolution.resolve(
            pending, streamId: "stream-1", chatId: "chat-1",
            now: ISO8601DateFormatter().date(from: "2026-08-18T19:07:00Z")!
        ))
        XCTAssertNil(AidenPendingQuestionResolution.resolve(
            nil, streamId: "stream-1", chatId: "chat-1"
        ))
    }

    func testPendingQuestionDecodeFailsClosedOnGrammarViolations() {
        let base = #"""
        {
          "promptId": "q-1", "streamId": "stream-1", "chatId": "chat-1",
          "toolCallId": "tool-1", "expiresAt": "2026-08-18T19:06:10.000Z",
          "questions": QUESTIONS
        }
        """#
        let oneOption = #"[{"question":"Q?","header":"H","multiSelect":false,"options":[{"label":"A","description":"d"}]}]"#
        let duplicateLabels = #"[{"question":"Q?","header":"H","multiSelect":false,"options":[{"label":"A","description":"d"},{"label":"A","description":"e"}]}]"#
        let reservedLabel = #"[{"question":"Q?","header":"H","multiSelect":false,"options":[{"label":"Other","description":"d"},{"label":"A","description":"e"}]}]"#
        for questions in [oneOption, duplicateLabels, reservedLabel] {
            XCTAssertThrowsError(
                try AidenRemoteJSONDecoder.decode(
                    AidenStreamPendingQuestion.self,
                    from: Data(base.replacingOccurrences(of: "QUESTIONS", with: questions).utf8)
                ),
                "question grammar violation must fail closed"
            )
        }
    }
}

final class AidenQuietOpenChatTests: XCTestCase {
    func testBackgroundChatPublishesEveryStatus() {
        for state in [
            AidenStreamState.queued, .running, .waitingForApproval, .reconciling,
            .done, .error, .cancelled, .interrupted,
        ] {
            XCTAssertTrue(
                AidenQuietOpenChat.publishesStatus(state, isChatForegrounded: false),
                "\(state) must publish while the chat is not foregrounded"
            )
        }
        XCTAssertTrue(AidenQuietOpenChat.publishesAmbientProgress(isChatForegrounded: false))
    }

    func testForegroundChatSuppressesAmbientProgress() {
        for state in [AidenStreamState.queued, .reconciling, .running] {
            XCTAssertFalse(
                AidenQuietOpenChat.publishesStatus(state, isChatForegrounded: true),
                "\(state) is ambient churn and must be suppressed"
            )
        }
        XCTAssertFalse(AidenQuietOpenChat.publishesAmbientProgress(isChatForegrounded: true))
    }

    func testForegroundChatStillPublishesBlockingAndTerminalStates() {
        for state in [
            AidenStreamState.waitingForApproval, .done, .cancelled, .error, .interrupted,
        ] {
            XCTAssertTrue(
                AidenQuietOpenChat.publishesStatus(state, isChatForegrounded: true),
                "\(state) needs attention or clears the surface and must publish"
            )
        }
    }
}

private final class FakeRunAlertCenter: AidenRunAlertCenter {
    var status: UNAuthorizationStatus
    var grantsAuthorization: Bool
    private(set) var authorizationRequests = 0
    private(set) var posted: [UNNotificationRequest] = []

    init(status: UNAuthorizationStatus = .authorized, grantsAuthorization: Bool = true) {
        self.status = status
        self.grantsAuthorization = grantsAuthorization
    }

    /// Runs while the authorization lookup is suspended, so a test can move
    /// the app between foreground and background across the await.
    var duringStatusLookup: (@MainActor () -> Void)?

    func currentAuthorizationStatus() async -> UNAuthorizationStatus {
        if let duringStatusLookup { await duringStatusLookup() }
        return status
    }

    func requestAlertAuthorization() async -> Bool {
        authorizationRequests += 1
        status = grantsAuthorization ? .authorized : .denied
        return grantsAuthorization
    }

    func add(_ request: UNNotificationRequest) async throws { posted.append(request) }
}

@MainActor
final class AidenRunAlertTests: XCTestCase {
    private var defaults: UserDefaults!
    private var suiteName: String!
    private var appState = AidenRunAlertAppState.background

    override func setUp() {
        super.setUp()
        suiteName = "AidenRunAlertTests.\(UUID().uuidString)"
        defaults = UserDefaults(suiteName: suiteName)
        appState = .background
    }

    override func tearDown() {
        defaults.removePersistentDomain(forName: suiteName)
        super.tearDown()
    }

    private func notifier(_ center: FakeRunAlertCenter) -> AidenRunAlertNotifier {
        AidenRunAlertNotifier(defaults: defaults, center: center, appState: { [unowned self] in self.appState })
    }

    private func notify(
        _ notifier: AidenRunAlertNotifier,
        _ kind: AidenRunAlertKind,
        id: String = "prompt-1",
        instanceID: String = "mac-a",
        chatID: String = "chat-1",
        isChatOnScreen: Bool = false
    ) async {
        await notifier.notify(
            kind,
            id: id,
            instanceID: instanceID,
            chatID: chatID,
            chatTitle: "Ship the release",
            isChatOnScreen: isChatOnScreen
        )
    }

    func testBlockingPromptPostsOneTimeSensitiveAlertThatOpensItsChat() async throws {
        let center = FakeRunAlertCenter()
        let notifier = notifier(center)
        await notify(notifier, .needsAnswer, id: "question-7")
        await notify(notifier, .needsAnswer, id: "question-7")

        XCTAssertEqual(center.posted.count, 1, "a prompt alerts once, however often the wait is re-reported")
        let content = try XCTUnwrap(center.posted.first?.content)
        XCTAssertEqual(content.title, "Ship the release")
        XCTAssertEqual(content.body, "Needs your answer")
        XCTAssertEqual(content.interruptionLevel, .timeSensitive)
        let url = try XCTUnwrap(AidenRunAlertNotifier.deepLink(from: content.userInfo))
        let request = try XCTUnwrap(AidenDeepLink.request(from: url))
        XCTAssertEqual(request.destination, .chat("chat-1"))
        XCTAssertEqual(request.instanceId, "mac-a")
    }

    func testDedupeIsPerPromptAndPerInstanceAndSurvivesANewNotifier() async {
        let center = FakeRunAlertCenter()
        await notify(notifier(center), .needsApproval, id: "approval-1")
        await notify(notifier(center), .needsApproval, id: "approval-1")
        XCTAssertEqual(center.posted.count, 1, "the delivered set persists across notifier instances")

        await notify(notifier(center), .needsApproval, id: "approval-2")
        await notify(notifier(center), .needsApproval, id: "approval-1", instanceID: "mac-b")
        XCTAssertEqual(center.posted.count, 3)
        XCTAssertEqual(center.posted.map(\.content.body), Array(repeating: "Needs your approval", count: 3))
    }

    func testAlertsPostOnlyWhileTheUserIsAwayAndStayQuietForTheOpenChat() async {
        let center = FakeRunAlertCenter()
        let notifier = notifier(center)

        appState = .active
        await notify(notifier, .needsApproval, id: "a-active")
        await notify(notifier, .failed, id: "stream-active")
        XCTAssertTrue(center.posted.isEmpty, "the active app already shows the prompt and result")

        appState = .inactive
        await notify(notifier, .needsApproval, id: "a-overlay", isChatOnScreen: true)
        XCTAssertTrue(center.posted.isEmpty, "an overlay over the open chat returns straight to it")
        await notify(notifier, .needsApproval, id: "a-other", chatID: "chat-2", isChatOnScreen: false)
        XCTAssertEqual(center.posted.count, 1)

        appState = .background
        await notify(notifier, .needsAnswer, id: "q-bg", isChatOnScreen: true)
        XCTAssertEqual(center.posted.count, 2, "a backgrounded app alerts even for the chat left open")

        // A prompt suppressed while active can still alert once the user leaves.
        await notify(notifier, .needsApproval, id: "a-active")
        XCTAssertEqual(center.posted.count, 3)
    }

    /// Contract revision 37 (G24): a hand-off alerts once while the person is
    /// away, in fixed words, and opens the Bot's chat on its Mac.
    func testABotHandoffAlertsOnceWhileAwayAndOpensTheBotsChat() async throws {
        let center = FakeRunAlertCenter()
        let notifier = notifier(center)
        func handoff(_ waitID: String, kind: AidenBotHandoffKind = .action, onScreen: Bool = true) async {
            await notifier.notifyBotHandoff(
                waitID: waitID,
                kind: kind,
                instanceID: "mac-a",
                botID: "bot_fixture_01",
                botName: "Scout",
                isChatOnScreen: onScreen
            )
        }

        appState = .active
        await handoff("wait-active")
        XCTAssertTrue(center.posted.isEmpty, "the open app already shows the card")

        appState = .background
        await handoff("wait-1")
        await handoff("wait-1")
        await handoff("wait-2", kind: .signIn)
        XCTAssertEqual(center.posted.count, 2, "each wait alerts once")
        XCTAssertEqual(center.posted.map(\.content.title), ["Scout", "Scout"])
        XCTAssertEqual(center.posted.map(\.content.body), ["Handed you a step", "Needs you to sign in"])
        let content = try XCTUnwrap(center.posted.first?.content)
        XCTAssertEqual(content.interruptionLevel, .timeSensitive)
        let url = try XCTUnwrap(AidenRunAlertNotifier.deepLink(from: content.userInfo))
        let request = try XCTUnwrap(AidenDeepLink.request(from: url))
        XCTAssertEqual(request.destination, .botChat("bot_fixture_01"))
        XCTAssertEqual(request.instanceId, "mac-a")
    }

    func testCompletionAndFailureAlertsNameTheChatWithoutTimeSensitivity() async throws {
        let center = FakeRunAlertCenter()
        let notifier = notifier(center)
        await notify(notifier, .completed, id: "stream-1")
        await notify(notifier, .completed, id: "stream-1")
        await notify(notifier, .failed, id: "stream-2")

        XCTAssertEqual(center.posted.map(\.content.body), ["Response complete", "Response failed"])
        for request in center.posted {
            XCTAssertEqual(request.content.title, "Ship the release")
            XCTAssertEqual(request.content.interruptionLevel, .active)
            XCTAssertNotNil(AidenRunAlertNotifier.deepLink(from: request.content.userInfo))
        }
    }

    func testNotificationPreferencesSilenceTurnedOffAlertsAndHideMessageText() async throws {
        var prefs = AidenNotificationPreferences()
        prefs.responseReady = false
        prefs.botNeedsMe = false
        prefs.showMessageText = false
        prefs.save(to: defaults)
        let center = FakeRunAlertCenter()
        let notifier = notifier(center)

        await notify(notifier, .completed, id: "stream-1")
        await notifier.notifyBotHandoff(
            waitID: "wait-1",
            kind: .action,
            instanceID: "mac-a",
            botID: "bot_fixture_01",
            botName: "Scout",
            isChatOnScreen: false
        )
        XCTAssertTrue(center.posted.isEmpty, "turned-off alerts stay silent")

        await notifier.notify(
            .needsApproval,
            id: "approval-1",
            instanceID: "mac-a",
            chatID: "chat-1",
            chatTitle: "Ship the release",
            isChatOnScreen: false,
            detail: .approval(target: .init(approvalID: "approval-1", runID: nil), summary: "Run npm publish", canAllow: true)
        )
        let content = try XCTUnwrap(center.posted.first?.content)
        XCTAssertEqual(content.body, "Needs your approval", "message text stays in the app when it is off")
        XCTAssertEqual(content.categoryIdentifier, AidenRunAlertCategory.approval, "actions still work")
    }

    func testPermissionIsRequestedOnceAfterTheFirstCompletedRunWhileInApp() async {
        let center = FakeRunAlertCenter(status: .notDetermined, grantsAuthorization: false)
        let notifier = notifier(center)

        appState = .active
        await notify(notifier, .needsApproval, id: "a-1")
        await notify(notifier, .failed, id: "stream-0")
        appState = .background
        await notify(notifier, .completed, id: "stream-1")
        XCTAssertEqual(center.authorizationRequests, 0, "never for prompts, failures, or while away")
        XCTAssertTrue(center.posted.isEmpty, "nothing posts without authorization")

        appState = .active
        await notify(notifier, .completed, id: "stream-2")
        XCTAssertEqual(center.authorizationRequests, 1)

        // Declined once: a later completion never asks again, even if iOS
        // still reports the permission as undetermined.
        center.status = .notDetermined
        await notify(notifier, .completed, id: "stream-3")
        XCTAssertEqual(center.authorizationRequests, 1)
        XCTAssertTrue(center.posted.isEmpty)
    }

    func testGrantedPermissionLetsLaterAwayAlertsPost() async {
        let center = FakeRunAlertCenter(status: .notDetermined, grantsAuthorization: true)
        let notifier = notifier(center)
        appState = .active
        await notify(notifier, .completed, id: "stream-1")
        XCTAssertEqual(center.authorizationRequests, 1)
        XCTAssertTrue(center.posted.isEmpty, "the in-app completion itself stays silent")

        appState = .background
        await notify(notifier, .needsApproval, id: "a-1")
        XCTAssertEqual(center.posted.count, 1)
    }

    func testReturningToTheAppDuringTheAuthorizationLookupKeepsTheAlertQuiet() async {
        let center = FakeRunAlertCenter()
        center.duringStatusLookup = { [unowned self] in self.appState = .active }
        appState = .background
        await notify(notifier(center), .needsAnswer, id: "q-returning")
        XCTAssertTrue(center.posted.isEmpty, "the user is back in the app before the alert could post")

        // The prompt was not consumed: leaving again still alerts once.
        center.duringStatusLookup = nil
        appState = .background
        await notify(notifier(center), .needsAnswer, id: "q-returning")
        XCTAssertEqual(center.posted.count, 1)
    }

    func testLeavingTheAppDuringTheAuthorizationLookupNeverPromptsForPermission() async {
        let center = FakeRunAlertCenter(status: .notDetermined, grantsAuthorization: true)
        center.duringStatusLookup = { [unowned self] in self.appState = .background }
        appState = .active
        await notify(notifier(center), .completed, id: "stream-leaving")
        XCTAssertEqual(center.authorizationRequests, 0, "the system prompt needs the user in the app")

        // The one-time request is still available for a later in-app completion.
        center.duringStatusLookup = nil
        appState = .active
        await notify(notifier(center), .completed, id: "stream-in-app")
        XCTAssertEqual(center.authorizationRequests, 1)
    }

    func testRunAlertsArrivingInTheActiveAppPresentNothingWhileScheduledRunsStillShow() {
        let run = "\(AidenRunAlertNotifier.identifierPrefix)completed.mac-a.stream-1"
        XCTAssertEqual(
            AidenNotificationPresentationDelegate.presentationOptions(identifier: run, appState: .active),
            []
        )
        XCTAssertEqual(
            AidenNotificationPresentationDelegate.presentationOptions(identifier: run, appState: .inactive),
            [.banner, .list],
            "an overlay over another chat still surfaces the alert"
        )
        XCTAssertEqual(
            AidenNotificationPresentationDelegate.presentationOptions(identifier: "aiden.schedule.run-1", appState: .active),
            [.banner, .sound, .list]
        )
    }

    func testDisabledNotifierNeverAsksOrPosts() async {
        let center = FakeRunAlertCenter(status: .notDetermined)
        let notifier = AidenRunAlertNotifier(isEnabled: false, defaults: defaults, center: center, appState: { .active })
        await notifier.notify(.completed, id: "s", instanceID: "mac-a", chatID: "chat-1", chatTitle: "Chat", isChatOnScreen: false)
        XCTAssertEqual(center.authorizationRequests, 0)
        XCTAssertTrue(center.posted.isEmpty)
    }

    func testTappedAlertOnlyOpensValidAidenLinks() {
        XCTAssertNil(AidenRunAlertNotifier.deepLink(from: [:]))
        XCTAssertNil(AidenRunAlertNotifier.deepLink(from: ["aidenURL": "https://example.com/chat"]))
        XCTAssertNil(AidenRunAlertNotifier.deepLink(from: ["aidenURL": 42]))
        let link = AidenDeepLink.chatURL(instanceId: "mac-a", chatId: "chat-1")?.absoluteString
        XCTAssertNotNil(AidenRunAlertNotifier.deepLink(from: ["aidenURL": link as Any]))
    }
}

final class AidenChatReadAdmissionTests: XCTestCase {
    func testLateDetailUpdatesCannotRestoreAnOldSidebarSelection() {
        XCTAssertTrue(AidenChatReadAdmission.acceptsSelectedChatUpdate(
            chatID: "chat-a",
            selectedChatID: "chat-a"
        ))
        XCTAssertFalse(AidenChatReadAdmission.acceptsSelectedChatUpdate(
            chatID: "chat-a",
            selectedChatID: nil
        ), "a late callback after navigation must not restore the popped chat")
        XCTAssertFalse(AidenChatReadAdmission.acceptsSelectedChatUpdate(
            chatID: "chat-a",
            selectedChatID: "chat-b"
        ), "an old detail callback must not replace the newly selected chat")
    }

    func testReadAdmissionRequiresBothVisibleChatAndActiveScene() {
        XCTAssertTrue(AidenChatReadAdmission.shouldReportRead(
            isChatVisible: true,
            sceneIsActive: true
        ))
        XCTAssertFalse(AidenChatReadAdmission.shouldReportRead(
            isChatVisible: true,
            sceneIsActive: false
        ), "background reconciliation must wait until the selected chat resumes")
        XCTAssertFalse(AidenChatReadAdmission.shouldReportRead(
            isChatVisible: false,
            sceneIsActive: true
        ))
    }

}

private final class AidenStreamRecoveryFixture: @unchecked Sendable {
    private let lock = NSLock()
    private let chat: AidenChat
    private let finalChat: AidenChat?
    private var reads = 0
    private var permitsReconciliation = false
    private var permitsTerminal = true
    var allowTerminal: Bool {
        get { lock.withLock { permitsTerminal } }
        set { lock.withLock { permitsTerminal = newValue } }
    }
    var allowReconciliation: Bool {
        get { lock.withLock { permitsReconciliation } }
        set { lock.withLock { permitsReconciliation = newValue } }
    }
    private var cursors: [Int] = []
    private var cancellations = 0
    var cancelReads: Int { lock.withLock { cancellations } }
    var chatReads: Int { lock.withLock { reads } }
    var eventCursors: [Int] { lock.withLock { cursors } }
    init(chat: AidenChat, finalChat: AidenChat? = nil) { self.chat = chat; self.finalChat = finalChat }

    func response(_ request: URLRequest) -> (Int, String, Data)? {
        lock.withLock {
            let path = request.url!.path
            let error = Data(#"{"error":{"code":"internal_error","message":"Offline transcript","requestId":"r","retryable":true}}"#.utf8)
            if path.hasSuffix("/models") {
                return (200, "application/json", Data(#"{"providers":[{"id":"openai","label":"OpenAI","models":[{"id":"gpt-5.6","label":"GPT"}]}],"defaults":{"providerId":"openai","modelId":"gpt-5.6"}}"#.utf8))
            }
            if path.hasSuffix("/chats/" + chat.id) {
                reads += 1
                if reads > 1, !permitsReconciliation { return (503, "application/json", error) }
                let encoder = JSONEncoder()
                encoder.dateEncodingStrategy = .iso8601
                return (200, "application/json", try! encoder.encode(reads > 1 ? (finalChat ?? chat) : chat))
            }
            if path.hasSuffix("/streams/stream-recovery/cancel") {
                cancellations += 1
                return (202, "application/json", Data("""
                {"streamId":"stream-recovery","chatId":"\(chat.id)","turnId":"turn-recovery","state":"cancelled","lastSequence":2,"updatedAt":"2026-09-22T00:00:00Z"}
                """.utf8))
            }
            if path.hasSuffix("/streams/stream-recovery") {
                return (200, "application/json", Data("""
                {"streamId":"stream-recovery","chatId":"\(chat.id)","turnId":"turn-recovery","state":"running","lastSequence":1,"updatedAt":"2026-09-22T00:00:00Z"}
                """.utf8))
            }
            if path.hasSuffix("/streams/stream-recovery/events") {
                let after = URLComponents(url: request.url!, resolvingAgainstBaseURL: false)?.queryItems?.first { $0.name == "after" }?.value
                cursors.append(Int(after ?? "0") ?? -1)
                if cursors.count > 1, !permitsTerminal { return (200, "text/event-stream", Data()) }
                let body = cursors.count == 1
                    ? event(1, "text_delta", #"{"text":"prefix "}"#)
                    : event(2, "text_delta", #"{"text":"suffix"}"#) + event(3, "done", #"{"messageId":"reply"}"#, terminal: true) + event(4, "text_delta", #"{"text":"LATE"}"#)
                return (200, "text/event-stream", Data(body.utf8))
            }
            if path.hasSuffix("/turns") { return (503, "application/json", error) }
            return nil
        }
    }

    private func event(_ sequence: Int, _ type: String, _ payload: String, terminal: Bool = false) -> String {
        "id: \(sequence)\nevent: \(type)\ndata: {\"protocolVersion\":1,\"streamId\":\"stream-recovery\",\"sequence\":\(sequence),\"timestamp\":\"2026-09-22T00:00:00Z\",\"type\":\"\(type)\",\"terminal\":\(terminal),\"payload\":\(payload)}\n\n"
    }
}

/// A Mac that offers New worktree (revision 53) for the empty chat in
/// workspace-1, and answers the worktree request as the test chooses.
private final class AidenNewWorktreeMacFixture: @unchecked Sendable {
    enum Setup: Sendable { case moves, refuses, neverAnswers }
    static let worktreeWorkspaceId = "workspace-worktree"
    static let refusal = "Aiden couldn't fetch main from origin."
    private let lock = NSLock()
    private var setupMode: Setup = .moves
    private var moved = false
    private var sent = false
    private var keys: [String?] = []
    var setup: Setup {
        get { lock.withLock { setupMode } }
        set { lock.withLock { setupMode = newValue } }
    }
    var worktreeKeys: [String?] { lock.withLock { keys } }
    /// Another device moves the still-empty chat into the worktree workspace.
    func moveElsewhere() { lock.withLock { moved = true } }

    func response(_ request: URLRequest) -> (Int, String, Data)? {
        switch request.url!.path {
        case "/api/aiden/v1/server":
            let grants = #"["server:read","workspace:read","chat:read","chat:write","git:write","chat:new-worktree"]"#
            return (200, "application/json", Data("""
            {"protocolVersion":1,"instanceId":"instance-progress-lifecycle","name":"Progress Lifecycle Mac","appVersion":"1.0","capabilities":\(grants),"serverCapabilities":\(grants),"features":[],"connectionMode":"lan","serverTime":"2026-10-31T09:00:00Z"}
            """.utf8))
        case "/api/aiden/v1/workspaces":
            let workspaces = [Self.workspace(id: "workspace-1", worktree: false), Self.workspace(id: Self.worktreeWorkspaceId, worktree: true)]
                .joined(separator: ",")
            return (200, "application/json", Data(#"{"workspaces":[\#(workspaces)]}"#.utf8))
        case "/api/aiden/v1/models":
            return (200, "application/json", Data(#"{"providers":[{"id":"openai","label":"OpenAI","models":[{"id":"gpt-5.6","label":"GPT"}]}],"defaults":{"providerId":"openai","modelId":"gpt-5.6"}}"#.utf8))
        case "/api/aiden/v1/chats/chat-progress-lifecycle":
            let state = lock.withLock { (moved, sent) }
            return (200, "application/json", Data(Self.chat(moved: state.0, sent: state.1).utf8))
        case "/api/aiden/v1/chats/chat-progress-lifecycle/worktree":
            let mode = lock.withLock { () -> Setup in
                keys.append(request.value(forHTTPHeaderField: "Idempotency-Key"))
                if setupMode == .moves { moved = true }
                return setupMode
            }
            if mode == .refuses {
                return (409, "application/json", Data("""
                {"error":{"code":"git_capability_denied","message":"\(Self.refusal)","requestId":"worktree-1","retryable":false}}
                """.utf8))
            }
            // A request the test holds is never delivered.
            return (200, "application/json", Data(#"{"chat":\#(Self.chat(moved: true, sent: false)),"branch":"aiden/fix-the-header"}"#.utf8))
        case "/api/aiden/v1/chats/chat-progress-lifecycle/turns":
            lock.withLock { sent = true }
            return (202, "application/json", Data(#"{"turnId":"turn-worktree","streamId":"stream-worktree","status":"queued","message":\#(Self.question)}"#.utf8))
        case "/api/aiden/v1/streams/stream-worktree":
            return (200, "application/json", Data(#"{"streamId":"stream-worktree","chatId":"chat-progress-lifecycle","turnId":"turn-worktree","state":"done","lastSequence":1,"updatedAt":"2026-10-31T09:00:00Z"}"#.utf8))
        case "/api/aiden/v1/streams/stream-worktree/events":
            return (200, "text/event-stream", Data(
                "id: 1\nevent: done\ndata: {\"protocolVersion\":1,\"streamId\":\"stream-worktree\",\"sequence\":1,\"timestamp\":\"2026-10-31T09:00:00Z\",\"type\":\"done\",\"terminal\":true,\"payload\":{\"messageId\":\"accepted-message\"}}\n\n".utf8
            ))
        default:
            return nil
        }
    }

    private static let question = #"{"id":"accepted-message","role":"user","text":"Fix the header","createdAt":"2026-10-31T09:00:00Z"}"#

    private static func chat(moved: Bool, sent: Bool) -> String {
        let workspaceId = moved ? worktreeWorkspaceId : "workspace-1"
        let messages = sent ? question : ""
        let revision = moved ? "revision-2" : "revision-1"
        return """
        {"id":"chat-progress-lifecycle","workspaceId":"\(workspaceId)","title":"Progress lifecycle","messages":[\(messages)],"createdAt":"2026-09-14T12:00:00Z","updatedAt":"2026-09-14T12:00:01Z","revision":"\(revision)"}
        """
    }

    private static func workspace(id: String, worktree: Bool) -> String {
        let branch = worktree ? #""branchName":"aiden/fix-the-header","# : ""
        return """
        {"id":"\(id)","name":"Site","permission":"ask","hasFolder":true,"isManagedWorktree":\(worktree),\(branch)"createdAt":"2026-09-14T12:00:00Z","updatedAt":"2026-09-14T12:00:00Z","revision":"workspace-revision-1"}
        """
    }
}

/// A Mac whose chat's workspace folder is gone (revision 64). Sends are
/// refused with or without the offer to continue, and the fork route either
/// makes the new chat in another workspace or refuses with the Mac's sentence.
private final class AidenContinueInNewChatMacFixture: @unchecked Sendable {
    enum Refusal: Sendable { case offers, declines, plain }
    enum ForkReply: Sendable { case creates, refuses }
    struct ForkRequest {
        let body: [String: Any]
        let revision: String?
        let key: String?
    }
    static let refusal = "This chat's workspace folder is missing on your Mac. Put it back, then send again."
    static let forkRefusal = "That workspace's folder is missing too. Choose another workspace."
    private let lock = NSLock()
    private let refusalKind: Refusal
    private var reply: ForkReply = .creates
    private var forks: [ForkRequest] = []

    init(refusal: Refusal) { refusalKind = refusal }

    var forkReply: ForkReply {
        get { lock.withLock { reply } }
        set { lock.withLock { reply = newValue } }
    }
    var forkRequests: [ForkRequest] { lock.withLock { forks } }

    func response(_ request: URLRequest) -> (Int, String, Data)? {
        switch request.url!.path {
        case "/api/aiden/v1/server":
            let grants = #"["server:read","workspace:read","chat:read","chat:write","chat:continue-in-new-chat"]"#
            return (200, "application/json", Data("""
            {"protocolVersion":1,"instanceId":"instance-progress-lifecycle","name":"Progress Lifecycle Mac","appVersion":"1.0","capabilities":\(grants),"serverCapabilities":\(grants),"features":[],"connectionMode":"lan","serverTime":"2026-11-11T09:00:00Z"}
            """.utf8))
        case "/api/aiden/v1/workspaces":
            let workspaces = [
                Self.workspace(id: "workspace-1", name: "Site", hidden: false),
                Self.workspace(id: "workspace-2", name: "Docs", hidden: false),
                Self.workspace(id: "workspace-home", name: "Chats", hidden: true),
            ].joined(separator: ",")
            return (200, "application/json", Data(#"{"workspaces":[\#(workspaces)]}"#.utf8))
        case "/api/aiden/v1/models":
            return (200, "application/json", Data(#"{"providers":[{"id":"openai","label":"OpenAI","models":[{"id":"gpt-5.6","label":"GPT"}]}],"defaults":{"providerId":"openai","modelId":"gpt-5.6"}}"#.utf8))
        case "/api/aiden/v1/chats/chat-progress-lifecycle":
            return (200, "application/json", Data(Self.chat(id: "chat-progress-lifecycle", workspaceId: "workspace-1", forked: false).utf8))
        case "/api/aiden/v1/chats/chat-progress-lifecycle/turns" where request.httpMethod == "POST":
            let details: String
            switch refusalKind {
            case .offers: details = #","details":{"reason":"folder_missing","canContinueInNewChat":true}"#
            case .declines: details = #","details":{"reason":"folder_missing","canContinueInNewChat":false}"#
            case .plain: details = ""
            }
            return (409, "application/json", Data("""
            {"error":{"code":"workspace_unavailable","message":"\(Self.refusal)","requestId":"continue-refused","retryable":false\(details)}}
            """.utf8))
        case "/api/aiden/v1/chats/chat-progress-lifecycle/fork" where request.httpMethod == "POST":
            let body = request.httpBody ?? request.httpBodyStream.map(Self.readStream) ?? Data()
            let fields = (try? JSONSerialization.jsonObject(with: body)) as? [String: Any] ?? [:]
            let reply = lock.withLock { () -> ForkReply in
                forks.append(ForkRequest(
                    body: fields,
                    revision: request.value(forHTTPHeaderField: "If-Match"),
                    key: request.value(forHTTPHeaderField: "Idempotency-Key")
                ))
                return self.reply
            }
            if reply == .refuses {
                return (409, "application/json", Data("""
                {"error":{"code":"workspace_unavailable","message":"\(Self.forkRefusal)","requestId":"continue-fork-refused","retryable":false}}
                """.utf8))
            }
            return (201, "application/json", Data(#"{"chat":\#(Self.chat(id: "chat-continued", workspaceId: "workspace-2", forked: true))}"#.utf8))
        default:
            return nil
        }
    }

    private static func chat(id: String, workspaceId: String, forked: Bool) -> String {
        let lineage = forked
            ? #","forkedFrom":{"chatId":"chat-progress-lifecycle","messageId":"message-answer","position":"after","at":"2026-11-11T09:00:00Z"}"#
            : ""
        return """
        {"id":"\(id)","workspaceId":"\(workspaceId)","title":"Progress lifecycle","messages":[{"id":"message-question","role":"user","text":"Tidy the parser.","createdAt":"2026-09-14T12:00:00Z"},{"id":"message-answer","role":"assistant","text":"Done.","createdAt":"2026-09-14T12:00:01Z"}],"createdAt":"2026-09-14T12:00:00Z","updatedAt":"2026-09-14T12:00:01Z","revision":"revision-1"\(lineage)}
        """
    }

    private static func workspace(id: String, name: String, hidden: Bool) -> String {
        """
        {"id":"\(id)","name":"\(name)","permission":"ask","hasFolder":\(!hidden),"isManagedWorktree":false,"noWorkspace":\(hidden),"createdAt":"2026-09-14T12:00:00Z","updatedAt":"2026-09-14T12:00:00Z","revision":"workspace-revision-1"}
        """
    }

    private static func readStream(_ stream: InputStream) -> Data {
        stream.open()
        defer { stream.close() }
        var data = Data()
        var buffer = [UInt8](repeating: 0, count: 4_096)
        while stream.hasBytesAvailable {
            let count = stream.read(&buffer, maxLength: buffer.count)
            if count <= 0 { break }
            data.append(buffer, count: count)
        }
        return data
    }
}

/// A Mac whose chat has a run started elsewhere: the phone attaches mid-run,
/// the run ends on the reconnect, and transcript reads then fail until allowed.
/// A Mac run that is live when the chat opens; its event response stays open,
/// so the test pushes each later frame with `pushEvent`.
private final class AidenLiveForeignRunFixture: @unchecked Sendable {
    /// Events the Mac has retained for the run when the phone attaches.
    private let replay: String

    init(replay: String = AidenLiveForeignRunFixture.frame(2, "text_delta", #"{"text":"Hello wor"}"#)) {
        self.replay = replay
    }

    func response(_ request: URLRequest) -> (Int, String, Data)? {
        switch request.url!.path {
        case "/api/aiden/v1/server":
            let grants = #"["server:read","workspace:read","chat:read","chat:write","tasks:read","agents:read","approval:respond","runs:observe","runs:control"]"#
            return (200, "application/json", Data("""
            {"protocolVersion":1,"instanceId":"instance-progress-lifecycle","name":"Progress Lifecycle Mac","appVersion":"1.0","capabilities":\(grants),"serverCapabilities":\(grants),"features":["phone-run-control-v1"],"connectionMode":"lan","serverTime":"2026-10-05T10:00:00Z"}
            """.utf8))
        case "/api/aiden/v1/chats/chat-progress-lifecycle":
            return (200, "application/json", Data(#"{"id":"chat-progress-lifecycle","workspaceId":"workspace-1","title":"Progress lifecycle","messages":[],"createdAt":"2026-09-14T12:00:00Z","updatedAt":"2026-09-14T12:00:01Z","revision":"revision-1"}"#.utf8))
        case "/api/aiden/v1/chats/chat-progress-lifecycle/runs/current/events":
            return (AidenChatProgressLifecycleURLProtocol.openEventStreamStatus, "", Data((
                Self.frame(1, "run.started", #"{"runId":"run-mac","chatId":"chat-progress-lifecycle","origin":"renderer"}"#)
                    + replay
            ).utf8))
        default:
            return nil
        }
    }

    static func frame(_ sequence: Int, _ type: String, _ payload: String) -> String {
        "id: \(sequence)\nevent: \(type)\ndata: {\"protocolVersion\":1,\"streamId\":\"run-mac\",\"sequence\":\(sequence),\"timestamp\":\"2026-10-05T10:00:00Z\",\"type\":\"\(type)\",\"terminal\":false,\"payload\":\(payload)}\n\n"
    }
}

private final class AidenForeignRunRecoveryFixture: @unchecked Sendable {
    private let lock = NSLock()
    private var ended = false
    private var reads = true
    private var failures = 0
    var allowReads: Bool {
        get { lock.withLock { reads } }
        set { lock.withLock { reads = newValue } }
    }
    var failedReads: Int { lock.withLock { failures } }

    func response(_ request: URLRequest) -> (Int, String, Data)? {
        lock.withLock {
            let path = request.url!.path
            switch path {
            case "/api/aiden/v1/server":
                let grants = #"["server:read","workspace:read","chat:read","chat:write","tasks:read","agents:read","approval:respond","runs:observe","runs:control"]"#
                return (200, "application/json", Data("""
                {"protocolVersion":1,"instanceId":"instance-progress-lifecycle","name":"Progress Lifecycle Mac","appVersion":"1.0","capabilities":\(grants),"serverCapabilities":\(grants),"features":["phone-run-control-v1"],"connectionMode":"lan","serverTime":"2026-10-05T10:00:00Z"}
                """.utf8))
            case "/api/aiden/v1/chats/chat-progress-lifecycle":
                guard reads else {
                    failures += 1
                    return (503, "application/json", Data(#"{"error":{"code":"internal_error","message":"Offline transcript","requestId":"r","retryable":true}}"#.utf8))
                }
                // The answer is in the transcript only once the run has ended.
                let messages = ended
                    ? #"[{"id":"reply-mac","role":"assistant","text":"Visible answer","createdAt":"2026-10-05T10:00:03Z"}]"#
                    : "[]"
                return (200, "application/json", Data("""
                {"id":"chat-progress-lifecycle","workspaceId":"workspace-1","title":"Progress lifecycle","messages":\(messages),"createdAt":"2026-09-14T12:00:00Z","updatedAt":"2026-09-14T12:00:01Z","revision":"revision-\(ended ? 2 : 1)"}
                """.utf8))
            case "/api/aiden/v1/chats/chat-progress-lifecycle/runs/current/events":
                return (200, "text/event-stream", Data((
                    event(1, "run.started", #"{"runId":"run-mac","chatId":"chat-progress-lifecycle","origin":"renderer"}"#)
                        + event(2, "text_delta", #"{"text":"Visible answer"}"#)
                ).utf8))
            case "/api/aiden/v1/runs/run-mac/events":
                ended = true
                reads = false
                return (200, "text/event-stream", Data((
                    event(3, "done", #"{"messageId":"reply-mac"}"#, terminal: true)
                        + event(3, "run.ended", #"{"runId":"run-mac","chatId":"chat-progress-lifecycle","state":"done"}"#, terminal: true)
                ).utf8))
            default:
                return nil
            }
        }
    }

    private func event(_ sequence: Int, _ type: String, _ payload: String, terminal: Bool = false) -> String {
        "id: \(sequence)\nevent: \(type)\ndata: {\"protocolVersion\":1,\"streamId\":\"run-mac\",\"sequence\":\(sequence),\"timestamp\":\"2026-10-05T10:00:00Z\",\"type\":\"\(type)\",\"terminal\":\(terminal),\"payload\":\(payload)}\n\n"
    }
}

/// A run started on the Mac (`run-approval`) that waits for an approval.
private final class AidenForeignRunApprovalFixture: @unchecked Sendable {
    private let grantsRunControl: Bool

    init(grantsRunControl: Bool) {
        self.grantsRunControl = grantsRunControl
    }

    func response(_ request: URLRequest) -> (Int, String, Data)? {
        switch request.url!.path {
        case "/api/aiden/v1/server":
            let control = grantsRunControl ? #","runs:control""# : ""
            let grants = #"["server:read","workspace:read","chat:read","chat:write","tasks:read","agents:read","approval:respond","runs:observe"\#(control)]"#
            return (200, "application/json", Data("""
            {"protocolVersion":1,"instanceId":"instance-progress-lifecycle","name":"Progress Lifecycle Mac","appVersion":"1.0","capabilities":\(grants),"serverCapabilities":\(grants),"features":["phone-run-control-v1"],"connectionMode":"lan","serverTime":"2026-10-05T10:00:00Z"}
            """.utf8))
        case "/api/aiden/v1/chats/chat-progress-lifecycle":
            return (200, "application/json", Data("""
            {"id":"chat-progress-lifecycle","workspaceId":"workspace-1","title":"Progress lifecycle","messages":[],"createdAt":"2026-09-14T12:00:00Z","updatedAt":"2026-09-14T12:00:01Z","revision":"revision-1"}
            """.utf8))
        case "/api/aiden/v1/chats/chat-progress-lifecycle/runs/current/events",
             "/api/aiden/v1/runs/run-approval/events":
            return (200, "text/event-stream", Data((
                event(1, "run.started", #"{"runId":"run-approval","chatId":"chat-progress-lifecycle","origin":"renderer"}"#)
                    + event(2, "approval_required", #"{"approvalId":"ap-mac","summary":"Run the tests?","toolName":"bash","canAllow":false}"#)
            ).utf8))
        default:
            return nil
        }
    }

    private func event(_ sequence: Int, _ type: String, _ payload: String) -> String {
        "id: \(sequence)\nevent: \(type)\ndata: {\"protocolVersion\":1,\"streamId\":\"run-approval\",\"sequence\":\(sequence),\"timestamp\":\"2026-10-05T10:00:00Z\",\"type\":\"\(type)\",\"terminal\":false,\"payload\":\(payload)}\n\n"
    }
}

/// Stream `stream-network`: the first events read delivers sequence 1 and
/// ends without a terminal frame; the next one finishes the turn.
private final class AidenNetworkWaitFixture: @unchecked Sendable {
    private let lock = NSLock()
    private let chat: AidenChat
    private let finalChat: AidenChat
    private var chatReads = 0
    private var statuses = 0
    private var cursors: [Int] = []
    private var statusesBeforeEvents: Int?
    var statusReads: Int { lock.withLock { statuses } }
    /// Status reads made before the first events request (the restoration probe).
    var statusReadsBeforeFirstEvents: Int? { lock.withLock { statusesBeforeEvents } }
    var eventCursors: [Int] { lock.withLock { cursors } }
    init(chat: AidenChat, finalChat: AidenChat) { self.chat = chat; self.finalChat = finalChat }

    func response(_ request: URLRequest) -> (Int, String, Data)? {
        lock.withLock {
            let path = request.url!.path
            if path.hasSuffix("/models") {
                return (200, "application/json", Data(#"{"providers":[{"id":"openai","label":"OpenAI","models":[{"id":"gpt-5.6","label":"GPT"}]}],"defaults":{"providerId":"openai","modelId":"gpt-5.6"}}"#.utf8))
            }
            if path.hasSuffix("/chats/" + chat.id) {
                chatReads += 1
                let encoder = JSONEncoder()
                encoder.dateEncodingStrategy = .iso8601
                return (200, "application/json", try! encoder.encode(chatReads > 1 ? finalChat : chat))
            }
            if path.hasSuffix("/streams/stream-network") {
                statuses += 1
                return (200, "application/json", Data("""
                {"streamId":"stream-network","chatId":"\(chat.id)","turnId":"turn-network","state":"running","lastSequence":1,"updatedAt":"2026-10-04T00:00:00Z"}
                """.utf8))
            }
            if path.hasSuffix("/streams/stream-network/events") {
                let after = URLComponents(url: request.url!, resolvingAgainstBaseURL: false)?.queryItems?.first { $0.name == "after" }?.value
                cursors.append(Int(after ?? "0") ?? -1)
                if statusesBeforeEvents == nil { statusesBeforeEvents = statuses }
                switch cursors.count {
                case 1:
                    return (200, "text/event-stream", Data(event(1, "text_delta", #"{"text":"prefix "}"#).utf8))
                default:
                    let body = event(2, "text_delta", #"{"text":"suffix"}"#) + event(3, "done", #"{"messageId":"final-reply"}"#, terminal: true)
                    return (200, "text/event-stream", Data(body.utf8))
                }
            }
            return nil
        }
    }

    private func event(_ sequence: Int, _ type: String, _ payload: String, terminal: Bool = false) -> String {
        "id: \(sequence)\nevent: \(type)\ndata: {\"protocolVersion\":1,\"streamId\":\"stream-network\",\"sequence\":\(sequence),\"timestamp\":\"2026-10-04T00:00:00Z\",\"type\":\"\(type)\",\"terminal\":\(terminal),\"payload\":\(payload)}\n\n"
    }
}

private final class AidenHeldChatCacheFileManager: FileManager, @unchecked Sendable {
    private let lock = NSLock()
    private let release = DispatchSemaphore(value: 0)
    private var onWrite: (@Sendable () -> Void)?
    private var timedOut = false
    var didTimeOut: Bool { lock.withLock { timedOut } }
    func holdNextChatWrite(_ callback: @escaping @Sendable () -> Void) { lock.withLock { onWrite = callback } }
    func releaseWrite() { release.signal() }
    override func createDirectory(at url: URL, withIntermediateDirectories createIntermediates: Bool, attributes: [FileAttributeKey: Any]? = nil) throws {
        let callback = lock.withLock { () -> (@Sendable () -> Void)? in
            guard url.lastPathComponent == "chats" else { return nil }
            let result = onWrite
            onWrite = nil
            return result
        }
        if let callback {
            callback()
            if release.wait(timeout: .now() + 10) == .timedOut { lock.withLock { timedOut = true } }
        }
        try super.createDirectory(at: url, withIntermediateDirectories: createIntermediates, attributes: attributes)
    }
}

private actor AidenChatWriteTestGate {
    private var armed = false
    private var continuation: CheckedContinuation<Void, Never>?
    private var holdWaiters: [CheckedContinuation<Bool, Never>] = []
    var isHolding: Bool { continuation != nil }
    func arm() { armed = true }
    func waitIfArmed() async {
        guard armed else { return }
        armed = false
        await withCheckedContinuation { continuation = $0; resumeHoldWaiters(true) }
    }
    /// Resolves true once a caller parks on the gate, or false if
    /// `stopWaitingForHold` runs first.
    func untilHolding() async -> Bool {
        if continuation != nil { return true }
        return await withCheckedContinuation { holdWaiters.append($0) }
    }
    func stopWaitingForHold() { resumeHoldWaiters(false) }
    /// Releases a parked caller. A release that arrives before the caller
    /// parks disarms the gate instead, so the late caller passes straight
    /// through rather than suspending forever.
    func release() {
        armed = false
        continuation?.resume()
        continuation = nil
    }
    private func resumeHoldWaiters(_ holding: Bool) {
        let waiters = holdWaiters
        holdWaiters = []
        for waiter in waiters { waiter.resume(returning: holding) }
    }
}

private final class AidenFailedRemovalFileManager: FileManager, @unchecked Sendable {
    override func removeItem(at URL: URL) throws { throw CocoaError(.fileWriteNoPermission) }
}

@MainActor
private final class AidenSnapshotRefreshLog {
    var delays: [Duration] = []
}

private final class AidenRenameRequestLog: @unchecked Sendable {
    private let lock = NSLock()
    private var requests: [URLRequest] = []
    func record(_ request: URLRequest) { lock.lock(); defer { lock.unlock() }; requests.append(request) }
    func count(_ method: String) -> Int { lock.lock(); defer { lock.unlock() }; return requests.filter { $0.httpMethod == method }.count }
    func lastRevision() -> String? { lock.lock(); defer { lock.unlock() }; return requests.last { $0.httpMethod == "PATCH" }?.value(forHTTPHeaderField: "If-Match") }
}

extension AidenChatTests {
    private static let windowDate = ISO8601DateFormatter().date(from: "2026-09-27T12:00:00Z")!

    private func windowMessages(_ range: ClosedRange<Int>, prefix: String = "m") -> [AidenChatMessage] {
        range.map { index in
            AidenChatMessage(
                id: "\(prefix)\(index)",
                role: index.isMultiple(of: 2) ? .assistant : .user,
                text: "Message \(index)",
                createdAt: Self.windowDate
            )
        }
    }

    @MainActor
    private func windowedChatModel(
        fixture: AidenChatMessagesWindowHTTPFixture,
        cacheGate: AidenChatWriteTestGate? = nil
    ) async throws -> (AidenChatViewModel, URL) {
        let root = FileManager.default.temporaryDirectory.appending(path: "aiden-window-\(UUID())")
        let initial = AidenChat(
            id: "chat-progress-lifecycle", workspaceId: "workspace-1", title: "Windowed",
            providerId: nil, modelId: nil, messages: [],
            createdAt: Self.windowDate, updatedAt: Self.windowDate, revision: "window-r0"
        )
        let model = try await makeProgressLifecycleModel(
            mode: .denied,
            cache: AidenChatCache(root: root, beforeChatWrite: { await cacheGate?.waitIfArmed() }),
            initialChat: initial,
            responseOverride: { fixture.response($0) }
        )
        return (model, root)
    }

    func testMergingLatestWindowKeepsEarlierPagesOnlyWhenTheWindowOverlaps() {
        let onScreen = windowMessages(1...8)
        let refreshed = AidenChatMessagesWindow(
            chatId: "c", revision: "r2",
            messages: windowMessages(5...9),
            hasOlder: true
        )
        let merged = AidenTranscriptWindowing.mergingLatest(refreshed, into: onScreen, currentHasOlder: true)
        XCTAssertEqual(merged.messages.map(\.id), (1...9).map { "m\($0)" })
        XCTAssertTrue(merged.hasOlder, "pages above the loaded ones are still on the Mac")

        let disjoint = AidenChatMessagesWindow(
            chatId: "c", revision: "r3",
            messages: windowMessages(20...24),
            hasOlder: true
        )
        let replaced = AidenTranscriptWindowing.mergingLatest(disjoint, into: onScreen, currentHasOlder: false)
        XCTAssertEqual(replaced.messages.map(\.id), (20...24).map { "m\($0)" })
        XCTAssertTrue(replaced.hasOlder)

        let whole = AidenChatMessagesWindow(chatId: "c", revision: "r4", messages: windowMessages(1...3), hasOlder: false)
        let short = AidenTranscriptWindowing.mergingLatest(whole, into: onScreen, currentHasOlder: true)
        XCTAssertEqual(short.messages.map(\.id), ["m1", "m2", "m3"], "a complete window is the whole transcript")
        XCTAssertFalse(short.hasOlder)
    }

    func testPrependingEarlierPageSkipsDuplicatesAndPagesFromTheOldestServerMessage() {
        let onScreen = [AidenChatMessage(id: "local-pending", role: .user, text: "Draft", createdAt: Self.windowDate)]
            + windowMessages(4...6)
        XCTAssertEqual(AidenTranscriptWindowing.earlierCursor(in: onScreen), "m4")

        let page = AidenChatMessagesWindow(chatId: "c", revision: "r", messages: windowMessages(1...4), hasOlder: false)
        let combined = AidenTranscriptWindowing.prepending(page, to: windowMessages(4...6))
        XCTAssertEqual(combined.messages.map(\.id), (1...6).map { "m\($0)" })
        XCTAssertFalse(combined.hasOlder)
    }

    @MainActor
    func testOpeningAWindowedChatShowsTheLatestPageAndPagesBackToTheStart() async throws {
        let fixture = AidenChatMessagesWindowHTTPFixture(
            messages: windowMessages(1...120), revision: "window-r1", advertisesWindow: true
        )
        let (model, root) = try await windowedChatModel(fixture: fixture)
        defer {
            try? FileManager.default.removeItem(at: root)
            AidenChatProgressLifecycleURLProtocol.reset()
        }

        await model.load(observeProgress: false)
        XCTAssertEqual(model.chat.messages.map(\.id), (71...120).map { "m\($0)" })
        XCTAssertTrue(model.hasOlderMessages)
        XCTAssertEqual(model.chat.revision, "window-r1")
        XCTAssertEqual(model.chat.title, "Windowed")
        XCTAssertEqual(fixture.fullChatReads, 0, "a windowed Mac is never asked for the whole transcript")
        XCTAssertEqual(fixture.windowRequests.first, ["limit": "50"])

        await model.loadEarlierMessages()
        XCTAssertEqual(fixture.windowRequests.last, ["limit": "50", "before": "m71"])
        XCTAssertEqual(model.chat.messages.map(\.id), (21...120).map { "m\($0)" })
        XCTAssertTrue(model.hasOlderMessages)

        await model.loadEarlierMessages()
        XCTAssertEqual(model.chat.messages.map(\.id), (1...120).map { "m\($0)" })
        XCTAssertFalse(model.hasOlderMessages)
        XCTAssertFalse(model.isLoadingEarlierMessages)

        let requestsBefore = fixture.windowRequests.count
        await model.loadEarlierMessages()
        XCTAssertEqual(fixture.windowRequests.count, requestsBefore, "the start of the chat needs no further page")
    }

    @MainActor
    func testRefreshingAWindowedChatKeepsEarlierPagesAndAppendsNewMessages() async throws {
        let fixture = AidenChatMessagesWindowHTTPFixture(
            messages: windowMessages(1...120), revision: "window-r1", advertisesWindow: true
        )
        let (model, root) = try await windowedChatModel(fixture: fixture)
        defer {
            try? FileManager.default.removeItem(at: root)
            AidenChatProgressLifecycleURLProtocol.reset()
        }

        await model.load(observeProgress: false)
        await model.loadEarlierMessages()
        XCTAssertEqual(model.chat.messages.count, 100)

        fixture.replaceTranscript(windowMessages(1...121), revision: "window-r2")
        await model.load(observeProgress: false)
        XCTAssertEqual(model.chat.messages.map(\.id), (21...121).map { "m\($0)" })
        XCTAssertEqual(model.chat.revision, "window-r2")
        XCTAssertTrue(model.hasOlderMessages)
    }

    @MainActor
    func testRevisionConflictWhilePagingReloadsTheLatestWindow() async throws {
        let fixture = AidenChatMessagesWindowHTTPFixture(
            messages: windowMessages(1...120), revision: "window-r1", advertisesWindow: true
        )
        let (model, root) = try await windowedChatModel(fixture: fixture)
        defer {
            try? FileManager.default.removeItem(at: root)
            AidenChatProgressLifecycleURLProtocol.reset()
        }

        await model.load(observeProgress: false)
        await model.loadEarlierMessages()
        XCTAssertEqual(model.chat.messages.first?.id, "m21")

        // The Mac rewrote the chat (an edit or fork removed earlier turns).
        fixture.replaceTranscript(windowMessages(1...80, prefix: "n"), revision: "window-r9")
        await model.loadEarlierMessages()

        XCTAssertEqual(model.chat.messages.map(\.id), (31...80).map { "n\($0)" })
        XCTAssertEqual(model.chat.revision, "window-r9")
        XCTAssertTrue(model.hasOlderMessages)
        XCTAssertNil(model.presentedError, "a conflict recovers without an error")
        XCTAssertEqual(fixture.windowRequests.last, ["limit": "50"], "the reload starts from the newest message")

        await model.loadEarlierMessages()
        XCTAssertEqual(model.chat.messages.map(\.id), (1...80).map { "n\($0)" })
        XCTAssertFalse(model.hasOlderMessages)
    }

    private func snapshotReply(captured: Bool) -> [AidenChatMessage] {
        let snapshotID = "visual-snapshot_\(String(repeating: "a", count: 64))"
        return [
            AidenChatMessage(id: "m1", role: .user, text: "Draw it", createdAt: Date()),
            AidenChatMessage(
                id: "m2", role: .assistant, text: "Here it is.",
                attachments: captured
                    ? [AidenMessageAttachment(id: snapshotID, name: "Chart.png", mimeType: "image/png", kind: .image, size: 1_024)]
                    : nil,
                visuals: [AidenChatVisual(
                    id: "ui-1", kind: .ui, title: "Chart", fallbackText: "A chart.",
                    snapshotAttachmentId: captured ? snapshotID : nil
                )],
                createdAt: Date()
            ),
        ]
    }

    @MainActor
    func testOpenChatAdoptsASnapshotCapturedAfterTheReplySettled() async throws {
        let fixture = AidenChatMessagesWindowHTTPFixture(
            messages: snapshotReply(captured: false), revision: "snap-r1", advertisesWindow: true
        )
        let (model, root) = try await windowedChatModel(fixture: fixture)
        defer {
            try? FileManager.default.removeItem(at: root)
            AidenChatProgressLifecycleURLProtocol.reset()
        }
        let log = AidenSnapshotRefreshLog()
        model.visualSnapshotRefreshSleep = { delay in
            log.delays.append(delay)
            // The Mac stores the snapshot while the phone waits for its second retry.
            if log.delays.count == 2 {
                fixture.replaceTranscript(self.snapshotReply(captured: true), revision: "snap-r2")
            }
        }

        await model.load(observeProgress: false)
        XCTAssertNil(model.chat.messages.last?.visuals?.first?.snapshotAttachmentId)
        await model.visualSnapshotRefreshTask?.value

        XCTAssertEqual(log.delays, [.seconds(4), .seconds(6)], "stops as soon as the snapshot arrives")
        XCTAssertEqual(fixture.windowRequests.count, 3, "the opening read plus two follow-ups")
        XCTAssertEqual(model.chat.revision, "snap-r2")
        let reply = try XCTUnwrap(model.chat.messages.last)
        let visual = try XCTUnwrap(reply.visuals?.first)
        XCTAssertNotNil(AidenChatVisualPresentation.snapshotAttachment(for: visual, in: reply))
        XCTAssertNil(model.visualSnapshotRefreshTask)
    }

    @MainActor
    func testLateSnapshotRefetchGivesUpAfterThreeTriesAndStopsWhenTheChatCloses() async throws {
        let fixture = AidenChatMessagesWindowHTTPFixture(
            messages: snapshotReply(captured: false), revision: "snap-r1", advertisesWindow: true
        )
        let (model, root) = try await windowedChatModel(fixture: fixture)
        defer {
            try? FileManager.default.removeItem(at: root)
            AidenChatProgressLifecycleURLProtocol.reset()
        }
        let log = AidenSnapshotRefreshLog()
        model.visualSnapshotRefreshSleep = { log.delays.append($0) }

        // A capture that never lands: three follow-ups, then no more polling.
        await model.load(observeProgress: false)
        await model.visualSnapshotRefreshTask?.value
        XCTAssertEqual(log.delays, [.seconds(4), .seconds(6), .seconds(10)])
        XCTAssertEqual(fixture.windowRequests.count, 4)
        XCTAssertNil(model.visualSnapshotRefreshTask)

        // Leaving the chat while a follow-up waits cancels it before it fetches.
        log.delays = []
        model.visualSnapshotRefreshSleep = { [weak model] delay in
            log.delays.append(delay)
            model?.setChatForegrounded(false)
        }
        await model.load(observeProgress: false)
        let requestsAfterReopen = fixture.windowRequests.count
        await model.visualSnapshotRefreshTask?.value
        XCTAssertEqual(log.delays, [.seconds(4)])
        XCTAssertEqual(fixture.windowRequests.count, requestsAfterReopen, "no read after the chat closed")
        XCTAssertNil(model.visualSnapshotRefreshTask)

        // Coming back on screen (say, closing an image viewer) waits again,
        // and a snapshot that landed meanwhile ends it after one read.
        log.delays = []
        model.visualSnapshotRefreshSleep = { log.delays.append($0) }
        fixture.replaceTranscript(snapshotReply(captured: true), revision: "snap-r2")
        model.setChatForegrounded(true)
        await model.visualSnapshotRefreshTask?.value
        XCTAssertEqual(log.delays, [.seconds(4)])
        XCTAssertEqual(fixture.windowRequests.count, requestsAfterReopen + 1)
        XCTAssertNotNil(model.chat.messages.last?.visuals?.first?.snapshotAttachmentId)
    }

    func testWindowMetadataDecodesAsTheChatAndFailsClosedWhenPartial() throws {
        func page(_ extra: String) -> Data {
            Data(#"{"chatId":"chat-1","revision":"r1","messages":[],"hasOlder":false\#(extra)}"#.utf8)
        }
        let metadata = #","workspaceId":"workspace-1","title":"Renamed","providerId":"p","modelId":"m","createdAt":"2026-09-27T12:00:00Z","updatedAt":"2026-09-27T13:00:00Z""#
        let chat = try XCTUnwrap(
            try AidenRemoteJSONDecoder.decode(AidenChatMessagesWindow.self, from: page(metadata)).chat
        )
        XCTAssertEqual(chat.id, "chat-1")
        XCTAssertEqual(chat.title, "Renamed")
        XCTAssertEqual(chat.providerId, "p")
        XCTAssertEqual(chat.modelId, "m")
        XCTAssertEqual(chat.revision, "r1")
        XCTAssertFalse(chat.isTitlePending)
        XCTAssertNil(try AidenRemoteJSONDecoder.decode(AidenChatMessagesWindow.self, from: page("")).chat)

        // A fork's page carries its lineage, so a windowed refresh keeps the lineage row.
        let lineage = #","forkedFrom":{"chatId":"chat-source","messageId":"message-2","position":"after","at":"2026-09-27T11:00:00Z"}"#
        let forked = try XCTUnwrap(
            try AidenRemoteJSONDecoder.decode(AidenChatMessagesWindow.self, from: page(metadata + lineage)).chat
        )
        XCTAssertEqual(forked.forkedFrom?.chatId, "chat-source")
        XCTAssertEqual(forked.forkedFrom?.messageId, "message-2")
        XCTAssertNil(chat.forkedFrom)

        let partial = [
            #","title":"Renamed""#,
            metadata.replacingOccurrences(of: #","modelId":"m""#, with: ""),
            metadata.replacingOccurrences(of: "13:00:00Z", with: "11:00:00Z"),
            metadata + #","titlePending":false"#,
        ]
        for extra in partial {
            XCTAssertThrowsError(
                try AidenRemoteJSONDecoder.decode(AidenChatMessagesWindow.self, from: page(extra)),
                extra
            )
        }

        // A Bot transcript never carries reasoning, on a page as in a chat read.
        let botPage = Data(#"{"chatId":"chat-1","revision":"r1","hasOlder":false,"botId":"bot-1"\#(metadata),"messages":[{"id":"m1","role":"assistant","text":"Hi","createdAt":"2026-09-27T12:00:00Z","reasoning":"private"}]}"#.utf8)
        XCTAssertThrowsError(try AidenRemoteJSONDecoder.decode(AidenChatMessagesWindow.self, from: botPage))
        let regularPage = Data(String(decoding: botPage, as: UTF8.self)
            .replacingOccurrences(of: #","botId":"bot-1""#, with: "").utf8)
        XCTAssertNoThrow(try AidenRemoteJSONDecoder.decode(AidenChatMessagesWindow.self, from: regularPage))
    }

    @MainActor
    func testRefreshingAWindowedChatAdoptsADesktopRenameAndModelChange() async throws {
        let fixture = AidenChatMessagesWindowHTTPFixture(
            messages: windowMessages(1...120), revision: "window-r1", advertisesWindow: true
        )
        let (model, root) = try await windowedChatModel(fixture: fixture)
        defer {
            try? FileManager.default.removeItem(at: root)
            AidenChatProgressLifecycleURLProtocol.reset()
        }

        await model.load(observeProgress: false)
        await model.loadEarlierMessages()
        XCTAssertNil(model.chat.modelId)

        fixture.changeMetadata(
            title: "Renamed on the Mac", providerId: "provider-2", modelId: "model-2",
            updatedAt: "2026-09-27T13:00:00Z", revision: "window-r2"
        )
        await model.load(observeProgress: false)

        XCTAssertEqual(model.chat.displayTitle, "Renamed on the Mac")
        XCTAssertEqual(model.chat.providerId, "provider-2")
        XCTAssertEqual(model.chat.modelId, "model-2")
        XCTAssertEqual(model.chat.updatedAt, ISO8601DateFormatter().date(from: "2026-09-27T13:00:00Z"))
        XCTAssertEqual(model.chat.revision, "window-r2")
        XCTAssertEqual(model.chat.messages.map(\.id), (21...120).map { "m\($0)" }, "loaded pages survive the refresh")
        XCTAssertEqual(fixture.fullChatReads, 0, "the newest page alone carries the metadata")
    }

    @MainActor
    func testAWindowWithoutMetadataKeepsTheWholeChatRead() async throws {
        // A revision-19 to 22 Mac pages messages but cannot say the chat's title
        // or model, so the phone keeps reading whole chats from it.
        let fixture = AidenChatMessagesWindowHTTPFixture(
            messages: windowMessages(1...120), revision: "window-r1",
            advertisesWindow: true, advertisesWindowMetadata: false
        )
        let (model, root) = try await windowedChatModel(fixture: fixture)
        defer {
            try? FileManager.default.removeItem(at: root)
            AidenChatProgressLifecycleURLProtocol.reset()
        }

        await model.load(observeProgress: false)
        XCTAssertEqual(model.chat.messages.map(\.id), (1...120).map { "m\($0)" })
        XCTAssertFalse(model.hasOlderMessages)

        fixture.changeMetadata(
            title: "Renamed on the Mac", providerId: "provider-2", modelId: "model-2",
            updatedAt: "2026-09-27T13:00:00Z", revision: "window-r2"
        )
        await model.load(observeProgress: false)
        XCTAssertEqual(model.chat.displayTitle, "Renamed on the Mac")
        XCTAssertEqual(model.chat.modelId, "model-2")
        XCTAssertEqual(fixture.fullChatReads, 2)
        XCTAssertTrue(fixture.windowRequests.isEmpty)
    }

    @MainActor
    func testAnEarlierPageLoadedWhileARefreshIsPublishingIsKept() async throws {
        let fixture = AidenChatMessagesWindowHTTPFixture(
            messages: windowMessages(1...120), revision: "window-r1", advertisesWindow: true
        )
        let gate = AidenChatWriteTestGate()
        let (model, root) = try await windowedChatModel(fixture: fixture, cacheGate: gate)
        defer {
            try? FileManager.default.removeItem(at: root)
            AidenChatProgressLifecycleURLProtocol.reset()
        }

        await model.load(observeProgress: false)
        XCTAssertEqual(model.chat.messages.first?.id, "m71")

        // A refresh reads the newest page, then waits on its cache write while
        // the reader loads the page before the one on screen.
        fixture.replaceTranscript(windowMessages(1...121), revision: "window-r2")
        await gate.arm()
        let refreshing = Task { await model.load(observeProgress: false) }
        await waitForChatWrite(gate)
        await model.loadEarlierMessages()
        XCTAssertEqual(model.chat.messages.first?.id, "m21")
        await gate.release()
        await refreshing.value

        XCTAssertEqual(model.chat.messages.map(\.id), (21...121).map { "m\($0)" })
        XCTAssertTrue(model.hasOlderMessages)
        XCTAssertEqual(model.chat.revision, "window-r2")
    }

    @MainActor
    func testAMacWithoutTheWindowFeatureServesTheWholeTranscript() async throws {
        let fixture = AidenChatMessagesWindowHTTPFixture(
            messages: windowMessages(1...120), revision: "window-r1", advertisesWindow: false
        )
        let (model, root) = try await windowedChatModel(fixture: fixture)
        defer {
            try? FileManager.default.removeItem(at: root)
            AidenChatProgressLifecycleURLProtocol.reset()
        }

        await model.load(observeProgress: false)
        XCTAssertEqual(model.chat.messages.map(\.id), (1...120).map { "m\($0)" })
        XCTAssertFalse(model.hasOlderMessages)
        XCTAssertEqual(fixture.fullChatReads, 1)

        await model.loadEarlierMessages()
        XCTAssertTrue(fixture.windowRequests.isEmpty, "an older Mac is never asked for message pages")
    }
}

/// A Mac with an idempotency ledger for `POST /chats/{id}/fork`: a key it
/// has already committed replays the fork it created instead of making
/// another. Unscripted requests create a new fork.
private final class AidenForkLedgerMac: @unchecked Sendable {
    enum Reply {
        /// Creates the fork, then the connection drops before the response.
        case commitButLoseResponse
        /// 409 `idempotency_in_flight`: this key's request is still running.
        case inFlight
        /// 409 `operation_in_progress`: a different fork holds the source.
        case busy
        /// Creates the fork, then answers a structured 503 `internal_error`.
        case commitButAnswerUnavailable
    }

    private let lock = NSLock()
    private var plan: [Reply]
    private var ledger: [String: String] = [:]
    private var created: [String] = []
    private var receivedKeys: [String] = []
    private var receivedRevisions: [String] = []

    init(plan: [Reply]) { self.plan = plan }

    var createdForkIDs: [String] { lock.withLock { created } }
    var keys: [String] { lock.withLock { receivedKeys } }
    var ifMatchRevisions: [String] { lock.withLock { receivedRevisions } }

    func respond(to request: URLRequest) -> (Int, String, Data) {
        lock.withLock { () -> (Int, String, Data) in
            let key = request.value(forHTTPHeaderField: "Idempotency-Key") ?? ""
            receivedKeys.append(key)
            receivedRevisions.append(request.value(forHTTPHeaderField: "If-Match") ?? "")
            if let replay = ledger[key] {
                return (201, "application/json", Self.result(forkID: replay, request: request))
            }
            let reply = plan.isEmpty ? nil : plan.removeFirst()
            switch reply {
            case .busy:
                return (409, "application/json", Self.error(code: "operation_in_progress", message: "Another fork is being created."))
            case .inFlight:
                return (409, "application/json", Self.error(code: "idempotency_in_flight", message: "This request is still running."))
            case .commitButLoseResponse, .commitButAnswerUnavailable, nil:
                let forkID = "chat-fork-\(created.count + 1)"
                created.append(forkID)
                ledger[key] = forkID
                if reply == .commitButLoseResponse {
                    return (AidenChatProgressLifecycleURLProtocol.connectionLostStatus, "", Data())
                }
                if reply == .commitButAnswerUnavailable {
                    return (503, "application/json", Self.error(code: "internal_error", message: "Try again."))
                }
                return (201, "application/json", Self.result(forkID: forkID, request: request))
            }
        }
    }

    private static func result(forkID: String, request: URLRequest) -> Data {
        let body = request.httpBody ?? request.httpBodyStream.map(readStream) ?? Data()
        let fields = (try? JSONSerialization.jsonObject(with: body)) as? [String: Any] ?? [:]
        let messageID = fields["messageId"] as? String ?? ""
        let json = #"{"chat":{"id":"\#(forkID)","workspaceId":"workspace-1","title":"Progress lifecycle (fork)","messages":[],"createdAt":"2026-09-14T12:05:00Z","updatedAt":"2026-09-14T12:05:00Z","revision":"revision-fork-1","forkedFrom":{"chatId":"chat-progress-lifecycle","messageId":"\#(messageID)","position":"after","at":"2026-09-14T12:05:00Z"}}}"#
        return Data(json.utf8)
    }

    private static func error(code: String, message: String) -> Data {
        Data(#"{"error":{"code":"\#(code)","message":"\#(message)","requestId":"request-fork","retryable":true}}"#.utf8)
    }

    private static func readStream(_ stream: InputStream) -> Data {
        stream.open()
        defer { stream.close() }
        var data = Data()
        var buffer = [UInt8](repeating: 0, count: 4096)
        while stream.hasBytesAvailable {
            let count = stream.read(&buffer, maxLength: buffer.count)
            guard count > 0 else { break }
            data.append(buffer, count: count)
        }
        return data
    }
}

// MARK: - Markdown content cache margin inference

final class AidenMarkdownContentCacheTests: XCTestCase {
    private typealias Cache = AidenMarkdownChunkSpacing

    func testFencedCodeBlockStartingWithDashesIsNotASetextHeading() {
        // A fenced YAML block whose first content line is `---` (the YAML
        // document separator) was being misclassified as a Setext heading,
        // causing an 8pt margin jump from 16pt to 24pt in rendered content.
        let yaml = """
        ```yaml
        ---
        foo: bar
        ```
        """
        let topMargin = Cache.topMargin(ofFirstBlockIn: yaml)
        XCTAssertEqual(topMargin, 0, "fenced code blocks should have zero top margin")
    }

    func testQuotedThematicBreakHasHeadingMargin() {
        // Quoted thematic breaks should inherit the heading margin (24pt, the
        // child's natural margin in MarkdownUI), not the block default (16pt).
        // This matches topMargin behavior for quoted ATX headings and thematic
        // breaks.
        let quoted = "> ---"
        let bottomMargin = Cache.bottomMargin(ofLastBlockIn: quoted)
        // thematicBreak is 24.0
        XCTAssertEqual(bottomMargin, 24.0, "quoted thematic breaks should use heading margin")
    }

    func testFencedBackticksAndTildesAreRecognized() {
        // Sanity check: both ``` and ~~~ are valid fence markers, and both
        // starting with `---` should not be treated as Setext headings.
        for fence in ["```", "~~~"] {
            let code = "\(fence)\n---\ncontent\n\(fence)"
            let topMargin = Cache.topMargin(ofFirstBlockIn: code)
            XCTAssertEqual(topMargin, 0)
        }
    }
}

// MARK: - Transcript follow latch (cases ported from Hermex ChatScrollPolicyTests)

final class AidenChatScrollFollowTests: XCTestCase {
    private typealias Policy = AidenChatScrollPolicy
    private typealias Latch = AidenChatScrollPolicy.FollowLatch
    private typealias Geometry = AidenChatScrollPolicy.ScrollGeometry

    private func follow(_ current: Bool, _ event: Policy.FollowEvent) -> Bool {
        Policy.resolveFollow(current: Latch(isFollowing: current), event: event).isFollowing
    }

    private func reduce(_ latch: Latch, _ events: Policy.FollowEvent...) -> Latch {
        events.reduce(latch) { Policy.resolveFollow(current: $0, event: $1) }
    }

    func testSizeChangesStayBottomAnchoredOnlyWhileFollowing() {
        XCTAssertEqual(Policy.sizeChangeAnchor(shouldFollowLatest: true), .bottom)
        XCTAssertNil(Policy.sizeChangeAnchor(shouldFollowLatest: false))
    }

    func testIsNearBottomUsesIdleThresholdWhenNotStreaming() {
        XCTAssertTrue(Policy.isNearBottom(distanceFromBottom: 80, isStreaming: false))
        XCTAssertFalse(Policy.isNearBottom(distanceFromBottom: 81, isStreaming: false))
    }

    func testIsNearBottomUsesLooserThresholdWhileStreaming() {
        XCTAssertFalse(Policy.isNearBottom(distanceFromBottom: 120, isStreaming: false))
        XCTAssertTrue(Policy.isNearBottom(distanceFromBottom: 120, isStreaming: true))
        XCTAssertTrue(Policy.isNearBottom(distanceFromBottom: 160, isStreaming: true))
        XCTAssertFalse(Policy.isNearBottom(distanceFromBottom: 161, isStreaming: true))
    }

    func testJumpButtonHidesAtBottomEvenWhenFollowingIsPaused() {
        for streaming in [false, true] {
            let near = Policy.isNearBottom(distanceFromBottom: 0, isStreaming: streaming)
            XCTAssertFalse(Policy.showsScrollToBottomButton(isNearBottom: near, isStreaming: streaming, isFollowing: false))
        }
    }

    func testJumpButtonUsesIdleAndStreamingThresholds() {
        for (distance, streaming, following, visible) in [
            (80.0, false, false, false), (81, false, false, true), (81, false, true, true),
            (120, true, false, false), (161, true, false, true), (161, true, true, false)
        ] {
            let near = Policy.isNearBottom(distanceFromBottom: distance, isStreaming: streaming)
            XCTAssertEqual(
                Policy.showsScrollToBottomButton(isNearBottom: near, isStreaming: streaming, isFollowing: following),
                visible,
                "distance \(distance) streaming \(streaming) following \(following)"
            )
        }
    }

    func testTouchDownTurnsFollowOff() {
        XCTAssertFalse(follow(true, .userScrollBegin))
        XCTAssertFalse(follow(false, .userScrollBegin))
    }

    func testDragEndingAboveBottomKeepsFollowOff() {
        XCTAssertFalse(reduce(Latch(), .userScrollBegin, .userScrollEnd(isAtBottom: false)).isFollowing)
    }

    func testExplicitResetSurvivesLateDragSettlement() {
        let latch = reduce(Latch(), .userScrollBegin, .reset, .userScrollEnd(isAtBottom: false))
        XCTAssertTrue(latch.isFollowing)
        XCTAssertFalse(latch.ignoresCoastingGesture)
    }

    func testExplicitResetSurvivesCoastingMomentum() {
        let coasting = reduce(Latch(), .userScrollBegin, .reset, .contentScrolled(isAtBottom: false, isUserScrolling: true))
        XCTAssertTrue(coasting.isFollowing)
        let settled = reduce(coasting, .userScrollEnd(isAtBottom: false))
        XCTAssertTrue(settled.isFollowing)
        XCTAssertFalse(settled.ignoresCoastingGesture)
        XCTAssertFalse(reduce(settled, .contentScrolled(isAtBottom: false, isUserScrolling: true)).isFollowing)
    }

    func testExplicitResetSurvivesCoastingMomentumAwayFromBottom() {
        let latch = reduce(
            Latch(), .userScrollBegin, .reset,
            .contentScrolled(isAtBottom: false, isUserScrolling: true, movedAwayFromBottom: true)
        )
        XCTAssertTrue(latch.isFollowing)
    }

    func testNewDragAfterResetTurnsFollowOff() {
        let latch = reduce(Latch(), .reset, .userScrollBegin)
        XCTAssertFalse(latch.isFollowing)
        XCTAssertFalse(latch.ignoresCoastingGesture)
    }

    func testGestureSettlingAtBottomReArmsFollow() {
        XCTAssertTrue(follow(false, .userScrollEnd(isAtBottom: true)))
        XCTAssertFalse(follow(false, .userScrollEnd(isAtBottom: false)))
    }

    func testStreamingGrowthNeverTurnsFollowBackOn() {
        var latch = Latch(isFollowing: false)
        for distance in stride(from: 400.0, through: 2000, by: 200) {
            latch = Policy.resolveFollow(current: latch, event: .contentScrolled(
                isAtBottom: Policy.isAtBottom(distanceFromBottom: distance),
                isUserScrolling: false,
                wasNearBottom: false
            ))
        }
        XCTAssertFalse(latch.isFollowing)
    }

    func testStreamingGrowthWhileFollowingStaysOn() {
        XCTAssertTrue(follow(true, .contentScrolled(isAtBottom: false, isUserScrolling: false)))
    }

    func testNonGestureScrollLandingAtBottomFromNearbyReArms() {
        XCTAssertTrue(follow(false, .contentScrolled(isAtBottom: true, isUserScrolling: false, wasNearBottom: true)))
    }

    func testTransientBottomFromFarAboveDoesNotReArm() {
        XCTAssertFalse(follow(false, .contentScrolled(isAtBottom: true, isUserScrolling: false, wasNearBottom: false)))
    }

    /// A rebuilt transcript (an iPhone Duo opening or closing) starts at the
    /// bottom on its way back to the reader's place. Landing there, however
    /// near it was, doesn't turn follow on.
    func testHoldingThePlaceKeepsALandingAtTheBottomFromReArming() {
        let latch = reduce(
            Latch(isFollowing: false), .holdPlace,
            .contentScrolled(isAtBottom: true, isUserScrolling: false, wasNearBottom: true),
            .contentScrolled(isAtBottom: true, isUserScrolling: false, wasNearBottom: true)
        )
        XCTAssertFalse(latch.isFollowing)
        XCTAssertTrue(latch.holdsPlace)
    }

    /// The reader takes over again by scrolling or asking for the latest.
    func testTheReaderEndsHoldingThePlace() {
        let held = reduce(Latch(isFollowing: false), .holdPlace)
        XCTAssertFalse(reduce(held, .userScrollBegin).holdsPlace)
        XCTAssertFalse(reduce(held, .contentScrolled(isAtBottom: false, isUserScrolling: true)).holdsPlace)

        let settledAtBottom = reduce(held, .userScrollEnd(isAtBottom: true))
        XCTAssertFalse(settledAtBottom.holdsPlace)
        XCTAssertTrue(settledAtBottom.isFollowing)

        let latest = reduce(held, .reset)
        XCTAssertFalse(latest.holdsPlace)
        XCTAssertTrue(latest.isFollowing)

        let afterScroll = reduce(held, .userScrollBegin, .userScrollEnd(isAtBottom: false))
        XCTAssertTrue(
            reduce(afterScroll, .contentScrolled(isAtBottom: true, isUserScrolling: false, wasNearBottom: true)).isFollowing,
            "Landing at the bottom re-arms once the reader has scrolled"
        )
    }

    /// The place's row is gone, so there's nothing to hold: the next landing
    /// at the bottom turns follow on, as it would for any reader.
    func testReleasingThePlaceLetsALandingAtTheBottomReArm() {
        let released = reduce(Latch(isFollowing: false), .holdPlace, .releasePlace)
        XCTAssertFalse(released.holdsPlace)
        XCTAssertFalse(released.isFollowing, "Releasing alone doesn't jump to the latest")
        XCTAssertTrue(
            reduce(released, .contentScrolled(isAtBottom: true, isUserScrolling: false, wasNearBottom: true)).isFollowing
        )
        XCTAssertTrue(
            reduce(Latch(isFollowing: true), .releasePlace).isFollowing,
            "A reader following the latest keeps following"
        )
    }

    // MARK: Reading place

    private func row(_ id: String, _ minY: CGFloat, _ height: CGFloat) -> (id: String, frame: CGRect) {
        (id: id, frame: CGRect(x: 0, y: minY, width: 300, height: height))
    }

#if DEBUG
    /// A fold builds the new screen's rows before the old screen's leave.
    /// The old rows leaving must not take away what the new rows measured,
    /// or the next settled scroll finds no row across the top.
    @MainActor
    func testRowsLeavingAFoldedScreenKeepTheNewScreensFrames() {
        let chat = AidenChat(
            id: "chat-1",
            workspaceId: "workspace-1",
            title: "Aiden chat",
            providerId: "openai",
            modelId: "gpt-5.6",
            messages: [],
            createdAt: Date(timeIntervalSince1970: 1_787_100_000),
            updatedAt: Date(timeIntervalSince1970: 1_787_100_001),
            revision: "revision-1"
        )
        let parts = AidenChatScreenParts(model: AidenChatViewModel(readOnlyFixture: chat), botToolsModel: nil)
        let open = UUID()
        let closed = UUID()
        parts.screenAppeared(open)
        parts.setRowFrame(CGRect(x: 0, y: 20, width: 600, height: 250), for: "a", from: open)
        parts.setRowFrame(CGRect(x: 0, y: 270, width: 600, height: 250), for: "b", from: open)
        // The new screen's rows report before it appears.
        parts.setRowFrame(CGRect(x: 0, y: 20, width: 380, height: 400), for: "a", from: closed)
        parts.screenAppeared(closed)
        XCTAssertNil(parts.rowFrames["b"], "A row only the replaced screen measured kept its old width")

        // The old screen, on its way out, reports late and then leaves.
        parts.setRowFrame(CGRect(x: 0, y: 20, width: 600, height: 250), for: "a", from: open)
        parts.setRowFrame(nil, for: "a", from: open)

        XCTAssertEqual(parts.rowFrames["a"]?.height, 400)
        XCTAssertEqual(
            AidenReadingPlace.at(top: 120, rows: parts.rowFrames.map { (id: $0.key, frame: $0.value) })?.rowID,
            "a"
        )

        parts.setRowFrame(nil, for: "a", from: closed)
        XCTAssertNil(parts.rowFrames["a"], "A row leaving its own screen takes its frame back")
    }

    /// An iPhone Duo unfolding at the largest text size: the answer the
    /// reader was a third of the way down first measures shorter than the
    /// view, then settles taller. An anchor worked out from the first height
    /// puts the question above it at the top, so the settled height asks for
    /// another return, which lands the same share down the answer.
    @MainActor
    func testTheReadingPlacesRowRemeasuringAsksForAnotherReturn() throws {
        let chat = AidenChat(
            id: "chat-1",
            workspaceId: "workspace-1",
            title: "Aiden chat",
            providerId: "openai",
            modelId: "gpt-5.6",
            messages: [],
            createdAt: Date(timeIntervalSince1970: 1_787_100_000),
            updatedAt: Date(timeIntervalSince1970: 1_787_100_001),
            revision: "revision-1"
        )
        let parts = AidenChatScreenParts(model: AidenChatViewModel(readOnlyFixture: chat), botToolsModel: nil)
        let screen = UUID()
        parts.screenAppeared(screen)
        let view: CGFloat = 244
        let place = AidenReadingPlace(rowID: "answer", fraction: 0.34)
        parts.readingPlace = place
        parts.setRowFrame(CGRect(x: 0, y: 20, width: 500, height: 280), for: "question", from: screen)

        XCTAssertTrue(parts.setRowFrame(CGRect(x: 0, y: 310, width: 500, height: 200), for: "answer", from: screen))
        let early = place.anchor(rowHeight: parts.rowFrames["answer"]?.height, viewHeight: view)

        let settledHeight: CGFloat = 377
        XCTAssertTrue(parts.setRowFrame(CGRect(x: 0, y: 310, width: 500, height: settledHeight), for: "answer", from: screen))
        func landing(_ anchor: UnitPoint) -> AidenReadingPlace? {
            // The answer's top lands `y × (view − row)` below the view's top.
            let answerTop = anchor.y * (view - settledHeight)
            return AidenReadingPlace.at(top: 0, rows: [
                row("question", answerTop - 290, 280),
                row("answer", answerTop, settledHeight),
            ])
        }
        XCTAssertEqual(landing(early)?.rowID, "question", "The early anchor lands on the row before")
        let settled = try XCTUnwrap(landing(place.anchor(rowHeight: parts.rowFrames["answer"]?.height, viewHeight: view)))
        XCTAssertEqual(settled.rowID, "answer")
        XCTAssertEqual(settled.fraction, place.fraction, accuracy: 0.001)

        XCTAssertFalse(parts.setRowFrame(CGRect(x: 0, y: 310, width: 500, height: settledHeight), for: "answer", from: screen))
        XCTAssertFalse(parts.setRowFrame(CGRect(x: 0, y: 20, width: 500, height: 300), for: "question", from: screen))
    }
#endif

    /// The place is the first row reaching below the transcript's top, and
    /// how far down it that top falls.
    func testTheReadingPlaceIsTheRowAcrossTheTop() {
        let rows = [row("a", -300, 200), row("b", -100, 400), row("c", 300, 50)]

        XCTAssertEqual(AidenReadingPlace.at(top: 0, rows: rows), AidenReadingPlace(rowID: "b", fraction: 0.25))
        XCTAssertEqual(AidenReadingPlace.at(top: 0, rows: [row("c", 20, 50)])?.fraction, 0, "A row below the top")
        XCTAssertNil(AidenReadingPlace.at(top: 0, rows: [row("a", -300, 200)]))
    }

    /// Scrolling to an anchor lines its point in the row up with the same
    /// point in the view, so the row's top lands `y × (view − row)` below the
    /// view's. The anchor puts the top of the view the same share down the
    /// row, at the row's new height, whether it's taller or shorter than the
    /// view.
    func testTheReadingPlacesAnchorPutsTheSameShareOfTheRowAtTheTop() {
        let view: CGFloat = 600
        for (fraction, rowHeight) in [(0.25, 1600.0), (0.6, 900), (0.3, 120), (0.9, 40)] as [(CGFloat, CGFloat)] {
            let place = AidenReadingPlace(rowID: "b", fraction: fraction)
            let anchor = place.anchor(rowHeight: rowHeight, viewHeight: view)
            let rowTop = anchor.y * (view - rowHeight)
            XCTAssertEqual(rowTop, -fraction * rowHeight, accuracy: 0.001, "fraction \(fraction) row \(rowHeight)")
        }
        XCTAssertEqual(AidenReadingPlace(rowID: "b", fraction: 0.5).anchor(rowHeight: nil, viewHeight: view), .top)
    }

    /// Measured at one width and brought back at another, where the row has
    /// reflowed: the reader is the same share of the way down it.
    func testTheReadingPlaceHoldsAcrossAReflow() throws {
        let wide = [row("a", -500, 300), row("b", -200, 500)]
        let place = try XCTUnwrap(AidenReadingPlace.at(top: 0, rows: wide))
        XCTAssertEqual(place.rowID, "b")

        let narrowHeight: CGFloat = 900
        let anchor = place.anchor(rowHeight: narrowHeight, viewHeight: 678)
        let rowTop = anchor.y * (678 - narrowHeight)
        let back = try XCTUnwrap(AidenReadingPlace.at(top: 0, rows: [row("b", rowTop, narrowHeight)]))
        XCTAssertEqual(back.rowID, "b")
        XCTAssertEqual(back.fraction, place.fraction, accuracy: 0.001)
    }

    func testScrollAwayWithoutGestureTurnsFollowOff() {
        XCTAssertFalse(follow(true, .contentScrolled(isAtBottom: false, isUserScrolling: false, movedAwayFromBottom: true)))
    }

    func testLiveGestureWinsEvenAtBottom() {
        XCTAssertFalse(follow(true, .contentScrolled(isAtBottom: true, isUserScrolling: true)))
    }

    func testExplicitActionsBypassTheLatch() {
        XCTAssertTrue(follow(false, .reset))
        XCTAssertTrue(follow(true, .reset))
    }

    func testReArmRequiresStrictBottom() {
        XCTAssertTrue(Policy.isAtBottom(distanceFromBottom: 12))
        XCTAssertFalse(Policy.isAtBottom(distanceFromBottom: 13))
        XCTAssertLessThan(Policy.followReArmThreshold, Policy.bottomDetectionThreshold)
        XCTAssertLessThan(Policy.momentumSettleDelay, Policy.dragSettleDelay)
    }

    func testDistanceGrowingPastStreamingThresholdIsAScrollAway() {
        let atBottom = Geometry(offsetY: 4300, contentHeight: 5000, visibleHeight: 700)
        let carriedAway = Geometry(offsetY: 3200, contentHeight: 5200, visibleHeight: 700)
        XCTAssertTrue(Policy.isScrollingAwayFromBottom(previous: atBottom, current: carriedAway))
        XCTAssertFalse(Policy.isScrollingAwayFromBottom(previous: nil, current: carriedAway))
    }

    func testJitterViewportAndFollowScrollsAreNotScrollAways() {
        let atBottom = Geometry(offsetY: 4300, contentHeight: 5000, visibleHeight: 700)
        XCTAssertFalse(Policy.isScrollingAwayFromBottom(
            previous: atBottom, current: Geometry(offsetY: 4300, contentHeight: 5150, visibleHeight: 700)))
        XCTAssertFalse(Policy.isScrollingAwayFromBottom(
            previous: atBottom, current: Geometry(offsetY: 4300, contentHeight: 5000, visibleHeight: 400)))
        let farAway = Geometry(offsetY: 1000, contentHeight: 5000, visibleHeight: 700)
        XCTAssertFalse(Policy.isScrollingAwayFromBottom(
            previous: farAway, current: Geometry(offsetY: 2000, contentHeight: 5000, visibleHeight: 700)))
        XCTAssertFalse(Policy.isScrollingAwayFromBottom(
            previous: atBottom, current: Geometry(offsetY: 4700, contentHeight: 5400, visibleHeight: 700)))
    }

    func testContentGrowthAtUnchangedOffsetDoesNotTriggerMovedAway() {
        // Streaming or reply growth that doesn't move the reader's offset
        // should not opt out of following. Only actual offset movement upward
        // counts as a scroll away.
        let atBottom = Geometry(offsetY: 4300, contentHeight: 5000, visibleHeight: 700)
        let grewLargeReplyWithoutScroll = Geometry(offsetY: 4300, contentHeight: 5200, visibleHeight: 700)
        // Distance grew from 700 to 900, past streaming threshold, but offset unchanged.
        XCTAssertFalse(Policy.isScrollingAwayFromBottom(previous: atBottom, current: grewLargeReplyWithoutScroll))
        // The same content scrolled up toward older messages is the reader leaving.
        let scrolledUp = Geometry(offsetY: 3200, contentHeight: 5000, visibleHeight: 700)
        XCTAssertTrue(Policy.isScrollingAwayFromBottom(previous: atBottom, current: scrolledUp))
    }
}

/// Releases `AidenTranscriptFollowController` pauses one at a time.
@MainActor
private final class AidenManualPauses {
    private var waiters: [CheckedContinuation<Void, Never>] = []
    var pending: Int { waiters.count }

    func pause() async {
        await withCheckedContinuation { waiters.append($0) }
    }

    func releaseAll() {
        let released = waiters
        waiters = []
        released.forEach { $0.resume() }
    }

    func waitForPending(_ count: Int) async {
        for _ in 0..<1_000 where waiters.count < count { await Task.yield() }
    }
}

@MainActor
final class AidenTranscriptFollowControllerTests: XCTestCase {
    private func metrics(_ distance: CGFloat, interacting: Bool = false) -> AidenChatScrollMetrics {
        AidenChatScrollMetrics(
            distanceFromBottom: distance,
            isUserInteracting: interacting,
            movedAwayFromBottom: false
        )
    }

    func testANewerFollowScrollCancelsTheStaleSnap() async {
        let pauses = AidenManualPauses()
        let controller = AidenTranscriptFollowController(followPause: { await pauses.pause() }, jumpButtonDelay: {})
        var performed: [String] = []
        let first = controller.scheduleFollowScroll(isUserInitiated: false, animated: false) { _ in performed.append("first") }
        let second = controller.scheduleFollowScroll(isUserInitiated: false, animated: false) { _ in performed.append("second") }
        await pauses.waitForPending(2)
        pauses.releaseAll()
        await first?.value
        await second?.value
        XCTAssertEqual(performed, ["second"])
    }

    /// A lazy stack's first estimate can overflow a screen its settled rows
    /// fit. Scrolling to the bottom then pulls a short chat down from the top.
    func testAFollowLeavesATranscriptThatSettledShort() async {
        let pauses = AidenManualPauses()
        let controller = AidenTranscriptFollowController(followPause: { await pauses.pause() }, jumpButtonDelay: {})
        var performed = 0
        controller.updateTranscriptFit(false)
        let task = controller.scheduleFollowScroll(isUserInitiated: false, animated: false) { _ in performed += 1 }
        await pauses.waitForPending(1)
        controller.updateTranscriptFit(true)
        pauses.releaseAll()
        await task?.value
        XCTAssertEqual(performed, 0)
    }

    func testAFollowRunsOnceATranscriptOutgrowsTheScreen() async {
        let pauses = AidenManualPauses()
        let controller = AidenTranscriptFollowController(followPause: { await pauses.pause() }, jumpButtonDelay: {})
        var performed = 0
        controller.updateTranscriptFit(true)
        let task = controller.scheduleFollowScroll(isUserInitiated: false, animated: false) { _ in performed += 1 }
        await pauses.waitForPending(1)
        controller.updateTranscriptFit(false)
        pauses.releaseAll()
        await task?.value
        XCTAssertEqual(performed, 1)
    }

    func testADragDuringThePauseCancelsAnAutomaticFollow() async {
        let pauses = AidenManualPauses()
        let controller = AidenTranscriptFollowController(followPause: { await pauses.pause() }, jumpButtonDelay: {})
        var performed = 0
        let task = controller.scheduleFollowScroll(isUserInitiated: false, animated: false) { _ in performed += 1 }
        await pauses.waitForPending(1)
        controller.handle(.userScrollBegin)
        pauses.releaseAll()
        await task?.value
        XCTAssertEqual(performed, 0)
    }

    func testANewDragInvalidatesPendingFollowAndCorrectionTasks() async {
        // A user-initiated scroll that is waiting in followPause, or a
        // corrective snap scheduled after an animated jump, must be cancelled
        // if the user starts a new drag before the pause releases.
        let pauses = AidenManualPauses()
        let controller = AidenTranscriptFollowController(followPause: { await pauses.pause() }, jumpButtonDelay: {})
        var performed: [String] = []

        // Schedule a user-initiated jump (like "Jump to latest").
        let jumpTask = controller.scheduleFollowScroll(isUserInitiated: true, animated: false) { _ in
            performed.append("jump")
        }
        await pauses.waitForPending(1)
        // User starts dragging before the jump pause releases.
        controller.handle(.userScrollBegin)
        pauses.releaseAll()
        await jumpTask?.value
        // The jump must not execute because the new drag invalidated it.
        XCTAssertEqual(performed, [])
    }

    func testADragInvalidatesTheCorrectiveSnapEvenAfterFollowReArms() async {
        let pauses = AidenManualPauses()
        let settles = AidenManualPauses()
        let controller = AidenTranscriptFollowController(
            followPause: { await pauses.pause() },
            jumpButtonDelay: {},
            animationSettle: { await settles.pause() }
        )
        var animatedValues: [Bool] = []
        let task = controller.scheduleFollowScroll(isUserInitiated: true, animated: true) { animated in
            animatedValues.append(animated)
            // Estimated row heights: the animation stops 300pt short.
            if animated { controller.updateMetrics(self.metrics(300)) }
        }
        await pauses.waitForPending(1)
        pauses.releaseAll()
        await settles.waitForPending(1)
        XCTAssertEqual(animatedValues, [true])

        // A drag that ends at the bottom re-arms follow while the jump is still
        // settling, so only the drag itself can retire the stale corrective snap.
        controller.handle(.userScrollBegin)
        controller.handle(.userScrollEnd(isAtBottom: true))
        XCTAssertTrue(controller.isFollowing)
        settles.releaseAll()
        await task?.value
        XCTAssertEqual(animatedValues, [true])
    }

    func testAutomaticFollowDoesNothingWhileTheReaderIsAway() {
        let controller = AidenTranscriptFollowController(followPause: {}, jumpButtonDelay: {})
        controller.handle(.userScrollBegin)
        controller.handle(.userScrollEnd(isAtBottom: false))
        XCTAssertNil(controller.scheduleFollowScroll(isUserInitiated: false, animated: false) { _ in XCTFail() })
    }

    func testJumpReArmsFollowAndSnapsWhileStreaming() async {
        let controller = AidenTranscriptFollowController(followPause: {}, jumpButtonDelay: {})
        controller.setStreaming(true)
        controller.handle(.userScrollBegin)
        controller.handle(.userScrollEnd(isAtBottom: false))
        XCTAssertFalse(controller.isFollowing)

        var animatedValues: [Bool] = []
        await controller.scheduleFollowScroll(isUserInitiated: true, animated: true) { animatedValues.append($0) }?.value
        XCTAssertTrue(controller.isFollowing)

        controller.setStreaming(false)
        await controller.scheduleFollowScroll(isUserInitiated: true, animated: true) { animatedValues.append($0) }?.value
        XCTAssertEqual(animatedValues, [false, true])
    }

    func testIsNearBottomRecomputesWhenStreamingEnds() {
        // When streaming ends, the bottom proximity threshold changes from 160pt
        // to 80pt. A distance that was "near" while streaming (e.g., 120pt) may
        // become "away" once streaming stops, and isNearBottom must recompute
        // immediately so the Jump button appears without waiting for the next
        // geometry report.
        let controller = AidenTranscriptFollowController(followPause: {}, jumpButtonDelay: {})

        // Streaming: 120pt is near (within 160pt threshold).
        controller.setStreaming(true)
        controller.updateMetrics(metrics(120, interacting: false))
        XCTAssertTrue(controller.isNearBottom)

        // Streaming ends: 120pt becomes away (exceeds 80pt threshold).
        controller.setStreaming(false)
        XCTAssertFalse(controller.isNearBottom)
    }

    func testIsNearBottomRecomputesWhenStreamingStarts() {
        // Conversely, when streaming starts, the threshold loosens and a
        // distance that was "away" (e.g., 120pt) becomes "near".
        let controller = AidenTranscriptFollowController(followPause: {}, jumpButtonDelay: {})

        // Not streaming: 120pt is away (exceeds 80pt threshold).
        controller.setStreaming(false)
        controller.updateMetrics(metrics(120, interacting: false))
        XCTAssertFalse(controller.isNearBottom)

        // Streaming starts: 120pt becomes near (within 160pt threshold).
        controller.setStreaming(true)
        XCTAssertTrue(controller.isNearBottom)
    }

    func testJumpButtonAppearsAfterTheDelayAndHidesImmediately() async {
        let pauses = AidenManualPauses()
        let controller = AidenTranscriptFollowController(followPause: {}, jumpButtonDelay: { await pauses.pause() })
        controller.handle(.userScrollBegin)
        controller.updateMetrics(metrics(400, interacting: true))
        // Further away-reports must not restart the countdown.
        controller.updateMetrics(metrics(500, interacting: true))
        await pauses.waitForPending(1)
        XCTAssertEqual(pauses.pending, 1)
        XCTAssertFalse(controller.showsJumpButton)
        pauses.releaseAll()
        for _ in 0..<100 where !controller.showsJumpButton { await Task.yield() }
        XCTAssertTrue(controller.showsJumpButton)

        controller.updateMetrics(metrics(4))
        XCTAssertFalse(controller.showsJumpButton)
    }

    func testReturningBeforeTheDelayNeverShowsTheButton() async {
        let pauses = AidenManualPauses()
        let controller = AidenTranscriptFollowController(followPause: {}, jumpButtonDelay: { await pauses.pause() })
        controller.handle(.userScrollBegin)
        controller.updateMetrics(metrics(400, interacting: true))
        await pauses.waitForPending(1)
        controller.updateMetrics(metrics(0, interacting: true))
        pauses.releaseAll()
        for _ in 0..<20 { await Task.yield() }
        XCTAssertFalse(controller.showsJumpButton)
    }

    /// A reader scrolled away, then a gesture-free scroll (hardware keyboard,
    /// VoiceOver) carries them from far above to the bottom in one report.
    private func arriveAtTheBottomWithoutADrag(
        _ settles: AidenManualPauses
    ) -> AidenTranscriptFollowController {
        let controller = AidenTranscriptFollowController(
            followPause: {}, jumpButtonDelay: {}, animationSettle: { await settles.pause() }
        )
        controller.handle(.userScrollBegin)
        controller.updateMetrics(metrics(900, interacting: true))
        controller.handle(.userScrollEnd(isAtBottom: false))
        controller.updateMetrics(metrics(0))
        return controller
    }

    func testAGestureFreeScrollThatStaysAtTheBottomReArmsFollow() async {
        let settles = AidenManualPauses()
        let controller = arriveAtTheBottomWithoutADrag(settles)
        XCTAssertFalse(controller.isFollowing, "one report from far above is not trusted yet")
        await settles.waitForPending(1)
        // The reply keeps growing a little while the scroll settles.
        controller.setStreaming(true)
        controller.updateMetrics(metrics(40))
        settles.releaseAll()
        for _ in 0..<20 { await Task.yield() }
        XCTAssertTrue(controller.isFollowing)
    }

    func testAGestureFreeBottomThatScrollsAwayAgainKeepsFollowOff() async {
        let settles = AidenManualPauses()
        let controller = arriveAtTheBottomWithoutADrag(settles)
        await settles.waitForPending(1)
        controller.updateMetrics(AidenChatScrollMetrics(
            distanceFromBottom: 900, isUserInteracting: false, movedAwayFromBottom: true
        ))
        settles.releaseAll()
        for _ in 0..<20 { await Task.yield() }
        XCTAssertFalse(controller.isFollowing)
    }

    func testADragAfterAGestureFreeArrivalKeepsFollowOff() async {
        let settles = AidenManualPauses()
        let controller = arriveAtTheBottomWithoutADrag(settles)
        await settles.waitForPending(1)
        controller.handle(.userScrollBegin)
        settles.releaseAll()
        for _ in 0..<20 { await Task.yield() }
        XCTAssertFalse(controller.isFollowing)
    }

    func testAnIdleJumpThatLandsShortFinishesWithOneSnap() async {
        let settles = AidenManualPauses()
        let controller = AidenTranscriptFollowController(
            followPause: {}, jumpButtonDelay: {}, animationSettle: { await settles.pause() }
        )
        controller.handle(.userScrollBegin)
        controller.handle(.userScrollEnd(isAtBottom: false))
        var animatedValues: [Bool] = []
        let task = controller.scheduleFollowScroll(isUserInitiated: true, animated: true) { animated in
            animatedValues.append(animated)
            // Estimated row heights: the animation stops 300pt short.
            if animated { controller.updateMetrics(self.metrics(300)) }
        }
        await settles.waitForPending(1)
        settles.releaseAll()
        await task?.value
        XCTAssertEqual(animatedValues, [true, false])
    }

    func testAnIdleJumpThatReachesTheBottomDoesNotSnapAgain() async {
        let settles = AidenManualPauses()
        let controller = AidenTranscriptFollowController(
            followPause: {}, jumpButtonDelay: {}, animationSettle: { await settles.pause() }
        )
        controller.updateMetrics(metrics(900))
        var animatedValues: [Bool] = []
        let task = controller.scheduleFollowScroll(isUserInitiated: true, animated: true) { animated in
            animatedValues.append(animated)
            if animated { controller.updateMetrics(self.metrics(4)) }
        }
        await settles.waitForPending(1)
        settles.releaseAll()
        await task?.value
        XCTAssertEqual(animatedValues, [true])
    }

    func testADragWhileAJumpSettlesCancelsTheCorrectiveSnap() async {
        let settles = AidenManualPauses()
        let controller = AidenTranscriptFollowController(
            followPause: {}, jumpButtonDelay: {}, animationSettle: { await settles.pause() }
        )
        var animatedValues: [Bool] = []
        let task = controller.scheduleFollowScroll(isUserInitiated: true, animated: true) { animated in
            animatedValues.append(animated)
            if animated { controller.updateMetrics(self.metrics(300)) }
        }
        await settles.waitForPending(1)
        controller.handle(.userScrollBegin)
        settles.releaseAll()
        await task?.value
        XCTAssertEqual(animatedValues, [true])
    }

    func testAFingerRestingOnTheTranscriptKeepsFollowWhileTheReplyGrows() {
        let scrollView = AidenTouchableScrollView(frame: CGRect(x: 0, y: 0, width: 320, height: 480))
        scrollView.contentSize = CGSize(width: 320, height: 1_000)
        scrollView.contentOffset = CGPoint(x: 0, y: 520)
        let controller = AidenTranscriptFollowController(followPause: {}, jumpButtonDelay: {})
        let coordinator = AidenChatScrollObserver.Coordinator(
            onFollowEvent: { controller.handle($0) },
            onMetrics: { controller.updateMetrics($0) }
        )
        let content = UIView()
        scrollView.addSubview(content)
        coordinator.attachIfNeeded(from: content)
        defer { coordinator.detach() }
        drainMainQueue()

        // A tap or long press: the finger is down, nothing has moved yet, and
        // streaming growth keeps the reader pinned at the bottom.
        scrollView.touchIsTracking = true
        for step in 1...3 {
            scrollView.contentSize.height = 1_000 + CGFloat(step) * 120
            scrollView.contentOffset.y = 520 + CGFloat(step) * 120
            drainMainQueue()
        }
        XCTAssertTrue(controller.isFollowing)

        // The same finger now drags the content: that is the reader scrolling.
        scrollView.touchIsDragging = true
        scrollView.contentOffset.y -= 200
        drainMainQueue()
        XCTAssertFalse(controller.isFollowing)
    }

    func testATapThatStopsMomentumAtTheBottomReArmsFollowWhenTheFingerLifts() {
        let scrollView = AidenTouchableScrollView(frame: CGRect(x: 0, y: 0, width: 320, height: 480))
        scrollView.contentSize = CGSize(width: 320, height: 2_000)
        scrollView.contentOffset = CGPoint(x: 0, y: 1_000)
        let controller = AidenTranscriptFollowController(followPause: {}, jumpButtonDelay: {})
        var ends: [Bool] = []
        let coordinator = AidenChatScrollObserver.Coordinator(
            onFollowEvent: { event in
                if case .userScrollEnd(let isAtBottom) = event { ends.append(isAtBottom) }
                controller.handle(event)
            },
            onMetrics: { controller.updateMetrics($0) }
        )
        let content = UIView()
        scrollView.addSubview(content)
        coordinator.attachIfNeeded(from: content)
        defer { coordinator.detach() }
        drainMainQueue()

        // A fling toward the bottom: the drag starts a session, then momentum carries on.
        coordinator.panGestureChanged(to: .began)
        scrollView.touchIsTracking = true
        scrollView.touchIsDragging = true
        scrollView.contentOffset.y = 1_200
        scrollView.touchIsTracking = false
        scrollView.touchIsDragging = false
        scrollView.touchIsDecelerating = true
        coordinator.panGestureChanged(to: .ended)
        scrollView.contentOffset.y = 1_400
        XCTAssertFalse(controller.isFollowing)

        // A tap stops the momentum 8pt from the bottom. The finger stays down,
        // and lifting it sends no pan event at all.
        scrollView.touchIsDecelerating = false
        scrollView.touchIsTracking = true
        scrollView.contentOffset.y = 2_000 - 480 - 8
        RunLoop.main.run(until: Date().addingTimeInterval(AidenChatScrollPolicy.dragSettleDelay * 2))
        XCTAssertEqual(ends, [], "the session must not settle while the finger is still down")

        scrollView.touchIsTracking = false
        XCTAssertTrue(runMainLoop(until: { !ends.isEmpty }, timeout: 1))
        XCTAssertEqual(ends, [true])
        XCTAssertTrue(controller.isFollowing)
    }

    func testFollowTriggerBumpsFireWithoutReRunningTheOwner() throws {
        let probe = AidenFollowTriggerProbe()
        let scene = try XCTUnwrap(UIApplication.shared.connectedScenes.compactMap { $0 as? UIWindowScene }.first)
        let window = UIWindow(windowScene: scene)
        window.frame = CGRect(x: 0, y: 0, width: 200, height: 200)
        window.rootViewController = UIHostingController(rootView: AidenFollowTriggerOwner(probe: probe))
        window.makeKeyAndVisible()
        defer { window.isHidden = true; window.rootViewController = nil }
        XCTAssertTrue(runMainLoop(until: { probe.ownerPasses == 1 }))

        for expected in 1...3 {
            probe.trigger += 1
            // SwiftUI applies the Observation change on its next update pass;
            // run the main loop until that pass has fired the leaf.
            XCTAssertTrue(runMainLoop(until: { probe.fires == expected }), "bump \(expected) never fired")
        }

        drainMainQueue()
        XCTAssertEqual(probe.fires, 3)
        XCTAssertEqual(probe.ownerPasses, 1)
    }

    /// Runs the main run loop briefly so queued main-queue deliveries and
    /// SwiftUI update passes happen.
    private func drainMainQueue() {
        for _ in 0..<5 { RunLoop.main.run(until: Date().addingTimeInterval(0.01)) }
    }

    /// Runs the main run loop until `condition` holds or `timeout` passes.
    private func runMainLoop(until condition: () -> Bool, timeout: TimeInterval = 2) -> Bool {
        let deadline = Date().addingTimeInterval(timeout)
        while !condition(), Date() < deadline {
            RunLoop.main.run(until: Date().addingTimeInterval(0.01))
        }
        return condition()
    }
}

/// A scroll view whose touch state a test can set directly.
private final class AidenTouchableScrollView: UIScrollView {
    var touchIsTracking = false
    var touchIsDragging = false
    override var isTracking: Bool { touchIsTracking }
    override var isDragging: Bool { touchIsDragging }
    var touchIsDecelerating = false
    override var isDecelerating: Bool { touchIsDecelerating }
}

@Observable
private final class AidenFollowTriggerProbe {
    var trigger = 0
    @ObservationIgnored var ownerPasses = 0
    @ObservationIgnored var fires = 0
}

/// Stands in for the chat screen: it hands the leaf a reader, never the value.
private struct AidenFollowTriggerOwner: View {
    let probe: AidenFollowTriggerProbe

    var body: some View {
        probe.ownerPasses += 1
        return Color.clear.background {
            AidenStreamingFollowTrigger(trigger: { probe.trigger }) { probe.fires += 1 }
        }
    }
}

/// Reveal ticks the test releases by hand, so a test sees exactly what one
/// streaming tick shows.
@MainActor
final class AidenMainActorCounter {
    var value = 0
}

final class AidenManualRevealTicks: @unchecked Sendable {
    private let lock = NSLock()
    private var waiters: [CheckedContinuation<Void, Never>] = []

    var pending: Int { lock.withLock { waiters.count } }

    func tick() async {
        await withCheckedContinuation { continuation in
            lock.withLock { waiters.append(continuation) }
        }
    }

    func releaseAll() {
        let released = lock.withLock {
            let current = waiters
            waiters = []
            return current
        }
        released.forEach { $0.resume() }
    }
}

/// A Mac with one running stream whose event response stays open, so the
/// test pushes each frame with `pushEvent`.
private final class AidenRevealStreamFixture: @unchecked Sendable {
    private let lock = NSLock()
    private var chat: AidenChat
    private var reads = 0
    var chatReads: Int { lock.withLock { reads } }

    init(chat: AidenChat) { self.chat = chat }

    /// Later transcript reads include `reply`, as the Mac's do once a run commits.
    func commit(_ reply: AidenChatMessage) {
        lock.withLock { chat.messages.append(reply) }
    }

    func response(_ request: URLRequest) -> (Int, String, Data)? {
        lock.withLock {
            let path = request.url!.path
            if path.hasSuffix("/models") {
                return (200, "application/json", Data(#"{"providers":[{"id":"openai","label":"OpenAI","models":[{"id":"gpt-5.6","label":"GPT"}]}],"defaults":{"providerId":"openai","modelId":"gpt-5.6"}}"#.utf8))
            }
            if path.hasSuffix("/chats/" + chat.id) {
                reads += 1
                let encoder = JSONEncoder()
                encoder.dateEncodingStrategy = .iso8601
                return (200, "application/json", try! encoder.encode(chat))
            }
            if path.hasSuffix("/streams/stream-reveal/events") {
                return (AidenChatProgressLifecycleURLProtocol.openEventStreamStatus, "", Data(": keepalive\n\n".utf8))
            }
            if path.hasSuffix("/streams/stream-reveal") {
                return (200, "application/json", Data("""
                {"streamId":"stream-reveal","chatId":"\(chat.id)","turnId":"turn-reveal","state":"running","lastSequence":0,"updatedAt":"2026-10-12T00:00:00Z"}
                """.utf8))
            }
            if path.hasSuffix("/turns") { return (503, "application/json", Data()) }
            return nil
        }
    }

    static func frame(_ sequence: Int, _ type: String, _ payload: String, terminal: Bool = false) -> String {
        "id: \(sequence)\nevent: \(type)\ndata: {\"protocolVersion\":1,\"streamId\":\"stream-reveal\",\"sequence\":\(sequence),\"timestamp\":\"2026-10-12T00:00:00Z\",\"type\":\"\(type)\",\"terminal\":\(terminal),\"payload\":\(payload)}\n\n"
    }
}

/// A Mac whose chat sits idle until `startRun()` begins a run on the Mac.
/// `runs/current` answers `run_gone` before then; after it, the scenario
/// decides whether the run is live, registers late, or has already finished.
private final class AidenAnnouncedRunFixture: @unchecked Sendable {
    /// `previousRunEnded`: before the new run starts, the Mac still retains an
    /// earlier run that has ended; the new run is then live.
    enum Scenario { case live, registersLate, endedBeforeAttach, previousRunEnded }

    private let lock = NSLock()
    private let scenario: Scenario
    private let rosterReadable: Bool
    private let firstRosterTurnId: String
    private let replyAfterAttach: Bool
    private let failFirstReconcile: Bool
    private var started = false
    private var runRequestsSinceStart = 0
    private var runRequests = 0
    private var reads = 0
    private var failedReads = 0
    var currentRunRequests: Int { lock.withLock { runRequests } }
    var chatReads: Int { lock.withLock { reads } }
    var failedReconcileReads: Int { lock.withLock { failedReads } }

    init(
        scenario: Scenario, rosterReadable: Bool = true, firstRosterTurnId: String = "turn-old",
        replyAfterAttach: Bool = false, failFirstReconcile: Bool = false
    ) {
        self.scenario = scenario
        self.rosterReadable = rosterReadable
        self.firstRosterTurnId = firstRosterTurnId
        self.replyAfterAttach = replyAfterAttach
        self.failFirstReconcile = failFirstReconcile
    }

    func startRun() { lock.withLock { started = true } }

    static func rosterFrame(turnId: String, revision: Int) -> String {
        "id: \(revision)\nevent: agents_update\ndata: {\"protocolVersion\":1,\"streamId\":\"chat-progress-lifecycle\",\"sequence\":\(revision),\"timestamp\":\"2026-10-13T10:00:00Z\",\"type\":\"agents_update\",\"terminal\":false,\"payload\":\(roster(turnId: turnId, revision: revision))}\n\n"
    }

    private static func roster(turnId: String, revision: Int) -> String {
        #"{"version":1,"chatId":"chat-progress-lifecycle","turnId":""# + turnId
            + #"","previousTurns":[],"availability":"ready","epoch":"epoch-announced","revision":"# + String(revision)
            + #","updatedAt":"2026-10-13T10:00:00Z","agents":[]}"#
    }

    func response(_ request: URLRequest) -> (Int, String, Data)? {
        lock.withLock {
            switch request.url!.path {
            case "/api/aiden/v1/server":
                let grants = rosterReadable
                    ? #"["server:read","workspace:read","chat:read","chat:write","agents:read","approval:respond","runs:observe","runs:control"]"#
                    : #"["server:read","workspace:read","chat:read","chat:write","approval:respond","runs:observe","runs:control"]"#
                let features = rosterReadable ? #"["phone-run-control-v1","chat-agents-v1"]"# : #"["phone-run-control-v1"]"#
                return (200, "application/json", Data("""
                {"protocolVersion":1,"instanceId":"instance-progress-lifecycle","name":"Progress Lifecycle Mac","appVersion":"1.0","capabilities":\(grants),"serverCapabilities":\(grants),"features":\(features),"connectionMode":"lan","serverTime":"2026-10-13T10:00:00Z"}
                """.utf8))
            case "/api/aiden/v1/chats/chat-progress-lifecycle":
                reads += 1
                if failFirstReconcile && reads == 2 {
                    failedReads += 1
                    return (503, "application/json", Data(#"{"error":{"code":"internal_error","message":"Offline transcript","requestId":"r","retryable":true}}"#.utf8))
                }
                // The reply reaches the transcript once the run has finished.
                let messages = started && scenario == .endedBeforeAttach && (!replyAfterAttach || runRequests > 0)
                    ? #"[{"id":"reply-mac","role":"assistant","text":"Hello from the Mac","createdAt":"2026-10-13T10:00:03Z"}]"#
                    : "[]"
                return (200, "application/json", Data("""
                {"id":"chat-progress-lifecycle","workspaceId":"workspace-1","title":"Progress lifecycle","messages":\(messages),"createdAt":"2026-09-14T12:00:00Z","updatedAt":"2026-09-14T12:00:01Z","revision":"revision-\(reads)"}
                """.utf8))
            case "/api/aiden/v1/chats/chat-progress-lifecycle/turns":
                // This phone starts the run itself.
                started = true
                return (202, "application/json", Data(
                    #"{"turnId":"turn-own","streamId":"run-mac","status":"queued","message":{"id":"own-message","role":"user","text":"Hello","createdAt":"2026-10-13T10:00:00Z"}}"#.utf8
                ))
            case "/api/aiden/v1/streams/run-mac/events":
                return (200, "text/event-stream", Data(finishedRun.utf8))
            case "/api/aiden/v1/chats/chat-progress-lifecycle/agents":
                return (200, "application/json", Data(Self.roster(turnId: firstRosterTurnId, revision: 1).utf8))
            case "/api/aiden/v1/chats/chat-progress-lifecycle/progress/events":
                return (AidenChatProgressLifecycleURLProtocol.openEventStreamStatus, "text/event-stream", Data(": keepalive\n\n".utf8))
            case "/api/aiden/v1/chats/chat-progress-lifecycle/runs/current/events":
                runRequests += 1
                guard started else {
                    guard scenario == .previousRunEnded else { return Self.runGone }
                    return (200, "text/event-stream", Data(previousRun.utf8))
                }
                runRequestsSinceStart += 1
                let running = event(1, "run.started", #"{"runId":"run-mac","chatId":"chat-progress-lifecycle","origin":"renderer"}"#)
                    + event(2, "text_delta", #"{"text":"Hello from the Mac"}"#)
                switch scenario {
                case .live, .previousRunEnded:
                    return (AidenChatProgressLifecycleURLProtocol.openEventStreamStatus, "text/event-stream", Data(running.utf8))
                case .registersLate:
                    guard runRequestsSinceStart > 1 else { return Self.runGone }
                    return (AidenChatProgressLifecycleURLProtocol.openEventStreamStatus, "text/event-stream", Data(running.utf8))
                case .endedBeforeAttach:
                    return (200, "text/event-stream", Data(finishedRun.utf8))
                }
            default:
                return nil
            }
        }
    }

    /// `run-mac` as this phone's own stream, restored from the stream cache:
    /// it is still running, and its replay holds the reply, then a tool.
    func restoredOwnRunResponse(_ request: URLRequest) -> (Int, String, Data)? {
        switch request.url!.path {
        case "/api/aiden/v1/streams/run-mac":
            return (200, "application/json", Data(
                #"{"streamId":"run-mac","chatId":"chat-progress-lifecycle","turnId":"turn-own","state":"running","lastSequence":2,"updatedAt":"2026-10-13T10:00:02Z"}"#.utf8
            ))
        case "/api/aiden/v1/streams/run-mac/events":
            let replay = event(1, "text_delta", #"{"text":"Hello from the Mac"}"#)
                + event(2, "tool_started", #"{"toolId":"tool-1","name":"read_file"}"#)
            return (AidenChatProgressLifecycleURLProtocol.openEventStreamStatus, "text/event-stream", Data(replay.utf8))
        default:
            return nil
        }
    }

    private var finishedRun: String {
        event(1, "run.started", #"{"runId":"run-mac","chatId":"chat-progress-lifecycle","origin":"renderer"}"#)
            + event(2, "text_delta", #"{"text":"Hello from the Mac"}"#)
            + event(3, "done", #"{"messageId":"reply-mac"}"#, terminal: true)
            + event(3, "run.ended", #"{"runId":"run-mac","chatId":"chat-progress-lifecycle","state":"done"}"#, terminal: true)
    }

    private var previousRun: String {
        event(1, "run.started", #"{"runId":"run-old","chatId":"chat-progress-lifecycle","origin":"renderer"}"#, streamId: "run-old")
            + event(2, "done", #"{"messageId":"reply-old"}"#, terminal: true, streamId: "run-old")
            + event(2, "run.ended", #"{"runId":"run-old","chatId":"chat-progress-lifecycle","state":"done"}"#, terminal: true, streamId: "run-old")
    }

    private static let runGone = (404, "application/json", Data(
        #"{"error":{"code":"run_gone","message":"This run is no longer available on this computer.","requestId":"r","retryable":false}}"#.utf8
    ))

    private func event(
        _ sequence: Int, _ type: String, _ payload: String, terminal: Bool = false, streamId: String = "run-mac"
    ) -> String {
        "id: \(sequence)\nevent: \(type)\ndata: {\"protocolVersion\":1,\"streamId\":\"\(streamId)\",\"sequence\":\(sequence),\"timestamp\":\"2026-10-13T10:00:00Z\",\"type\":\"\(type)\",\"terminal\":\(terminal),\"payload\":\(payload)}\n\n"
    }
}

private final class AidenProbeDelayRecorder: @unchecked Sendable {
    private let lock = NSLock()
    private var recorded: [Duration] = []
    var values: [Duration] { lock.withLock { recorded } }
    func record(_ delay: Duration) { lock.withLock { recorded.append(delay) } }
    func reset() { lock.withLock { recorded = [] } }
}

final class AidenImageGenerationPlaceholderTests: XCTestCase {
    private func imageStep(
        _ status: AidenAgentStepStatus,
        detail: String? = nil,
        index: Int = 1,
        startedAt: Double = 1_000,
        updatedAt: Double = 2_000,
        toolName: String = "generate_image",
        target: String? = nil
    ) -> AidenAgentStep {
        AidenAgentStep(
            id: "tool-\(index)",
            order: index - 1,
            kind: .tool,
            toolCallId: "call-\(index)",
            toolName: toolName,
            label: "Generate image",
            status: status,
            startedAt: startedAt,
            updatedAt: updatedAt,
            finishedAt: status == .completed ? updatedAt : nil,
            contentOffset: 0,
            durationMs: nil,
            target: target,
            detail: detail,
            lineChanges: nil
        )
    }

    private func timeline(
        _ steps: [AidenAgentStep],
        status: AidenGenerationTimelineStatus = .running
    ) -> AidenGenerationTimeline {
        AidenGenerationTimeline(
            version: 3,
            generationId: "generation-1",
            status: status,
            startedAt: 1_000,
            finishedAt: status == .running ? nil : 9_000,
            steps: steps
        )
    }

    func testRunningCallShowsPlaceholderInItsRequestedShape() {
        let items = AidenImageGenerationPlaceholderState.items(
            timeline([imageStep(.running, detail: "16:9", updatedAt: 4_000)])
        )
        XCTAssertEqual(items, [
            AidenImageGenerationPlaceholderItem(
                id: "call-1",
                aspectRatio: .landscape16x9,
                elapsedAtObservation: 3
            ),
        ])
        XCTAssertEqual(items.first.map { Double($0.aspectRatio.value) } ?? 0, 16.0 / 9.0, accuracy: 1e-9)
    }

    func testMissingOrUnknownShapeFallsBackToSquare() {
        let items = AidenImageGenerationPlaceholderState.items(timeline([
            imageStep(.running, detail: nil, index: 1),
            imageStep(.running, detail: "21:9", index: 2),
        ]))
        XCTAssertEqual(items.map(\.aspectRatio), [.square, .square])
    }

    func testCallsBeforeApprovalOrThatEndedWithoutAnImageShowNoPlaceholder() {
        for status in [AidenAgentStepStatus.pending, .awaitingApproval, .failed, .blocked, .cancelled] {
            XCTAssertEqual(
                AidenImageGenerationPlaceholderState.items(timeline([imageStep(status, detail: "1:1")])),
                [],
                "\(status)"
            )
        }
    }

    func testCompletedCallHoldsUntilTheTurnSettlesThenClears() {
        // The image reaches the phone with the settled message, so a finished
        // call keeps its placeholder while the turn still streams.
        XCTAssertEqual(
            AidenImageGenerationPlaceholderState.items(timeline([imageStep(.completed, detail: "3:4")])).map(\.aspectRatio),
            [.portrait3x4]
        )
        for status in [AidenGenerationTimelineStatus.completed, .failed, .cancelled] {
            XCTAssertEqual(
                AidenImageGenerationPlaceholderState.items(timeline([imageStep(.completed)], status: status)),
                []
            )
        }
        XCTAssertEqual(AidenImageGenerationPlaceholderState.items(nil), [])
    }

    func testOtherToolsNeverShowAPlaceholder() {
        let step = AidenAgentStep(
            id: "tool-1", order: 0, kind: .tool, toolCallId: "call-1", toolName: "display_image",
            label: "Display image", status: .running, startedAt: 1_000, updatedAt: 1_000, finishedAt: nil,
            contentOffset: 0, durationMs: nil, target: nil, detail: "16:9", lineChanges: nil
        )
        XCTAssertEqual(AidenImageGenerationPlaceholderState.items(timeline([step])), [])
    }

    private func armed(after timelines: [AidenGenerationTimeline]) -> Set<String> {
        timelines.reduce(into: Set<String>()) { armed, timeline in
            armed = AidenImageGenerationPlaceholderState.armedArrivalReveals(armed, after: timeline)
        }
    }

    func testArrivalRevealIsArmedOnlyWhenAGenerateImageCallCompletes() {
        XCTAssertEqual(armed(after: [timeline([imageStep(.running)])]), [])
        XCTAssertEqual(
            armed(after: [timeline([imageStep(.running)]), timeline([imageStep(.completed)])]),
            ["generation-1"]
        )
        // A phone that joins after the call finished still reveals the image.
        XCTAssertEqual(armed(after: [timeline([imageStep(.completed)], status: .completed)]), ["generation-1"])
    }

    func testFailedOrCancelledCallsNeverArmTheReveal() {
        for status in [AidenAgentStepStatus.failed, .blocked, .cancelled, .awaitingApproval] {
            XCTAssertEqual(
                armed(after: [timeline([imageStep(.running)]), timeline([imageStep(status)], status: .failed)]),
                [],
                "\(status)"
            )
        }
        // Another generation's armed reveal survives an unrelated failed turn.
        let other = AidenImageGenerationPlaceholderState.armedArrivalReveals(
            ["generation-0"],
            after: timeline([imageStep(.failed)], status: .failed)
        )
        XCTAssertEqual(other, ["generation-0"])
    }

    private func image(_ id: String, call: String? = nil) -> AidenMessageAttachment {
        AidenMessageAttachment(id: id, name: "\(id).png", mimeType: "image/png", kind: .image, size: 10, toolCallId: call)
    }

    private func settledMessage(
        steps: [AidenAgentStep],
        attachments: [AidenMessageAttachment],
        visuals: [AidenChatVisual]? = nil
    ) -> AidenChatMessage {
        AidenChatMessage(
            id: "assistant-1",
            role: .assistant,
            text: "Here it is.",
            attachments: attachments,
            visuals: visuals,
            timeline: timeline(steps, status: .completed),
            createdAt: Date(timeIntervalSince1970: 9)
        )
    }

    func testOnlyTheGeneratedImageRevealsNotVisualSnapshots() {
        let snapshot = image("visual-snapshot_chart")
        let namedSnapshot = image("chart-png")
        let message = settledMessage(
            steps: [imageStep(.completed)],
            attachments: [snapshot, namedSnapshot, image("generated")],
            visuals: [AidenChatVisual(id: "ui-1", kind: .ui, title: "Chart", snapshotAttachmentId: "chart-png")]
        )
        XCTAssertEqual(AidenImageGenerationPlaceholderState.arrivalRevealAttachmentID(in: message), "generated")
    }

    func testDisplayImageResultsAndFailedCallsDoNotReveal() {
        // Attachments carry no tool association, so a turn that also displayed
        // an image cannot single out the generated one: nothing reveals.
        let mixed = settledMessage(
            steps: [imageStep(.completed, index: 1), imageStep(.completed, index: 2, toolName: "display_image")],
            attachments: [image("shown"), image("generated")]
        )
        XCTAssertNil(AidenImageGenerationPlaceholderState.arrivalRevealAttachmentID(in: mixed))
        let displayOnly = settledMessage(
            steps: [imageStep(.completed, toolName: "display_image")],
            attachments: [image("shown")]
        )
        XCTAssertNil(AidenImageGenerationPlaceholderState.arrivalRevealAttachmentID(in: displayOnly))
        let failed = settledMessage(steps: [imageStep(.failed)], attachments: [image("other")])
        XCTAssertNil(AidenImageGenerationPlaceholderState.arrivalRevealAttachmentID(in: failed))
    }

    func testImagesThatNameTheirStepRevealOnlyTheGeneratedOne() {
        // Revision 44: each image names its call, so the generated image is
        // found even after a shared image and beside a displayed one.
        let placed = settledMessage(
            steps: [
                imageStep(.completed, index: 1, toolName: "share_image"),
                imageStep(.completed, index: 2),
                imageStep(.completed, index: 3, toolName: "display_image"),
            ],
            attachments: [image("shared_a", call: "call-1"), image("generated", call: "call-2"), image("shown", call: "call-3")]
        )
        XCTAssertEqual(AidenImageGenerationPlaceholderState.arrivalRevealAttachmentID(in: placed), "generated")
        // A placed reply whose generated image never arrived reveals nothing.
        let missing = settledMessage(
            steps: [imageStep(.completed, index: 1, toolName: "share_image"), imageStep(.completed, index: 2)],
            attachments: [image("shared_a", call: "call-1")]
        )
        XCTAssertNil(AidenImageGenerationPlaceholderState.arrivalRevealAttachmentID(in: missing))
    }

    func testElapsedTimeUsesHostTimestampsNotThePhoneClock() {
        // Started at 1s host time; the newest host time in the timeline is 13s,
        // so the call has run 12s whatever the phone's clock says.
        let items = AidenImageGenerationPlaceholderState.items(timeline([
            imageStep(.running, index: 1, startedAt: 1_000, updatedAt: 3_000),
            AidenAgentStep(
                id: "tool-2", order: 1, kind: .tool, toolCallId: "call-2", toolName: "read_file",
                label: "Read", status: .running, startedAt: 13_000, updatedAt: 13_000, finishedAt: nil,
                contentOffset: 0, durationMs: nil, target: nil, detail: nil, lineChanges: nil
            ),
        ]))
        XCTAssertEqual(items.map(\.elapsedAtObservation), [12])
        // A step stamped after the newest host time never goes negative.
        let skewed = AidenImageGenerationPlaceholderState.items(
            timeline([imageStep(.running, startedAt: 5_000, updatedAt: 5_000)])
        )
        XCTAssertEqual(skewed.map(\.elapsedAtObservation), [0])
    }

    func testCaptionNamesTheModelWhenTheHostSendsAValidTarget() {
        let item = AidenImageGenerationPlaceholderState.items(timeline([
            imageStep(.running, target: "openrouter/google/gemini-2.5-flash-image"),
        ])).first
        XCTAssertEqual(
            AidenImagePlaceholderSpec.caption(elapsed: 12, model: item?.model),
            "Generating · 12s · OpenRouter · google/gemini-2.5-flash-image"
        )
        XCTAssertEqual(
            AidenImagePlaceholderSpec.caption(elapsed: 65, model: AidenImageGenerationModelLabel(target: "fal/fal-ai/flux")),
            "Still generating · 1m 05s · fal · fal-ai/flux"
        )
        for target in [nil, "", "no-slash", "/model", "replicate/", String(repeating: "a", count: 200) + "/m", "fal/x\ny"] {
            XCTAssertNil(AidenImageGenerationModelLabel(target: target), String(describing: target))
        }
        XCTAssertEqual(AidenImagePlaceholderSpec.caption(elapsed: 12, model: nil), "Generating · 12s")
    }

    func testLensPhaseStaysContinuousWhenThePassSlowsAtOneMinute() {
        let before = AidenImagePlaceholderSpec.phase(elapsed: 60 - 1e-6)
        let after = AidenImagePlaceholderSpec.phase(elapsed: 60 + 1e-6)
        XCTAssertEqual(before, after, accuracy: 1e-4)
        // Each regime still completes one pass per its own period.
        XCTAssertEqual(AidenImagePlaceholderSpec.phase(elapsed: 1.4), 0.5, accuracy: 1e-9)
        let advance = AidenImagePlaceholderSpec.phase(elapsed: 72.6) - AidenImagePlaceholderSpec.phase(elapsed: 70)
        XCTAssertEqual(advance - advance.rounded(.down), 0.5, accuracy: 1e-9)
        XCTAssertEqual(AidenImagePlaceholderSpec.phase(elapsed: -5), 0)
    }

    func testReduceMotionAndLowPowerHoldTheStillPose() {
        XCTAssertEqual(AidenImagePlaceholderMotion.resolve(reduceMotion: false, lowPowerMode: false), .animated)
        XCTAssertEqual(AidenImagePlaceholderMotion.resolve(reduceMotion: true, lowPowerMode: false), .still)
        XCTAssertEqual(AidenImagePlaceholderMotion.resolve(reduceMotion: false, lowPowerMode: true), .still)
        // The still lens rests around 40% of the placeholder.
        let height: CGFloat = 100
        let lensCenter = AidenImagePlaceholderSpec.stillLensTop(height: height)
            + height * AidenImagePlaceholderSpec.lensHeightFraction / 2
        XCTAssertEqual(Double(lensCenter / height), 0.4, accuracy: 0.05)
    }

    func testLensTravelsTopToBottomThenRests() {
        let height: CGFloat = 200
        let lens = height * AidenImagePlaceholderSpec.lensHeightFraction
        XCTAssertEqual(AidenImagePlaceholderSpec.lensTop(progress: AidenImagePlaceholderSpec.lensProgress(phase: 0), height: height), -lens)
        XCTAssertEqual(AidenImagePlaceholderSpec.lensTop(progress: AidenImagePlaceholderSpec.lensProgress(phase: 0.78), height: height), height)
        XCTAssertEqual(AidenImagePlaceholderSpec.lensProgress(phase: 0.9), 1)
        let early = AidenImagePlaceholderSpec.lensProgress(phase: 0.2)
        let late = AidenImagePlaceholderSpec.lensProgress(phase: 0.6)
        XCTAssertLessThan(early, late)
        // Eases in: the first fifth of the travel covers less than a fifth of the distance.
        XCTAssertLessThan(AidenImagePlaceholderSpec.lensProgress(phase: 0.78 * 0.2), 0.2)
    }

    func testLongRunsSlowDownAndSayStillGenerating() {
        XCTAssertEqual(AidenImagePlaceholderSpec.caption(elapsed: 12.7), "Generating · 12s")
        XCTAssertEqual(AidenImagePlaceholderSpec.caption(elapsed: -3), "Generating · 0s")
        XCTAssertEqual(AidenImagePlaceholderSpec.caption(elapsed: 72), "Still generating · 1m 12s")
        XCTAssertEqual(AidenImagePlaceholderSpec.caption(elapsed: 65), "Still generating · 1m 05s")
        XCTAssertEqual(AidenImagePlaceholderSpec.period(elapsed: 59), 2.8)
        XCTAssertEqual(AidenImagePlaceholderSpec.period(elapsed: 60), 5.2)
    }

    func testGenerateImageActivityLineNamesTheShape() {
        XCTAssertEqual(AidenAgentActivityPresentation.line(for: imageStep(.running, detail: "16:9")), "Generating image 16:9")
        XCTAssertEqual(AidenAgentActivityPresentation.line(for: imageStep(.completed)), "Generated image")
    }
}

@MainActor
final class AidenMessageVisualSnapshotLayoutTests: XCTestCase {
    private static let snapshotColor = UIColor(red: 1, green: 0, blue: 0, alpha: 1)

    private func solidImage(_ color: UIColor, size: CGSize, png: Bool) -> Data {
        let format = UIGraphicsImageRendererFormat()
        format.scale = 1
        format.opaque = true
        let image = UIGraphicsImageRenderer(size: size, format: format).image { context in
            color.setFill()
            context.fill(CGRect(origin: .zero, size: size))
        }
        return png ? image.pngData()! : image.jpegData(compressionQuality: 0.9)!
    }

    /// Rows of the rendered message that show the snapshot's solid colour.
    private func snapshotRowCount(in image: UIImage) -> Int {
        guard let cgImage = image.cgImage,
              let data = cgImage.dataProvider?.data,
              let bytes = CFDataGetBytePtr(data)
        else { return 0 }
        let bytesPerPixel = cgImage.bitsPerPixel / 8
        let x = 40
        var rows = 0
        for y in 0..<cgImage.height {
            let offset = y * cgImage.bytesPerRow + x * bytesPerPixel
            // BGRA or RGBA: either way a pure red pixel has one channel high and two low.
            let channels = [bytes[offset], bytes[offset + 1], bytes[offset + 2]]
            if channels.filter({ $0 > 220 }).count == 1, channels.filter({ $0 < 35 }).count == 2,
               (cgImage.bitmapInfo.contains(.byteOrder32Little) ? channels[2] : channels[0]) > 220 {
                rows += 1
            }
        }
        return rows
    }

    func testVisualSnapshotKeepsItsHeightAlongsideAnImageDeck() async throws {
        let snapshotData = solidImage(Self.snapshotColor, size: CGSize(width: 400, height: 300), png: true)
        let frameData = solidImage(.systemBlue, size: CGSize(width: 640, height: 360), png: false)
        let snapshot = AidenMessageAttachment(
            id: "visual-snapshot_\(String(repeating: "5", count: 64))",
            name: "Shipped.png", mimeType: "image/png", kind: .image, size: snapshotData.count
        )
        let frames = (1...3).map { index in
            AidenMessageAttachment(
                id: "frame-\(index)", name: "frame-\(index).jpg", mimeType: "image/jpeg",
                kind: .image, size: frameData.count
            )
        }
        // The reply drew its visual mid-run: a tool step, then the closing text.
        let opening = "Rendered the stills and a summary."
        let timeline = try JSONDecoder().decode(AidenGenerationTimeline.self, from: Data(
            #"{"version":3,"generationId":"g","status":"completed","startedAt":1000,"finishedAt":2000,"steps":[{"id":"tool-1","order":0,"kind":"tool","toolCallId":"call-1","toolName":"render_ui","label":"Draw visual","status":"completed","startedAt":1000,"updatedAt":1100,"finishedAt":1100,"contentOffset":\#(opening.count)}]}"#.utf8
        ))
        let message = AidenChatMessage(
            id: "m", role: .assistant, text: opening + "Here is what changed.",
            attachments: frames + [snapshot],
            visuals: [AidenChatVisual(id: "ui-1", kind: .ui, title: "What shipped", toolCallId: "call-1", snapshotAttachmentId: snapshot.id)],
            timeline: timeline,
            createdAt: Date()
        )
        let width: CGFloat = 390
        let view = ScrollView {
            AidenMessageView(
                message: message,
                presentationStyle: .workspace,
                loadAttachmentImage: { $0.id == snapshot.id ? snapshotData : frameData }
            )
            .padding(.horizontal, 16)
        }
        .environment(AidenHapticCenter())
        let host = UIHostingController(rootView: view)
        // Drawn at `width` whatever the screen's insets, which a window narrower
        // than the screen still takes (84 pt on the right of an open iPhone Duo).
        host.safeAreaRegions = []
        // Host in the app's scene. A window that belongs to no scene can take a
        // layout pass whose thumbnail loads never reach the screen, leaving the
        // spinners in place however long the test waits.
        let scene = try XCTUnwrap(UIApplication.shared.connectedScenes.compactMap { $0 as? UIWindowScene }.first)
        let window = UIWindow(windowScene: scene)
        window.frame = CGRect(x: 0, y: 0, width: width, height: 2000)
        window.rootViewController = host
        window.makeKeyAndVisible()
        defer { window.isHidden = true }

        // The snapshot and the deck cards decode asynchronously, each behind a
        // spinner. Measure once every spinner has given way to its image, so a
        // slow load is never mistaken for a squeezed snapshot.
        func isLoading(_ view: UIView) -> Bool {
            view is UIActivityIndicatorView || view.subviews.contains(where: isLoading)
        }
        window.layoutIfNeeded()
        XCTAssertTrue(isLoading(window), "the first pass shows the attachments loading")
        let deadline = ContinuousClock.now + .seconds(5)
        while isLoading(window), ContinuousClock.now < deadline {
            try await Task.sleep(for: .milliseconds(20))
        }
        XCTAssertFalse(isLoading(window), "the snapshot and the image deck never finished loading")

        // The snapshot draws edge to edge at its own 4:3 shape.
        let expectedHeight = Int(((width - 32) * 3 / 4).rounded())
        let format = UIGraphicsImageRendererFormat()
        format.scale = 1
        window.layoutIfNeeded()
        let rendered = UIGraphicsImageRenderer(bounds: window.bounds, format: format).image { context in
            window.layer.render(in: context.cgContext)
        }
        XCTAssertEqual(snapshotRowCount(in: rendered), expectedHeight, accuracy: 3, "the snapshot was squeezed instead of drawn at its own height")
    }
}

/// Cold launch shows what this iPhone saved instead of an empty Home while
/// the Mac is still being reached.
@MainActor
final class AidenCacheFirstHomeTests: XCTestCase {
    private let instanceId = "instance-cache-first"

    private func workspace(_ id: String, name: String) -> AidenWorkspace {
        let base = Date(timeIntervalSince1970: 1_787_000_000)
        return AidenWorkspace(
            id: id,
            name: name,
            permission: .ask,
            hasFolder: true,
            isManagedWorktree: false,
            branchName: nil,
            repositoryName: nil,
            git: nil,
            createdAt: base,
            updatedAt: base.addingTimeInterval(10),
            revision: "\(id)-r1"
        )
    }

    private func chat(_ id: String, workspaceId: String, updatedAt: TimeInterval) -> AidenChat {
        AidenChat(
            id: id,
            workspaceId: workspaceId,
            title: "Chat \(id)",
            providerId: nil,
            modelId: nil,
            messages: [
                AidenChatMessage(
                    id: "\(id)-message",
                    role: .user,
                    text: "Hello",
                    createdAt: Date(timeIntervalSince1970: 1_787_100_000)
                ),
            ],
            createdAt: Date(timeIntervalSince1970: 1_787_100_000),
            updatedAt: Date(timeIntervalSince1970: updatedAt),
            revision: "revision-1"
        )
    }

    private func makeCache() -> (AidenChatCache, URL) {
        let root = FileManager.default.temporaryDirectory.appending(path: "aiden-cache-first-\(UUID())")
        return (AidenChatCache(root: root, legacyRoots: []), root)
    }

    /// A paired installation whose Mac cannot be reached: every client the
    /// coordinator builds fails, as an offline network would.
    private func makeUnreachableCoordinator(cache: AidenChatCache) throws -> AidenRemoteCoordinator {
        let store = AidenInstallationStore(keychain: AidenCacheFirstMemoryKeychain())
        _ = try store.savePairing(
            AidenRemoteContractFixture.PairingExchange(
                protocolVersion: 1,
                instanceId: instanceId,
                deviceId: "device-cache-first",
                credential: "credential-cache-first",
                capabilities: [.serverRead, .workspaceRead, .chatRead, .chatWrite],
                endpoint: URL(string: "https://aiden.test/api/aiden/v1")!,
                serverSpkiSha256: "sha256/AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA="
            ),
            trust: AidenRemoteContractFixture.PairingTrust(mode: .system),
            name: "Cache First Mac"
        )
        // What an earlier successful connection left on the installation.
        let server = try AidenRemoteJSONDecoder.decode(AidenServer.self, from: Data("""
        {"protocolVersion":1,"instanceId":"\(instanceId)","name":"Cache First Mac",
        "appVersion":"1.0.0","capabilities":["server:read","workspace:read","chat:read","chat:write"],
        "serverCapabilities":["server:read","workspace:read","chat:read","chat:write"],
        "connectionMode":"lan","serverTime":"2026-10-16T07:00:00.000Z"}
        """.utf8))
        try store.updateServer(server)
        return AidenRemoteCoordinator(
            installationStore: store,
            chatCache: cache,
            clientFactory: { _, _ in throw URLError(.notConnectedToInternet) }
        )
    }

    func testSavedWorkspaceListSurvivesRelaunchUntilPurged() async throws {
        let (cache, root) = makeCache()
        defer { try? FileManager.default.removeItem(at: root) }
        let saved = [workspace("alpha", name: "Alpha"), workspace("beta", name: "Beta")]

        let accepted = await cache.saveWorkspaces(saved, instanceId: instanceId, writeToken: cache.reserveChatWrite())
        XCTAssertTrue(accepted)
        let relaunched = AidenChatCache(root: root, legacyRoots: [])
        let restored = await relaunched.loadWorkspaces(instanceId: instanceId)
        XCTAssertEqual(restored, saved)
        let otherMac = await relaunched.loadWorkspaces(instanceId: "another-instance")
        XCTAssertNil(otherMac)

        await relaunched.purge(instanceId: instanceId)
        let afterPurge = AidenChatCache(root: root, legacyRoots: [])
        let purged = await afterPurge.loadWorkspaces(instanceId: instanceId)
        XCTAssertNil(purged)
    }

    func testWorkspaceListWritesReservedBeforeAPurgeOrANewerWriteLose() async throws {
        let (cache, root) = makeCache()
        defer { try? FileManager.default.removeItem(at: root) }
        let older = cache.reserveChatWrite()
        let newer = cache.reserveChatWrite()
        let current = await cache.saveWorkspaces([workspace("new", name: "New")], instanceId: instanceId, writeToken: newer)
        XCTAssertTrue(current)
        let stale = await cache.saveWorkspaces([workspace("old", name: "Old")], instanceId: instanceId, writeToken: older)
        XCTAssertFalse(stale)
        let kept = await cache.loadWorkspaces(instanceId: instanceId)
        XCTAssertEqual(kept?.map(\.id), ["new"])

        let reservedBeforePurge = cache.reserveChatWrite()
        await cache.purge(instanceId: instanceId)
        let late = await cache.saveWorkspaces(
            [workspace("revoked", name: "Revoked")],
            instanceId: instanceId,
            writeToken: reservedBeforePurge
        )
        XCTAssertFalse(late)
        let relaunched = AidenChatCache(root: root, legacyRoots: [])
        let afterPurge = await relaunched.loadWorkspaces(instanceId: instanceId)
        XCTAssertNil(afterPurge)
    }

    func testUnreachableMacStillShowsSavedWorkspaces() async throws {
        let (cache, root) = makeCache()
        defer { try? FileManager.default.removeItem(at: root) }
        let saved = [workspace("alpha", name: "Alpha")]
        _ = await cache.saveWorkspaces(saved, instanceId: instanceId, writeToken: cache.reserveChatWrite())
        let coordinator = try makeUnreachableCoordinator(cache: cache)

        await coordinator.start()

        guard case .offline = coordinator.connectionState else {
            return XCTFail("Expected offline, got \(coordinator.connectionState)")
        }
        XCTAssertEqual(coordinator.workspaces, saved)
    }

    func testHomeShowsSavedRecentsBeforeTheMacAnswers() async throws {
        let (cache, root) = makeCache()
        defer { try? FileManager.default.removeItem(at: root) }
        let rows = [
            AidenChatSummary(chat: chat("newer", workspaceId: "alpha", updatedAt: 1_787_100_020)),
            AidenChatSummary(chat: chat("older", workspaceId: "alpha", updatedAt: 1_787_100_010)),
        ]
        _ = try await cache.saveChatSummaries(
            .init(summaries: rows, nextCursor: nil),
            instanceId: instanceId,
            writeToken: cache.reserveChatWrite()
        )
        let coordinator = try makeUnreachableCoordinator(cache: cache)
        XCTAssertEqual(coordinator.connectionState, .connecting)
        let home = AidenHomeModel(chatCache: cache)

        await home.load(coordinator: coordinator)

        XCTAssertEqual(home.chats.map(\.id), ["newer", "older"])
    }

    func testPrefetchedTranscriptKeepsTheMacsUnreadAndAttentionState() async throws {
        let (cache, root) = makeCache()
        defer { try? FileManager.default.removeItem(at: root) }
        var row = AidenChatSummary(chat: chat("waiting", workspaceId: "alpha", updatedAt: 1_787_100_020))
        row.unread = true
        row.lastRunFailed = true
        row.rowState = .needsApproval
        _ = try await cache.saveChatSummaries(
            .init(summaries: [row], nextCursor: nil),
            instanceId: instanceId,
            writeToken: cache.reserveChatWrite()
        )
        var fetched = chat("waiting", workspaceId: "alpha", updatedAt: 1_787_100_030)
        fetched.revision = "revision-2"

        _ = try await cache.saveFetchedChat(fetched, instanceId: instanceId, writeToken: cache.reserveChatWrite(), updatesSummary: false)

        let reopened = AidenChatCache(root: root, legacyRoots: [])
        let summaries = await reopened.loadChatSummaries(instanceId: instanceId)
        let saved = try XCTUnwrap(summaries?.summaries.first { $0.id == "waiting" })
        XCTAssertTrue(saved.unread)
        XCTAssertTrue(saved.showsFailed)
        XCTAssertEqual(saved.rowState, .needsApproval)
        let transcript = await reopened.loadChat(instanceId: instanceId, chatId: "waiting")
        XCTAssertEqual(transcript?.revision, "revision-2")
    }

    func testOpeningAFailedUnreadRowClearsFailedWithTheDot() {
        let (cache, root) = makeCache()
        defer { try? FileManager.default.removeItem(at: root) }
        var failed = AidenChatSummary(chat: chat("failed", workspaceId: "alpha", updatedAt: 1_787_100_020))
        failed.unread = true
        failed.lastRunFailed = true
        let home = AidenHomeModel(chatCache: cache)
        home.chats = [failed]
        XCTAssertTrue(home.chats[0].showsFailed)

        home.markViewed(chatID: "failed")

        XCTAssertFalse(home.chats[0].unread)
        XCTAssertFalse(home.chats[0].showsFailed)
    }

    func testSwitchingToAnUnsavedMacShowsSkeletonsNotTheLastMacsEmptyState() async throws {
        let (cache, root) = makeCache()
        defer { try? FileManager.default.removeItem(at: root) }
        let coordinator = try makeUnreachableCoordinator(cache: cache)
        let home = AidenHomeModel(chatCache: cache)
        // The previous Mac answered with no chats.
        home.chatListLoadState = .loaded

        let inbox = AidenUnifiedInboxStore(coordinator: coordinator)
        XCTAssertNotEqual(inbox.listState, .noChats, "The Inbox said it was empty before the Mac was reached")
        inbox.start()
        defer { inbox.stop() }

        await home.load(coordinator: coordinator)

        XCTAssertTrue(home.chats.isEmpty)
        // While this Mac is still being reached, nothing has said it is empty.
        XCTAssertNotEqual(home.chatListLoadState, .loaded)
        XCTAssertNotEqual(inbox.listState, .noChats, "The Inbox says there are no chats on a Mac it hasn't reached")
    }

    func testOpeningASavedRecentUsesItsTranscriptWithoutTheNetwork() async throws {
        let (cache, root) = makeCache()
        defer { try? FileManager.default.removeItem(at: root) }
        let saved = chat("saved", workspaceId: "alpha", updatedAt: 1_787_100_020)
        _ = try await cache.saveChat(saved, instanceId: instanceId, writeToken: cache.reserveChatWrite())
        let home = AidenHomeModel(chatCache: cache)

        let opened = await home.cachedWorkspaceChat(id: "saved", workspaceId: "alpha", instanceId: instanceId)
        XCTAssertEqual(opened?.messages.map(\.id), ["saved-message"])
        let movedWorkspace = await home.cachedWorkspaceChat(id: "saved", workspaceId: "beta", instanceId: instanceId)
        XCTAssertNil(movedWorkspace)
    }
}

private final class AidenCacheFirstMemoryKeychain: KeychainStoring {
    private var values: [String: String] = [:]

    func save(_ value: String, forKey key: KeychainStore.Key) throws { values[key.rawValue] = value }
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

/// The Mac's side of one chat for the Agent Slider tests: before any turn the
/// shared fixture answers; after one, the chat carries the turns and the
/// selection the Mac keeps. Like the host, it saves a turn's level only when
/// the turn asks with `saveSelection` and names both ids. Otherwise it keeps
/// the turn's model, and the chat's level only while the model is unchanged.
private final class AidenAgentSliderHostChat: Sendable {
    private struct State {
        var base: [String: Any]?
        var turns = 0
        var edits = 0
        var providerId: String?
        var modelId: String?
        var thinkingLevel: String?
        var messages: [[String: Any]] = []
    }
    private let state = Mutex<State?>(nil)

    func start(from chat: AidenChat) {
        let encoder = JSONEncoder()
        encoder.dateEncodingStrategy = .iso8601
        let base = (try? encoder.encode(chat)).flatMap { try? JSONSerialization.jsonObject(with: $0) } as? [String: Any]
        state.withLock {
            $0 = State(base: base, providerId: chat.providerId, modelId: chat.modelId, thinkingLevel: chat.thinkingLevel)
        }
    }

    /// Runs a turn and returns the id of the message it made.
    @discardableResult
    func accept(_ body: Data?) -> String {
        let turn = body.flatMap { try? JSONSerialization.jsonObject(with: $0) } as? [String: Any] ?? [:]
        let providerId = turn["providerId"] as? String
        let modelId = turn["modelId"] as? String
        return state.withLock { state in
            guard var current = state else { return "" }
            current.turns += 1
            if turn["saveSelection"] as? Bool == true, let providerId, let modelId {
                current.providerId = providerId
                current.modelId = modelId
                current.thinkingLevel = turn["thinkingLevel"] as? String
            } else if let providerId, let modelId {
                if providerId != current.providerId || modelId != current.modelId { current.thinkingLevel = nil }
                current.providerId = providerId
                current.modelId = modelId
            }
            current.messages.append([
                "id": "host-message-\(current.turns)", "role": "user",
                "text": turn["text"] as? String ?? "", "createdAt": "2026-11-24T12:00:0\(current.turns)Z",
            ])
            state = current
            return "host-message-\(current.turns)"
        }
    }

    /// The person picks a level for the chat on the Mac.
    func pickLevelOnMac(_ level: String?) {
        state.withLock { state in
            state?.thinkingLevel = level
            state?.edits += 1
        }
    }

    func chatJSON() -> Data? {
        state.withLock { state in
            guard let state, state.turns > 0, var chat = state.base else { return nil }
            chat["messages"] = state.messages
            chat["providerId"] = state.providerId
            chat["modelId"] = state.modelId
            chat["thinkingLevel"] = state.thinkingLevel
            chat["revision"] = "host-revision-\(state.turns)-\(state.edits)"
            chat["updatedAt"] = "2026-11-24T12:00:0\(state.turns + state.edits)Z"
            return try? JSONSerialization.data(withJSONObject: chat)
        }
    }
}

/// Records each turn start's Idempotency-Key and body.
private final class AidenRecordedTurnStarts: @unchecked Sendable {
    private let lock = NSLock()
    private var recorded: [(key: String?, body: Data?)] = []
    var values: [(key: String?, body: Data?)] { lock.withLock { recorded } }
    var count: Int { lock.withLock { recorded.count } }

    /// Returns how many turn starts have been recorded, this one included.
    @discardableResult
    func record(_ request: URLRequest) -> Int {
        var body = request.httpBody
        if body == nil, let stream = request.httpBodyStream {
            stream.open(); defer { stream.close() }
            var bytes = [UInt8](repeating: 0, count: 4096)
            var data = Data()
            while stream.hasBytesAvailable {
                let count = stream.read(&bytes, maxLength: bytes.count)
                if count <= 0 { break }
                data.append(contentsOf: bytes.prefix(count))
            }
            body = data
        }
        return lock.withLock {
            recorded.append((request.value(forHTTPHeaderField: "Idempotency-Key"), body))
            return recorded.count
        }
    }
}

/// A sleep that records what it was asked to wait and returns only when released.
private final class AidenRecordedAuthorizations: @unchecked Sendable {
    private let lock = NSLock()
    private var recorded: [String?] = []
    var values: [String?] { lock.withLock { recorded } }
    func record(_ value: String?) { lock.withLock { recorded.append(value) } }
}

private final class AidenGatedSleep: @unchecked Sendable {
    private let lock = NSLock()
    private var durations: [Duration] = []
    private var waiter: CheckedContinuation<Void, Never>?
    var requested: [Duration] { lock.withLock { durations } }

    func sleep(_ duration: Duration) async throws {
        await withCheckedContinuation { continuation in
            lock.withLock {
                durations.append(duration)
                waiter = continuation
            }
        }
    }

    func release() {
        let continuation = lock.withLock { () -> CheckedContinuation<Void, Never>? in
            defer { waiter = nil }
            return waiter
        }
        continuation?.resume()
    }
}

/// The real card's owner and lifecycle, with a controlled download handoff.
@MainActor
final class AidenBrowserRecordingOwnershipTests: XCTestCase {
    private let recording = AidenBrowserRecordingRecap(
        id: "recording-0f1e2d3c-4b5a-4678-9abc-def012345678", mimeType: .mp4, durationMs: 1000, sizeBytes: 40
    )
    private let video = Data([0, 0, 0, 24, 0x66, 0x74, 0x79, 0x70] + Array(repeating: UInt8(7), count: 32))
    private var root: URL!

    override func setUp() {
        root = FileManager.default.temporaryDirectory.appending(path: "recording-ownership-\(UUID())")
    }

    override func tearDown() {
        try? FileManager.default.removeItem(at: root)
    }

    private func save() throws -> URL { try AidenBrowserRecordingFile.write(video, for: recording, in: root) }

    private func waitUntil(_ message: String, _ condition: () -> Bool) async throws {
        let deadline = ContinuousClock.now + .seconds(5)
        while !condition(), ContinuousClock.now < deadline { try await Task.sleep(for: .milliseconds(10)) }
        XCTAssertTrue(condition(), message)
    }

    private func host(_ presentation: AidenRecordingTestPresentation) throws -> (UIWindow, UIHostingController<AidenRecordingTestCard>) {
        let host = UIHostingController(rootView: AidenRecordingTestCard(presentation: presentation, recording: recording))
        let scene = try XCTUnwrap(UIApplication.shared.connectedScenes.compactMap { $0 as? UIWindowScene }.first)
        let window = UIWindow(windowScene: scene)
        window.frame = CGRect(x: 0, y: 0, width: 393, height: 852)
        window.rootViewController = host
        window.makeKeyAndVisible()
        window.layoutIfNeeded()
        return (window, host)
    }

    func testNavigationAfterDeliveryBeforePlayerPresentationReleasesFile() async throws {
        let other = try save()
        let presentation = AidenRecordingTestPresentation()
        let (window, host) = try host(presentation)
        defer { window.isHidden = true }
        try await waitUntil("card appeared") { presentation.appeared }
        let file = try save()
        // No suspension in this load: Ready and navigation happen on the same
        // main-actor turn, before SwiftUI can present the full-screen player.
        await presentation.state.play(recording, using: { _ in .ready(file) })
        presentation.visible = false
        try await waitUntil("card disposal releases its delivered file") { !FileManager.default.fileExists(atPath: file.path) }
        XCTAssertNil(host.presentedViewController)
        XCTAssertEqual(try Data(contentsOf: other), video)
    }

    func testNavigationDuringLoadRejectsLateFileEvenAfterCardReappears() async throws {
        let other = try save()
        let gate = AidenRecordingTestLoad()
        let presentation = AidenRecordingTestPresentation()
        let (window, host) = try host(presentation)
        defer { window.isHidden = true }
        try await waitUntil("card appeared") { presentation.appeared }
        let play = Task { await presentation.state.play(recording, using: { _ in await gate.load() }) }
        try await waitUntil("download started") { gate.continuation != nil }
        presentation.visible = false
        try await waitUntil("actual card onDisappear ended its pending Play") { !presentation.state.isLoading }
        presentation.appeared = false
        presentation.visible = true
        try await waitUntil("card reappeared") { presentation.appeared }
        let file = try save()
        gate.continuation?.resume(returning: .ready(file))
        await play.value
        XCTAssertFalse(FileManager.default.fileExists(atPath: file.path), "the old generation cannot adopt into a reactivated card")
        XCTAssertNil(presentation.state.playback)
        XCTAssertNil(host.presentedViewController)
        XCTAssertEqual(try Data(contentsOf: other), video)
    }

    func testPresentedPlayerSurvivesUntilDismissalThenDeletesOnlyItsFile() async throws {
        let other = try save()
        let presentation = AidenRecordingTestPresentation()
        let (window, host) = try host(presentation)
        defer { window.isHidden = true }
        try await waitUntil("card appeared") { presentation.appeared }
        let file = try save()
        await presentation.state.play(recording, using: { _ in .ready(file) })
        try await waitUntil("full-screen player appeared") {
            host.presentedViewController != nil && host.presentedViewController?.isBeingPresented == false
        }
        XCTAssertEqual(try Data(contentsOf: file), video, "the player still owns its video")
        host.dismiss(animated: false)
        try await waitUntil("actual player disappearance removes its file") { !FileManager.default.fileExists(atPath: file.path) }
        XCTAssertEqual(try Data(contentsOf: other), video)
        presentation.visible = false
        try await waitUntil("card disappeared") { !presentation.appeared }
        XCTAssertEqual(try Data(contentsOf: other), video, "dismissal followed by disposal remains local to one Play")
    }

    func testReplacementAndRepeatedReleasePreserveTheNewPlayer() async throws {
        let other = try save()
        let state = AidenBrowserRecordingCardState()
        let first = try save()
        let next = try save()
        await state.play(recording, using: { _ in .ready(first) })
        await state.play(recording, using: { _ in .ready(next) })
        XCTAssertFalse(FileManager.default.fileExists(atPath: first.path))
        XCTAssertEqual(try Data(contentsOf: next), video)
        state.release(first) // The replaced player's disappearance can arrive later.
        XCTAssertEqual(state.playback?.url, next)
        XCTAssertEqual(try Data(contentsOf: next), video)
        state.release(next)
        state.release(next)
        state.dispose()
        XCTAssertFalse(FileManager.default.fileExists(atPath: next.path))
        XCTAssertEqual(try Data(contentsOf: other), video)
    }

    func testRecordingReplacementRejectsPendingDelivery() async throws {
        let other = try save()
        let gate = AidenRecordingTestLoad()
        let presentation = AidenRecordingTestPresentation()
        let (window, _) = try host(presentation)
        defer { window.isHidden = true }
        try await waitUntil("card appeared") { presentation.appeared }
        let play = Task { await presentation.state.play(recording, using: { _ in await gate.load() }) }
        try await waitUntil("download started") { gate.continuation != nil }
        presentation.recordingID = "recording-11111111-2222-4333-8444-555555555555"
        try await waitUntil("recording change invalidated the old request") { !presentation.state.isLoading }
        let file = try save()
        gate.continuation?.resume(returning: .ready(file))
        await play.value
        XCTAssertFalse(FileManager.default.fileExists(atPath: file.path))
        XCTAssertNil(presentation.state.playback)
        XCTAssertEqual(try Data(contentsOf: other), video)
    }
}

@MainActor @Observable
private final class AidenRecordingTestLoad {
    var continuation: CheckedContinuation<AidenBrowserRecordingLoad, Never>?
    func load() async -> AidenBrowserRecordingLoad {
        await withCheckedContinuation { continuation = $0 }
    }
}

@MainActor @Observable
private final class AidenRecordingTestPresentation {
    let state = AidenBrowserRecordingCardState()
    var visible = true
    var appeared = false
    var recordingID: String?
}

@MainActor
private struct AidenRecordingTestCard: View {
    let presentation: AidenRecordingTestPresentation
    let recording: AidenBrowserRecordingRecap
    var body: some View {
        if presentation.visible {
            AidenBrowserRecordingCardView(
                recording: AidenBrowserRecordingRecap(
                    id: presentation.recordingID ?? recording.id,
                    mimeType: recording.mimeType, durationMs: recording.durationMs, sizeBytes: recording.sizeBytes
                ),
                load: { _ in .failed }, state: presentation.state
            )
            .onAppear { presentation.appeared = true }
            .onDisappear { presentation.appeared = false }
        } else {
            Text("Another conversation")
        }
    }
}
