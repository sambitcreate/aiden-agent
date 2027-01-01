import Foundation
import XCTest
@testable import AidenOnTheGo

final class AidenReadSnapshotCacheTests: XCTestCase {
    private struct SamplePayload: Codable, Equatable, Sendable {
        let title: String
        let items: [String]
    }

    private func temporaryRoot(_ name: String) -> URL {
        FileManager.default.temporaryDirectory
            .appending(path: "aiden-read-snapshots-\(name)-\(UUID().uuidString)", directoryHint: .isDirectory)
    }

    func testRoundTripIsolatesByInstanceAndDeviceAndPreservesETagAndRevision() async throws {
        let root = temporaryRoot("roundtrip")
        defer { try? FileManager.default.removeItem(at: root) }
        let cache = AidenReadSnapshotCache(root: root)
        let savedA = SamplePayload(title: "Mac A", items: ["one", "two"])
        let savedB = SamplePayload(title: "Mac B", items: ["three"])

        let storedA = await cache.save(
            savedA,
            key: AidenReadSnapshotKey.modelCatalog,
            instanceId: "instance-a",
            deviceId: "device-1",
            etag: #"W/"models-v1""#,
            serverRevision: "rev-1"
        )
        let storedB = await cache.save(
            savedB,
            key: AidenReadSnapshotKey.modelCatalog,
            instanceId: "instance-b",
            deviceId: "device-1",
            etag: #"W/"models-v2""#
        )
        XCTAssertTrue(storedA)
        XCTAssertTrue(storedB)

        // Fresh actor instance against the same root simulates cold relaunch.
        let relaunched = AidenReadSnapshotCache(root: root)
        let loadedA = await relaunched.load(
            SamplePayload.self,
            key: AidenReadSnapshotKey.modelCatalog,
            instanceId: "instance-a",
            deviceId: "device-1"
        )
        XCTAssertEqual(loadedA?.payload, savedA)
        XCTAssertEqual(loadedA?.etag, #"W/"models-v1""#)
        XCTAssertEqual(loadedA?.serverRevision, "rev-1")

        // Another deviceId for the same instance never sees device-1's snapshot.
        let otherDevice = await relaunched.load(
            SamplePayload.self,
            key: AidenReadSnapshotKey.modelCatalog,
            instanceId: "instance-a",
            deviceId: "device-2"
        )
        XCTAssertNil(otherDevice)

        // Purging instance-a wipes only instance-a and leaves instance-b intact.
        await relaunched.purge(instanceId: "instance-a")
        let afterPurgeA = await relaunched.load(
            SamplePayload.self,
            key: AidenReadSnapshotKey.modelCatalog,
            instanceId: "instance-a",
            deviceId: "device-1"
        )
        let afterPurgeB = await relaunched.load(
            SamplePayload.self,
            key: AidenReadSnapshotKey.modelCatalog,
            instanceId: "instance-b",
            deviceId: "device-1"
        )
        XCTAssertNil(afterPurgeA)
        XCTAssertEqual(afterPurgeB?.payload, savedB)
    }

    func testSnapshotCacheEnforcesCountAndByteBoundsAndDropsCorruptFiles() async throws {
        let root = temporaryRoot("bounds")
        defer { try? FileManager.default.removeItem(at: root) }
        let cache = AidenReadSnapshotCache(
            root: root,
            maxEntriesPerDevice: 3,
            maxEntryBytes: 4_096,
            maxTotalBytesPerDevice: 8_192
        )

        for index in 1...4 {
            let stored = await cache.save(
                SamplePayload(title: "entry-\(index)", items: ["value-\(index)"]),
                key: "key-\(index)",
                instanceId: "inst",
                deviceId: "dev"
            )
            XCTAssertTrue(stored)
            try await Task.sleep(for: .milliseconds(25))
        }

        // Oldest entry ("key-1") is evicted when count exceeds 3.
        let evicted = await cache.load(SamplePayload.self, key: "key-1", instanceId: "inst", deviceId: "dev")
        let newest = await cache.load(SamplePayload.self, key: "key-4", instanceId: "inst", deviceId: "dev")
        XCTAssertNil(evicted)
        XCTAssertEqual(newest?.payload.title, "entry-4")

        // Oversized entry is rejected rather than written.
        let huge = SamplePayload(title: "huge", items: [String(repeating: "x", count: 5_000)])
        let rejected = await cache.save(huge, key: "oversized", instanceId: "inst", deviceId: "dev")
        XCTAssertFalse(rejected)

        // Corrupt JSON file on disk is deleted silently and returns nil.
        let enumerator = FileManager.default.enumerator(at: root, includingPropertiesForKeys: nil)
        let jsonFiles = (enumerator?.allObjects as? [URL] ?? []).filter { $0.pathExtension == "json" }
        XCTAssertFalse(jsonFiles.isEmpty)
        for file in jsonFiles {
            try Data("{not valid json".utf8).write(to: file)
            let values = try file.resourceValues(forKeys: [.isExcludedFromBackupKey])
            // Backup exclusion is set on save; verify load cleans up corrupt file.
            _ = values
        }
        let corrupt = await cache.load(SamplePayload.self, key: "key-4", instanceId: "inst", deviceId: "dev")
        XCTAssertNil(corrupt)
    }

    func testConditionalResponseCacheEvictsLeastRecentlyUsedEntriesAndRespectsByteLimit() {
        let cache = AidenConditionalResponseCache(maxEntries: 3, maxTotalBytes: 256, maxEntryBytes: 128)
        let small = Data(repeating: 0x41, count: 64)

        cache.store("a", etag: #"W/"a""#, data: small)
        cache.store("b", etag: #"W/"b""#, data: small)
        cache.store("c", etag: #"W/"c""#, data: small)
        // Touch "a" so "b" becomes least recently used.
        XCTAssertEqual(cache.entry("a")?.etag, #"W/"a""#)

        cache.store("d", etag: #"W/"d""#, data: small)
        XCTAssertEqual(cache.count, 3)
        XCTAssertNil(cache.entry("b"), "LRU entry 'b' should be evicted first")
        XCTAssertNotNil(cache.entry("a"), "Recently touched entry 'a' must survive")
        XCTAssertNotNil(cache.entry("c"))
        XCTAssertNotNil(cache.entry("d"))

        // Adding a 120-byte entry forces byte-limit eviction rather than clearing everything.
        cache.store("big", etag: #"W/"big""#, data: Data(repeating: 0x42, count: 120))
        XCTAssertLessThanOrEqual(cache.byteCount, 256)
        XCTAssertNotNil(cache.entry("big"))
        XCTAssertNotNil(cache.entry("d"), "Most recent entry should remain when byte budget evicts oldest")

        // Seeding an ETag without bytes never overwrites cached bytes.
        cache.seedETag("big", etag: #"W/"ignored""#)
        XCTAssertEqual(cache.entry("big")?.etag, #"W/"big""#)
        cache.seedETag("seeded", etag: #"W/"cold""#)
        XCTAssertEqual(cache.entry("seeded")?.etag, #"W/"cold""#)
        XCTAssertNil(cache.entry("seeded")?.data)
    }

    func testBotSessionDiskSnapshotBoundsEntriesAndPurgesWithInstance() async throws {
        let root = temporaryRoot("bot-sessions")
        defer { try? FileManager.default.removeItem(at: root) }
        let cache = AidenBotCache(root: root)

        let entries: [AidenBotSessionEntry] = (0..<25).map { idx in
            .message(AidenBotSessionMessage(
                id: "entry-\(idx)",
                role: idx.isMultiple(of: 2) ? .user : .assistant,
                text: "Message \(idx)",
                createdAt: AidenRemoteTimestamp(rawValue: "2026-12-04T12:00:00.000Z"),
                label: nil,
                interrupted: false,
                submissionId: nil
            ))
        }
        let snapshot = AidenBotSessionDiskSnapshot(
            botId: "bot-1",
            epoch: "epoch-7",
            seq: 42,
            hasOlder: false,
            entries: entries
        )
        XCTAssertEqual(snapshot.entries.count, AidenBotSessionDiskSnapshot.maxEntries)
        XCTAssertTrue(snapshot.hasOlder, "Trimming to 20 newest entries must set hasOlder = true")
        XCTAssertEqual(snapshot.entries.first?.id, "entry-5")
        XCTAssertEqual(snapshot.entries.last?.id, "entry-24")

        let saved = await cache.saveSession(snapshot, instanceId: "mac-1", deviceId: "phone-1")
        XCTAssertTrue(saved)

        let reloaded = await AidenBotCache(root: root).loadSession(
            instanceId: "mac-1",
            deviceId: "phone-1",
            botId: "bot-1"
        )
        XCTAssertEqual(reloaded, snapshot)

        // Purging the instance wipes its cached Bot session files too.
        await cache.purge(instanceId: "mac-1")
        let afterPurge = await cache.loadSession(instanceId: "mac-1", deviceId: "phone-1", botId: "bot-1")
        XCTAssertNil(afterPurge)
    }

    func testPurgeFenceRejectsStaleSavesAcrossInvalidateAndPurge() async throws {
        let root = temporaryRoot("purge-fence")
        defer { try? FileManager.default.removeItem(at: root) }
        let cache = AidenReadSnapshotCache(root: root)
        let payload = SamplePayload(title: "Catalog", items: ["gpt-5"])

        let initialFenceA = cache.currentFence(for: "inst-a")
        let initialFenceB = cache.currentFence(for: "inst-b")
        XCTAssertEqual(initialFenceA, 0)
        XCTAssertEqual(initialFenceB, 0)

        // Synchronous invalidation bumps only the targeted instance.
        cache.invalidateFence(for: "inst-a")
        let afterInvalidateA = cache.currentFence(for: "inst-a")
        XCTAssertEqual(afterInvalidateA, initialFenceA &+ 1)
        XCTAssertEqual(cache.currentFence(for: "inst-b"), initialFenceB)

        // Stale fence refuses to write; current fence succeeds.
        let rejected = await cache.save(
            payload,
            key: AidenReadSnapshotKey.modelCatalog,
            instanceId: "inst-a",
            deviceId: "dev-1",
            expectedFence: initialFenceA
        )
        XCTAssertFalse(rejected)
        let afterReject = await cache.load(
            SamplePayload.self,
            key: AidenReadSnapshotKey.modelCatalog,
            instanceId: "inst-a",
            deviceId: "dev-1"
        )
        XCTAssertNil(afterReject)

        let accepted = await cache.save(
            payload,
            key: AidenReadSnapshotKey.modelCatalog,
            instanceId: "inst-a",
            deviceId: "dev-1",
            expectedFence: afterInvalidateA
        )
        XCTAssertTrue(accepted)

        // Device-scoped purge also advances the fence so stale saves are dropped.
        await cache.purge(instanceId: "inst-a", deviceId: "dev-1")
        let afterDevicePurge = cache.currentFence(for: "inst-a")
        XCTAssertEqual(afterDevicePurge, afterInvalidateA &+ 1)
        let rejectedAfterDevicePurge = await cache.save(
            payload,
            key: AidenReadSnapshotKey.modelCatalog,
            instanceId: "inst-a",
            deviceId: "dev-1",
            expectedFence: afterInvalidateA
        )
        XCTAssertFalse(rejectedAfterDevicePurge)

        // Instance-scoped purge advances the fence again.
        await cache.purge(instanceId: "inst-a")
        let afterInstancePurge = cache.currentFence(for: "inst-a")
        XCTAssertEqual(afterInstancePurge, afterDevicePurge &+ 1)
        let rejectedAfterInstancePurge = await cache.save(
            payload,
            key: AidenReadSnapshotKey.modelCatalog,
            instanceId: "inst-a",
            deviceId: "dev-1",
            expectedFence: afterDevicePurge
        )
        XCTAssertFalse(rejectedAfterInstancePurge)
    }

    func testEnqueueSaveSequencingRemoveAntiResurrectionAndUnchangedPayloadDedup() async throws {
        let root = temporaryRoot("enqueue-dedup")
        defer { try? FileManager.default.removeItem(at: root) }
        let cache = AidenReadSnapshotCache(root: root)

        // Rapid enqueueSave calls keep only the newest payload.
        for index in 1...10 {
            cache.enqueueSave(
                SamplePayload(title: "v\(index)", items: ["\(index)"]),
                key: AidenReadSnapshotKey.routineFeed,
                instanceId: "inst-1",
                deviceId: "dev-1"
            )
        }
        let deadline = Date().addingTimeInterval(3)
        var latest: AidenReadSnapshot<SamplePayload>?
        while Date() < deadline {
            latest = await cache.load(
                SamplePayload.self,
                key: AidenReadSnapshotKey.routineFeed,
                instanceId: "inst-1",
                deviceId: "dev-1"
            )
            if latest?.payload.title == "v10" { break }
            try await Task.sleep(for: .milliseconds(15))
        }
        XCTAssertEqual(latest?.payload.title, "v10")

        // Removing a key invalidates pending enqueued saves so it cannot be resurrected.
        cache.enqueueSave(
            SamplePayload(title: "zombie", items: ["late"]),
            key: AidenReadSnapshotKey.routineFeed,
            instanceId: "inst-1",
            deviceId: "dev-1"
        )
        await cache.remove(key: AidenReadSnapshotKey.routineFeed, instanceId: "inst-1", deviceId: "dev-1")
        try await Task.sleep(for: .milliseconds(50))
        let afterRemove = await cache.load(
            SamplePayload.self,
            key: AidenReadSnapshotKey.routineFeed,
            instanceId: "inst-1",
            deviceId: "dev-1"
        )
        XCTAssertNil(afterRemove)

        // Unchanged canonical content on the same calendar day skips disk rewrite.
        let baseDate = Calendar.current.date(from: DateComponents(year: 2026, month: 12, day: 4, hour: 10, minute: 0))
            ?? Date(timeIntervalSince1970: 1_796_385_600)
        let sameDayLater = baseDate.addingTimeInterval(300)
        let nextDay = baseDate.addingTimeInterval(86_400 * 2)
        let payload = SamplePayload(title: "Steady", items: ["a", "b"])

        let initialWrite = await cache.save(
            payload,
            key: AidenReadSnapshotKey.keepAwake,
            instanceId: "inst-1",
            deviceId: "dev-1",
            etag: #"W/"steady-1""#,
            serverRevision: "rev-1",
            savedAt: baseDate
        )
        XCTAssertTrue(initialWrite)

        let enumerator = FileManager.default.enumerator(at: root, includingPropertiesForKeys: nil)
        let jsonFile = try XCTUnwrap((enumerator?.allObjects as? [URL] ?? []).first { $0.pathExtension == "json" })
        let sentinelDate = Date(timeIntervalSince1970: 1_000_000_000)
        try FileManager.default.setAttributes([.modificationDate: sentinelDate], ofItemAtPath: jsonFile.path)

        let dedupedWrite = await cache.save(
            payload,
            key: AidenReadSnapshotKey.keepAwake,
            instanceId: "inst-1",
            deviceId: "dev-1",
            etag: #"W/"steady-1""#,
            serverRevision: "rev-1",
            savedAt: sameDayLater
        )
        XCTAssertTrue(dedupedWrite)
        let mtimeAfterDedup = try FileManager.default.attributesOfItem(atPath: jsonFile.path)[.modificationDate] as? Date
        XCTAssertEqual(mtimeAfterDedup, sentinelDate, "Unchanged payload on the same calendar day must skip disk rewrite")

        // Changing etag rewrites disk.
        let etagChanged = await cache.save(
            payload,
            key: AidenReadSnapshotKey.keepAwake,
            instanceId: "inst-1",
            deviceId: "dev-1",
            etag: #"W/"steady-2""#,
            serverRevision: "rev-1",
            savedAt: sameDayLater
        )
        XCTAssertTrue(etagChanged)
        let mtimeAfterETag = try FileManager.default.attributesOfItem(atPath: jsonFile.path)[.modificationDate] as? Date
        XCTAssertNotEqual(mtimeAfterETag, sentinelDate, "Changed ETag must rewrite disk")

        // Crossing calendar day rewrites disk even for identical payload & ETag.
        try FileManager.default.setAttributes([.modificationDate: sentinelDate], ofItemAtPath: jsonFile.path)
        let nextDayWrite = await cache.save(
            payload,
            key: AidenReadSnapshotKey.keepAwake,
            instanceId: "inst-1",
            deviceId: "dev-1",
            etag: #"W/"steady-2""#,
            serverRevision: "rev-1",
            savedAt: nextDay
        )
        XCTAssertTrue(nextDayWrite)
        let mtimeAfterNextDay = try FileManager.default.attributesOfItem(atPath: jsonFile.path)[.modificationDate] as? Date
        XCTAssertNotEqual(mtimeAfterNextDay, sentinelDate, "Calendar day rollover must rewrite disk")
    }

    func testBotCacheSessionPurgeFenceAndEnqueueSaveSequencing() async throws {
        let root = temporaryRoot("bot-session-fence")
        defer { try? FileManager.default.removeItem(at: root) }
        let cache = AidenBotCache(root: root)

        func snapshot(seq: Int) -> AidenBotSessionDiskSnapshot {
            AidenBotSessionDiskSnapshot(
                botId: "bot-1",
                epoch: "epoch-1",
                seq: seq,
                hasOlder: false,
                entries: [
                    .message(AidenBotSessionMessage(
                        id: "entry-\(seq)",
                        role: .assistant,
                        text: "Reply \(seq)",
                        createdAt: AidenRemoteTimestamp(rawValue: "2026-12-04T12:00:00.000Z"),
                        label: nil,
                        interrupted: false,
                        submissionId: nil
                    )),
                ]
            )
        }

        let initial = cache.currentSessionFence(instanceId: "mac-1", deviceId: "phone-1", botId: "bot-1")
        XCTAssertEqual(initial.instance, 0)
        XCTAssertEqual(initial.bot, 0)

        cache.invalidateSessionFence(instanceId: "mac-1", deviceId: "phone-1", botId: "bot-1")
        let afterInvalidate = cache.currentSessionFence(instanceId: "mac-1", deviceId: "phone-1", botId: "bot-1")
        XCTAssertEqual(afterInvalidate.instance, 0)
        XCTAssertEqual(afterInvalidate.bot, 1)

        // Stale bot fence is rejected.
        let rejectedBot = await cache.saveSession(
            snapshot(seq: 1),
            instanceId: "mac-1",
            deviceId: "phone-1",
            expectedInstanceFence: initial.instance,
            expectedBotFence: initial.bot
        )
        XCTAssertFalse(rejectedBot)

        // Enqueue multiple saves rapidly: newest sequence wins.
        for seq in 1...6 {
            cache.enqueueSaveSession(snapshot(seq: seq), instanceId: "mac-1", deviceId: "phone-1")
        }
        let deadline = Date().addingTimeInterval(3)
        var loaded: AidenBotSessionDiskSnapshot?
        while Date() < deadline {
            loaded = await cache.loadSession(instanceId: "mac-1", deviceId: "phone-1", botId: "bot-1")
            if loaded?.seq == 6 { break }
            try await Task.sleep(for: .milliseconds(15))
        }
        XCTAssertEqual(loaded?.seq, 6)

        // Invalidating fence synchronously blocks a just-enqueued save from resurrecting the session.
        cache.enqueueSaveSession(snapshot(seq: 7), instanceId: "mac-1", deviceId: "phone-1")
        cache.invalidateSessionFence(instanceId: "mac-1", deviceId: "phone-1", botId: "bot-1")
        await cache.removeSession(instanceId: "mac-1", deviceId: "phone-1", botId: "bot-1")
        try await Task.sleep(for: .milliseconds(50))
        let afterRemove = await cache.loadSession(instanceId: "mac-1", deviceId: "phone-1", botId: "bot-1")
        XCTAssertNil(afterRemove)

        // Instance purge advances the instance fence and rejects stale expectedInstanceFence saves.
        let beforePurge = cache.currentSessionFence(instanceId: "mac-1", deviceId: "phone-1", botId: "bot-1")
        await cache.purge(instanceId: "mac-1")
        let afterPurge = cache.currentSessionFence(instanceId: "mac-1", deviceId: "phone-1", botId: "bot-1")
        XCTAssertEqual(afterPurge.instance, beforePurge.instance &+ 1)
        let rejectedInstance = await cache.saveSession(
            snapshot(seq: 8),
            instanceId: "mac-1",
            deviceId: "phone-1",
            expectedInstanceFence: beforePurge.instance,
            expectedBotFence: afterPurge.bot
        )
        XCTAssertFalse(rejectedInstance)
    }

    func testBotCacheSaveSessionTrimsNewestEntriesWithinCapAndRejectsOversizedSingleEntry() async throws {
        let root = temporaryRoot("bot-session-trim")
        defer { try? FileManager.default.removeItem(at: root) }
        let cache = AidenBotCache(root: root)

        // 8 entries of ~50 KiB each (~400 KiB total > 256 KiB cap): newest entries fit, oldest trimmed.
        let chunk = String(repeating: "a", count: 50_000)
        let largeEntries: [AidenBotSessionEntry] = (0..<8).map { idx in
            .message(AidenBotSessionMessage(
                id: "entry-\(idx)",
                role: .assistant,
                text: "[\(idx)] \(chunk)",
                createdAt: AidenRemoteTimestamp(rawValue: "2026-12-04T12:00:00.000Z"),
                label: nil,
                interrupted: false,
                submissionId: nil
            ))
        }
        let snapshot = AidenBotSessionDiskSnapshot(
            botId: "bot-trim",
            epoch: "epoch-trim",
            seq: 8,
            hasOlder: false,
            entries: largeEntries
        )
        let saved = await cache.saveSession(snapshot, instanceId: "mac-1", deviceId: "phone-1")
        XCTAssertTrue(saved)

        let reloadedOptional = await cache.loadSession(instanceId: "mac-1", deviceId: "phone-1", botId: "bot-trim")
        let reloaded = try XCTUnwrap(reloadedOptional)
        XCTAssertTrue(reloaded.hasOlder, "Byte-cap trimming must set hasOlder = true")
        XCTAssertLessThan(reloaded.entries.count, 8)
        XCTAssertGreaterThanOrEqual(reloaded.entries.count, 4)
        XCTAssertEqual(reloaded.entries.last?.id, "entry-7", "Newest entry must be preserved")
        XCTAssertEqual(
            reloaded.entries.map(\.id),
            Array(largeEntries.suffix(reloaded.entries.count).map(\.id)),
            "Trimming must preserve a contiguous suffix of newest entries"
        )

        let enumerator = FileManager.default.enumerator(at: root, includingPropertiesForKeys: [.fileSizeKey])
        let sessionFile = try XCTUnwrap((enumerator?.allObjects as? [URL] ?? []).first { $0.pathExtension == "json" })
        let fileSize = try XCTUnwrap(sessionFile.resourceValues(forKeys: [.fileSizeKey]).fileSize)
        XCTAssertLessThanOrEqual(fileSize, 256 * 1_024)

        // When even the single newest entry exceeds the 256 KiB cap, saveSession returns false immediately.
        let oversizedNewest: [AidenBotSessionEntry] = [
            .message(AidenBotSessionMessage(
                id: "small-older",
                role: .user,
                text: "Hi",
                createdAt: AidenRemoteTimestamp(rawValue: "2026-12-04T12:00:00.000Z"),
                label: nil,
                interrupted: false,
                submissionId: nil
            )),
            .message(AidenBotSessionMessage(
                id: "huge-newest",
                role: .assistant,
                text: String(repeating: "z", count: 300_000),
                createdAt: AidenRemoteTimestamp(rawValue: "2026-12-04T12:00:01.000Z"),
                label: nil,
                interrupted: false,
                submissionId: nil
            )),
        ]
        let oversizedSnapshot = AidenBotSessionDiskSnapshot(
            botId: "bot-huge",
            epoch: "epoch-huge",
            seq: 2,
            hasOlder: false,
            entries: oversizedNewest
        )
        let rejected = await cache.saveSession(oversizedSnapshot, instanceId: "mac-1", deviceId: "phone-1")
        XCTAssertFalse(rejected)
        let notStored = await cache.loadSession(instanceId: "mac-1", deviceId: "phone-1", botId: "bot-huge")
        XCTAssertNil(notStored)
    }

    func testRemoveBotAndStoreCleansUpSessionRoutinesAndMemorySnapshots() async throws {
        let botRoot = temporaryRoot("remove-bot-cache")
        let snapRoot = temporaryRoot("remove-bot-snapshots")
        defer {
            try? FileManager.default.removeItem(at: botRoot)
            try? FileManager.default.removeItem(at: snapRoot)
        }
        let botCache = AidenBotCache(root: botRoot)
        let readSnapshots = AidenReadSnapshotCache(root: snapRoot)

        let sessionSnapshot = AidenBotSessionDiskSnapshot(
            botId: "bot-del",
            epoch: "epoch-1",
            seq: 1,
            hasOlder: false,
            entries: [
                .message(AidenBotSessionMessage(
                    id: "m1",
                    role: .user,
                    text: "Hello",
                    createdAt: AidenRemoteTimestamp(rawValue: "2026-12-04T12:00:00.000Z"),
                    label: nil,
                    interrupted: false,
                    submissionId: nil
                )),
            ]
        )
        let savedSession = await botCache.saveSession(sessionSnapshot, instanceId: "mac-1", deviceId: "phone-1")
        XCTAssertTrue(savedSession)

        let routinesPayload = SamplePayload(title: "Routines", items: ["morning"])
        let memoryPayload = SamplePayload(title: "Memory", items: ["tea"])
        let savedDelRoutines = await readSnapshots.save(
            routinesPayload,
            key: AidenReadSnapshotKey.botRoutines(botId: "bot-del"),
            instanceId: "mac-1",
            deviceId: "phone-1"
        )
        let savedDelMemory = await readSnapshots.save(
            memoryPayload,
            key: AidenReadSnapshotKey.botMemory(botId: "bot-del"),
            instanceId: "mac-1",
            deviceId: "phone-1"
        )
        let savedKeepRoutines = await readSnapshots.save(
            routinesPayload,
            key: AidenReadSnapshotKey.botRoutines(botId: "bot-keep"),
            instanceId: "mac-1",
            deviceId: "phone-1"
        )
        let savedKeepMemory = await readSnapshots.save(
            memoryPayload,
            key: AidenReadSnapshotKey.botMemory(botId: "bot-keep"),
            instanceId: "mac-1",
            deviceId: "phone-1"
        )
        XCTAssertTrue(savedDelRoutines && savedDelMemory && savedKeepRoutines && savedKeepMemory)

        _ = try await botCache.removeBotAndStore(
            botId: "bot-del",
            instanceId: "mac-1",
            deviceId: "phone-1",
            readSnapshotCache: readSnapshots
        )

        let delSession = await botCache.loadSession(instanceId: "mac-1", deviceId: "phone-1", botId: "bot-del")
        let delRoutines = await readSnapshots.load(
            SamplePayload.self,
            key: AidenReadSnapshotKey.botRoutines(botId: "bot-del"),
            instanceId: "mac-1",
            deviceId: "phone-1"
        )
        let delMemory = await readSnapshots.load(
            SamplePayload.self,
            key: AidenReadSnapshotKey.botMemory(botId: "bot-del"),
            instanceId: "mac-1",
            deviceId: "phone-1"
        )
        let keepRoutines = await readSnapshots.load(
            SamplePayload.self,
            key: AidenReadSnapshotKey.botRoutines(botId: "bot-keep"),
            instanceId: "mac-1",
            deviceId: "phone-1"
        )
        let keepMemory = await readSnapshots.load(
            SamplePayload.self,
            key: AidenReadSnapshotKey.botMemory(botId: "bot-keep"),
            instanceId: "mac-1",
            deviceId: "phone-1"
        )

        XCTAssertNil(delSession)
        XCTAssertNil(delRoutines)
        XCTAssertNil(delMemory)
        XCTAssertEqual(keepRoutines?.payload, routinesPayload)
        XCTAssertEqual(keepMemory?.payload, memoryPayload)
    }
}

final class AidenRenameReceiptTests: XCTestCase {
    private typealias Machine = AidenRenameReceipt

    override func setUp() {
        super.setUp()
        _ = AidenMachineTrace.take(from: Machine.self)
    }

    private func machine(after events: Machine.Event...) -> Machine {
        var machine = Machine()
        events.forEach { _ = machine.handle($0) }
        return machine
    }

    private let renamed = Machine.Title(title: "Renamed", origin: 4, cutoff: 5)

    private func states() -> [(name: String, machine: Machine)] {
        [
            ("unread", Machine()),
            ("pending", machine(after: .accepted(renamed))),
            ("retired", machine(after: .accepted(renamed), .fetched(token: 6, saved: true))),
        ]
    }

    func testAReadFromBeforeTheRenameLeavesItsTitle() {
        for token in [0, 4, 5] as [UInt64] {
            for event in [Machine.Event.listed("Older", token: token), .fetched(token: token, saved: true)] {
                var machine = machine(after: .accepted(renamed))
                XCTAssertEqual(machine.handle(event), [], "\(event)")
                XCTAssertEqual(machine.pending, renamed, "\(event)")
            }
        }
        XCTAssertEqual(AidenMachineTrace.take(from: Machine.self), [])
    }

    func testAnEventTheStateDoesNotAllowIsRecordedAndChangesNothing() {
        let events: [(name: String, event: Machine.Event, allowed: Set<String>)] = [
            ("foundOnDisk", .foundOnDisk("Disk"), ["unread"]),
            ("listed", .listed("Listed", token: 9), ["pending"]),
            ("fetched", .fetched(token: 9, saved: true), ["pending"]),
        ]
        for (state, start) in states() {
            for (name, event, allowed) in events where !allowed.contains(state) {
                var machine = start
                XCTAssertEqual(machine.handle(event), [], "\(state) + \(name)")
                XCTAssertEqual(machine, start, "\(state) + \(name)")
                XCTAssertEqual(
                    AidenMachineTrace.take(from: Machine.self),
                    [.init(machine: "AidenRenameReceipt", state: state, event: name)]
                )
            }
        }
    }

    func testANewerReadTakesTheTitleOver() {
        var listed = machine(after: .accepted(renamed))
        XCTAssertEqual(listed.handle(.listed("Listed", token: 6)), [.saveTitle("Listed")])
        XCTAssertEqual(listed.pending, .init(title: "Listed", origin: 4, cutoff: 6))
        XCTAssertEqual(listed.handle(.fetched(token: 6, saved: true)), [], "A chat read no later than the list has the older title")

        var fetched = machine(after: .accepted(renamed))
        XCTAssertEqual(fetched.handle(.fetched(token: 6, saved: true)), [.saveRetirement])
        XCTAssertEqual(fetched.state, .retired)

        var unsaved = machine(after: .foundOnDisk("Disk"))
        XCTAssertEqual(unsaved.handle(.fetched(token: 1, saved: false)), [.saveFetchedTitle])
        XCTAssertEqual(unsaved.state, .retired)
    }

    func testARenameAndARemovalCountInAnyState() {
        for (name, start) in states() {
            let next = Machine.Title(title: "Again", origin: 7, cutoff: 8)
            var accepted = start
            XCTAssertEqual(accepted.handle(.accepted(next)), [.saveTitle("Again")], name)
            XCTAssertEqual(accepted.pending, next, name)
            var removed = start
            XCTAssertEqual(removed.handle(.chatRemoved), [.deleteRecord], name)
            XCTAssertEqual(removed.state, .retired, name)
        }
    }
}
