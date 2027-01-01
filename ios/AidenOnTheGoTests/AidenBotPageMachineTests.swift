import XCTest

#if canImport(AidenOnTheGo)
    @testable import AidenOnTheGo
#else
    @testable import AidenAgent
#endif

/// The one entry point every machine here has, so the two promises they share
/// are checked the same way for each.
private protocol BotPageMachine: Equatable {
    associatedtype Event
    associatedtype Effect: Equatable
    mutating func handle(_ event: Event) -> [Effect]
}

extension AidenBotAllowedMachine: BotPageMachine {}
extension AidenBotAdvancedMachine: BotPageMachine {}
extension AidenBotChatActivityMachine: BotPageMachine {}
extension AidenBotMessagingMachine: BotPageMachine {}
extension AidenBotMessagingSwitchMachine: BotPageMachine {}

private extension XCTestCase {
    /// Nothing changes, and it isn't worth a trace.
    func expectIgnored<Machine: BotPageMachine>(
        _ events: [Machine.Event], in states: KeyValuePairs<String, Machine>, file: StaticString = #filePath, line: UInt = #line
    ) {
        _ = AidenMachineTrace.take(from: Machine.self)
        for (name, start) in states {
            for event in events {
                var machine = start
                XCTAssertEqual(machine.handle(event), [], "\(event) in \(name)", file: file, line: line)
                XCTAssertEqual(machine, start, "\(event) in \(name)", file: file, line: line)
            }
        }
        XCTAssertEqual(AidenMachineTrace.take(from: Machine.self), [], file: file, line: line)
    }

    /// An event the state doesn't allow: nothing changes, and it is traced.
    func expectRefused<Machine: BotPageMachine>(
        _ event: Machine.Event, _ eventName: String, in states: KeyValuePairs<String, Machine>, file: StaticString = #filePath, line: UInt = #line
    ) {
        for (name, start) in states {
            _ = AidenMachineTrace.take(from: Machine.self)
            var machine = start
            XCTAssertEqual(machine.handle(event), [], "\(eventName) in \(name)", file: file, line: line)
            XCTAssertEqual(machine, start, "\(eventName) in \(name)", file: file, line: line)
            XCTAssertEqual(
                AidenMachineTrace.take(from: Machine.self),
                [.init(machine: String(describing: Machine.self), state: name, event: eventName)], file: file, line: line
            )
        }
    }
}

private extension BotPageMachine {
    func after(_ events: Event...) -> Self {
        var machine = self
        events.forEach { _ = machine.handle($0) }
        return machine
    }
}

private final class BotPageFixtures {
    private static func contract() throws -> [String: Any] {
        let url = try XCTUnwrap(Bundle(for: BotPageFixtures.self).url(forResource: "contract", withExtension: "json"))
        return try XCTUnwrap(JSONSerialization.jsonObject(with: Data(contentsOf: url)) as? [String: Any])
    }

    static func bot(_ changes: [String: Any] = [:]) throws -> AidenBotDetail {
        let object = try XCTUnwrap(contract()["botDetail"] as? [String: Any]).merging(changes) { $1 }
        return try AidenRemoteJSONDecoder.decode(AidenBotDetail.self, from: JSONSerialization.data(withJSONObject: object))
    }

    static func catalog(revision: String) throws -> AidenBotCapabilityCatalog {
        var object = try XCTUnwrap(contract()["botCapabilityCatalog"] as? [String: Any])
        object["revision"] = revision
        return try AidenRemoteJSONDecoder.decode(
            AidenBotCapabilityCatalog.self, from: JSONSerialization.data(withJSONObject: object)
        )
    }
}

// MARK: - Allowed without asking

final class AidenBotAllowedMachineTests: XCTestCase {
    private typealias Machine = AidenBotAllowedMachine

    private func entry(_ id: String) throws -> AidenBotAllowedEntry {
        try JSONDecoder.aidenRemote().decode(AidenBotAllowedEntry.self, from: Data("""
        {"id":"\(id)","kind":"rule","what":"Read pages","addedAt":"2026-11-03T12:00:00.000Z","uses":0}
        """.utf8))
    }

    private func states() throws -> KeyValuePairs<String, Machine> {
        let rows = [try entry("a"), try entry("b")]
        let loaded = Machine().after(.asked, .answered(1, rows))
        return [
            "cold": Machine(), "loading": Machine().after(.asked), "loaded": loaded,
            "removing": loaded.after(.removeAsked("a")), "failed": Machine().after(.asked, .failed(1)),
        ]
    }

    func testAnOldTokenChangesNothingInAnyState() throws {
        expectIgnored([.answered(99, []), .failed(99), .stopped(99)], in: try states())
    }

    func testRemovingNeedsAListAndOneRemovalAtATime() throws {
        let all = Dictionary(uniqueKeysWithValues: try states().map { ($0.key, $0.value) })
        expectRefused(.removeAsked("a"), "removeAsked", in: [
            "cold": all["cold"]!, "loading": all["loading"]!, "removing": all["removing"]!, "failed": all["failed"]!,
        ])
        expectIgnored([.removeAsked("unknown")], in: ["loaded": all["loaded"]!])
    }

    func testTheListStaysThroughEveryWayAReadCanEnd() throws {
        let rows = [try entry("a")]
        var machine = Machine()
        XCTAssertEqual(machine.handle(.asked), [.load(1)])
        XCTAssertTrue(machine.isLoading)
        XCTAssertEqual(machine.handle(.answered(1, rows)), [])
        XCTAssertEqual(machine.state, .loaded(rows))
        XCTAssertEqual(machine.after(.asked).state, .loading(2, over: rows))
        XCTAssertEqual(machine.after(.asked, .stopped(2)).state, .loaded(rows))
        XCTAssertEqual(machine.after(.asked, .failed(2)).state, .failed(.load, over: rows))
        XCTAssertEqual(Machine().after(.asked, .stopped(1)).state, .cold)
        XCTAssertEqual(machine.after(.cleared).state, .cold)
    }

    func testAnEntryStaysListedUntilTheMacAgrees() throws {
        let rows = [try entry("a"), try entry("b")]
        var machine = Machine().after(.asked, .answered(1, rows))
        XCTAssertEqual(machine.handle(.removeAsked("a")), [.remove("a", 2)])
        XCTAssertEqual(machine.entries, rows)
        XCTAssertEqual(machine.removing, "a")
        XCTAssertEqual(machine.after(.answered(2, [rows[1]])).state, .loaded([rows[1]]))
        XCTAssertEqual(machine.after(.stopped(2)).state, .loaded(rows))
        var failed = machine.after(.failed(2))
        XCTAssertEqual(failed.state, .failed(.remove, over: rows))
        XCTAssertEqual(failed.handle(.removeAsked("a")), [.remove("a", 3)], "it can be tried again")
        // A read takes over: the removal's late answer is not for this list.
        XCTAssertEqual(machine.after(.asked, .answered(2, [])).state, .loading(3, over: rows))
    }
}

// MARK: - A Bot's model and access

final class AidenBotAdvancedMachineTests: XCTestCase {
    private typealias Machine = AidenBotAdvancedMachine
    private let pairing = AidenBotSessionIdentity.Pairing(instanceID: "studio", deviceID: "phone", capabilityRevision: "one")
    private let context = AidenRemoteRequestContext(instanceId: "studio", deviceId: "phone", generation: 1)

    private func loaded(_ token: UInt64, revision: String = "one") throws -> Machine.Event {
        .loaded(token, try BotPageFixtures.bot(), try BotPageFixtures.catalog(revision: revision), context)
    }

    private func editing() throws -> Machine { Machine().after(.started(pairing), try loaded(1)) }

    private func renamed(_ machine: Machine, _ name: String = "Renamed") throws -> Machine {
        var draft = try XCTUnwrap(machine.editing?.draft)
        draft.name = name
        return machine.after(.edited(draft))
    }

    func testAnOldTokenChangesNothingInAnyState() throws {
        let bot = try BotPageFixtures.bot()
        let catalog = try BotPageFixtures.catalog(revision: "late")
        expectIgnored([
            .savedCopy(99, bot, catalog, context), .loaded(99, bot, catalog, context), .failed(99, "Offline"), .stopped(99),
        ], in: [
            "cold": Machine().after(.started(pairing)),
            "editing": try editing().after(.askedAgain),
            "failed": Machine().after(.started(pairing), .failed(1, "Offline")),
        ])
    }

    func testNothingCanBeEditedBeforeItIsRead() throws {
        let draft = try XCTUnwrap(editing().editing?.draft)
        let states: KeyValuePairs<String, Machine> = [
            "cold": Machine().after(.started(pairing)), "failed": Machine().after(.started(pairing), .failed(1, "Offline")),
        ]
        expectRefused(.edited(draft), "edited", in: states)
        expectRefused(.botSaved(try BotPageFixtures.bot()), "botSaved", in: states)
    }

    func testSavedSettingsAreEditableUntilTheMacAnswersAndAfterItCannot() throws {
        let bot = try BotPageFixtures.bot()
        let catalog = try BotPageFixtures.catalog(revision: "saved")
        var machine = Machine()
        XCTAssertEqual(machine.handle(.started(pairing)), [.startOver, .read(1)])
        _ = machine.handle(.savedCopy(1, bot, catalog, context))
        XCTAssertEqual(machine.editing?.bot, bot)
        XCTAssertFalse(try XCTUnwrap(machine.editing).isDirty)
        let offline = machine.after(.failed(1, "Offline"))
        XCTAssertNil(offline.failure)
        XCTAssertEqual(offline.editing, machine.editing)
        XCTAssertEqual(machine.after(.stopped(1)).editing, machine.editing)
    }

    func testAReadKeepsWhatWasChangedOnTopOfWhatTheMacHoldsNow() throws {
        var machine = try renamed(try editing())
        XCTAssertTrue(try XCTUnwrap(machine.editing).isDirty)
        XCTAssertEqual(machine.handle(.askedAgain), [.read(2)])
        _ = machine.handle(.loaded(
            2, try BotPageFixtures.bot(["purpose": "Plans trips"]), try BotPageFixtures.catalog(revision: "two"), context
        ))
        XCTAssertEqual(machine.editing?.draft.name, "Renamed")
        XCTAssertEqual(machine.editing?.draft.purpose, "Plans trips")
        XCTAssertEqual(machine.editing?.catalog.revision, "two")
    }

    func testASaveElsewhereOnThePageKeepsWhatWasChangedHere() throws {
        let machine = try renamed(try editing()).after(.botSaved(try BotPageFixtures.bot(["purpose": "Plans trips"])))
        XCTAssertEqual(machine.editing?.draft.name, "Renamed")
        XCTAssertEqual(machine.editing?.draft.purpose, "Plans trips")
    }

    func testAnotherPairingStartsOver() throws {
        var machine = try renamed(try editing())
        let repaired = AidenBotSessionIdentity.Pairing(instanceID: "studio", deviceID: "phone", capabilityRevision: "two")
        XCTAssertEqual(machine.handle(.started(repaired)), [.startOver, .read(2)])
        XCTAssertEqual(machine.state, .cold(2))
        XCTAssertEqual(machine.pairing, repaired)
    }
}

// MARK: - Chat activity

final class AidenBotChatActivityMachineTests: XCTestCase {
    private typealias Machine = AidenBotChatActivityMachine
    private let quiet = AidenBotChatActivity(level: .quiet, wording: .thinking)
    private let detailed = AidenBotChatActivity(level: .detailed, wording: .follows)

    private var idle: Machine { Machine(held: .init(choice: .standard, revision: "one")) }

    func testAnOldTokenChangesNothingInAnyState() {
        expectIgnored([
            .accepted(99, .init(choice: quiet, revision: "late")), .refused(99, .generic, held: nil), .lapsed(99),
        ], in: [
            "idle": idle, "saving": idle.after(.picked(quiet)),
            "failed": idle.after(.picked(quiet), .refused(1, .offline, held: nil)),
        ])
    }

    func testTheLastOfSeveralPicksIsTheOneSentNext() {
        var machine = idle
        XCTAssertEqual(machine.handle(.picked(quiet)), [.save(quiet, revision: "one", 1)])
        XCTAssertEqual(machine.handle(.picked(.standard)), [])
        XCTAssertEqual(machine.handle(.picked(detailed)), [])
        XCTAssertEqual(machine.shown, detailed)
        XCTAssertEqual(
            machine.handle(.accepted(1, .init(choice: quiet, revision: "two"))), [.save(detailed, revision: "two", 2)]
        )
        XCTAssertEqual(machine.handle(.accepted(2, .init(choice: detailed, revision: "three"))), [])
        XCTAssertEqual(machine.state, .idle)
        XCTAssertEqual(machine.shown, detailed)
    }

    func testPickingWhatTheMacAlreadyHoldsSendsNothingMore() {
        var machine = idle.after(.picked(quiet), .picked(.standard), .picked(quiet))
        XCTAssertEqual(machine.handle(.accepted(1, .init(choice: quiet, revision: "two"))), [])
        XCTAssertEqual(machine.state, .idle)
        expectIgnored([.picked(.standard)], in: ["idle": idle])
    }

    func testARefusedPickGoesBackToWhatTheMacHolds() {
        let machine = idle.after(.picked(quiet), .picked(detailed), .refused(1, .conflict, held: .init(choice: detailed, revision: "two")))
        XCTAssertEqual(machine.shown, detailed)
        XCTAssertEqual(machine.failure, .conflict)
        XCTAssertEqual(idle.after(.picked(quiet), .refused(1, .offline, held: nil)).shown, .standard)
        var again = machine
        XCTAssertEqual(again.handle(.picked(quiet)), [.save(quiet, revision: "two", 2)])
        XCTAssertNil(again.failure)
    }

    func testACalledOffPickSaysNothing() {
        let machine = idle.after(.picked(quiet), .lapsed(1))
        XCTAssertEqual(machine.state, .idle)
        XCTAssertEqual(machine.shown, .standard)
    }
}

// MARK: - Bot messaging

final class AidenBotMessagingMachineTests: XCTestCase {
    private typealias Machine = AidenBotMessagingMachine
    private let on = AidenBotMessagingSettings(enabled: true)
    private let off = AidenBotMessagingSettings(enabled: false)

    private var known: Machine { Machine(settings: on, generation: 3) }

    func testAnOlderSaveOrReadChangesNothing() {
        let saving = known.after(.switched(false))
        expectIgnored([.saved(99, off), .failed(99, held: nil, message: "No"), .lapsed(99), .read(off, 99)], in: [
            "known": known, "saving": saving,
        ])
        expectIgnored([.read(on, 3)], in: ["saved": saving.after(.saved(4, off))])
        expectIgnored([.read(on, 4), .read(on, nil)], in: ["saving": saving])
    }

    func testTheSwitchNeedsASettingAndOneSaveAtATime() {
        expectRefused(.switched(true), "switched", in: ["known": Machine(settings: nil, generation: 1)])
        expectRefused(.switched(true), "switched", in: ["saving": known.after(.switched(false))])
    }

    func testTheSwitchMovesAtOnceAndGoesBackWhenTheComputerDidNotTakeIt() {
        var machine = known
        XCTAssertEqual(machine.handle(.switched(false)), [.save(false, 4)])
        XCTAssertEqual(machine.settings, off)
        XCTAssertTrue(machine.isSaving)
        XCTAssertEqual(machine.after(.failed(4, held: nil, message: "No")).state, .known(on, error: "No"))
        XCTAssertEqual(machine.after(.failed(4, held: off, message: "No")).state, .known(off, error: nil))
        XCTAssertEqual(machine.after(.lapsed(4)).state, .known(off, error: nil))
    }
}

final class AidenBotMessagingSwitchMachineTests: XCTestCase {
    private typealias Machine = AidenBotMessagingSwitchMachine
    private let quiet = AidenBotMessaging(receive: false, send: true)

    func testAnOldTokenChangesNothingInAnyState() {
        expectIgnored([.saved(99), .failed(99), .lapsed(99)], in: [
            "idle": Machine(), "saving": Machine().after(.switched(quiet)), "failed": Machine().after(.switched(quiet), .failed(1)),
        ])
    }

    func testOneSaveAtATime() {
        expectRefused(.switched(quiet), "switched", in: ["saving": Machine().after(.switched(quiet))])
    }

    func testTheSwitchShowsTheSaveUntilItEnds() {
        var machine = Machine()
        XCTAssertEqual(machine.handle(.switched(quiet)), [.save(1)])
        XCTAssertEqual(machine.optimistic, quiet)
        XCTAssertNil(machine.after(.saved(1)).optimistic)
        XCTAssertNil(machine.after(.saved(1)).message)
        let failed = machine.after(.failed(1))
        XCTAssertNil(failed.optimistic)
        XCTAssertEqual(failed.message, AidenBotIdentitySaver.failedMessage)
        XCTAssertNil(failed.after(.switched(quiet)).message)
    }
}
