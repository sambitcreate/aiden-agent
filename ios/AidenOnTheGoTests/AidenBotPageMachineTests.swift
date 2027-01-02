import XCTest

#if canImport(AidenOnTheGo)
    @testable import AidenOnTheGo
#else
    @testable import AidenAgent
#endif

/// The one entry point a Bot page's machine has, so the two promises they share
/// are checked the same way for each.
protocol BotPageMachine: Equatable {
    associatedtype Event
    associatedtype Effect: Equatable
    mutating func handle(_ event: Event) -> [Effect]
}

extension AidenBotAllowedMachine: BotPageMachine {}
extension AidenBotAdvancedMachine: BotPageMachine {}
extension AidenBotChatActivityMachine: BotPageMachine {}
extension AidenBotMessagingMachine: BotPageMachine {}
extension AidenBotMessagingSwitchMachine: BotPageMachine {}
extension AidenBotProfileLoadMachine: BotPageMachine {}
extension AidenBotPauseMachine: BotPageMachine {}
extension AidenBotProfileRouteMachine: BotPageMachine {}
extension AidenBotsHomeListMachine: BotPageMachine {}
extension AidenBotTemplateStartMachine: BotPageMachine {}
extension AidenBotsHomeSheetMachine: BotPageMachine {}
extension AidenBotRouteMachine: BotPageMachine {}

extension XCTestCase {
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

extension BotPageMachine {
    func after(_ events: Event...) -> Self {
        var machine = self
        events.forEach { _ = machine.handle($0) }
        return machine
    }
}

final class BotPageFixtures {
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

    /// A list pushed over the page closing starts its task again.
    func testComingBackToThePageKeepsWhatWasChanged() throws {
        var machine = try renamed(try editing())
        XCTAssertEqual(machine.handle(.started(pairing)), [.read(2)])
        XCTAssertEqual(machine.editing?.draft.name, "Renamed")
        XCTAssertTrue(try XCTUnwrap(machine.editing).isDirty)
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

    func testACleanReadClearsAPriorToggleError() {
        let failed = known.after(.switched(false), .failed(4, held: nil, message: "No"))
        XCTAssertEqual(failed.error, "No")
        let refreshed = failed.after(.read(on, 4))
        XCTAssertEqual(refreshed.state, .known(on, error: nil))
        XCTAssertNil(refreshed.error)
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

    func testACheckThatWorksTakesBackTheWarning() {
        let unchecked = Machine().after(.checkFailed)
        XCTAssertNotNil(unchecked.message)
        XCTAssertNil(unchecked.after(.checked).message)
    }

    func testAComputerPairedAgainLetsGoOfTheSwitch() {
        let lapsed = Machine().after(.switched(quiet), .lapsed(1))
        XCTAssertFalse(lapsed.isSaving)
        XCTAssertNil(lapsed.optimistic)
    }
}

// MARK: - Profile

final class AidenBotProfileLoadMachineTests: XCTestCase {
    private typealias Machine = AidenBotProfileLoadMachine

    private var reading: Machine { Machine().after(.asked(isSaving: false)) }
    private var shown: Machine { reading.after(.loaded(1)) }

    func testAnOldTokenChangesNothingInAnyState() {
        expectIgnored([.savedCopyShown(99), .loaded(99), .overtaken(99), .failed(99, "Offline"), .stopped(99)], in: [
            "cold": Machine(), "first read": reading, "shown": shown, "reading again": shown.after(.asked(isSaving: false)),
            "failed": reading.after(.failed(1, "Offline")),
        ])
    }

    func testWhatIsShownStaysThroughEveryWayAReadCanEnd() {
        var machine = Machine()
        XCTAssertEqual(machine.handle(.asked(isSaving: false)), [.read(1)])
        XCTAssertTrue(machine.isCold)
        XCTAssertEqual(machine.after(.failed(1, "Offline")).failure, "Offline")
        XCTAssertEqual(machine.after(.stopped(1)).state, .cold(nil))
        let saved = machine.after(.savedCopyShown(1))
        XCTAssertFalse(saved.isOffline)
        XCTAssertTrue(saved.after(.failed(1, "Offline")).isOffline)
        XCTAssertEqual(saved.after(.loaded(1)).state, .shown(.none))
    }

    /// The Mac answers a save before it is asked what it holds.
    func testARefreshDuringASaveRunsWhenTheSaveEnds() {
        var machine = shown
        XCTAssertEqual(machine.handle(.asked(isSaving: true)), [])
        XCTAssertEqual(machine.handle(.savesEnded), [.read(2)])

        var overtaken = shown.after(.asked(isSaving: false), .failed(2, "Offline"), .asked(isSaving: false), .overtaken(3))
        XCTAssertTrue(overtaken.isOffline)
        XCTAssertEqual(overtaken.handle(.savesEnded), [.read(4)])
        XCTAssertEqual(overtaken.handle(.savesEnded), [], "one refresh, however many saves end")
    }

    func testOfflineStaysSaidUntilAReadLands() {
        let offline = shown.after(.asked(isSaving: false), .failed(2, "Offline"))
        XCTAssertTrue(offline.isOffline)
        let again = offline.after(.asked(isSaving: false))
        XCTAssertTrue(again.isOffline)
        XCTAssertTrue(again.after(.stopped(3)).isOffline)
        XCTAssertFalse(again.after(.loaded(3)).isOffline)
    }

    func testAnotherPairingStartsOver() {
        XCTAssertEqual(shown.after(.startedOver).state, .cold(nil))
    }
}

final class AidenBotPauseMachineTests: XCTestCase {
    private typealias Machine = AidenBotPauseMachine
    private let first = UUID()
    private let second = UUID()

    private var pausing: Machine { Machine().after(.asked(pause: true, key: first)) }

    func testAnOldKeyChangesNothingInAnyState() {
        expectIgnored([.accepted(second), .failed(second, mayHaveArrived: true)], in: [
            "idle": Machine(), "changing": pausing, "confirmed": pausing.after(.accepted(first)),
        ])
    }

    func testOneChangeAtATime() {
        expectRefused(.asked(pause: false, key: second), "asked", in: ["changing": pausing])
    }

    func testTheChangeShowsUntilTheBotIsReadAgain() {
        XCTAssertEqual(pausing.shown, true)
        XCTAssertEqual(pausing.after(.botRead).shown, true, "a read from before the change doesn't undo it")
        let confirmed = pausing.after(.accepted(first))
        XCTAssertEqual(confirmed.shown, true)
        XCTAssertFalse(confirmed.isChanging)
        XCTAssertNil(confirmed.after(.botRead).shown)
        XCTAssertNil(pausing.after(.startedOver).shown)
    }

    func testOnlyTheSameChangeUsesALostAttemptsKeyAgain() {
        var lost = pausing.after(.failed(first, mayHaveArrived: true))
        XCTAssertNil(lost.shown)
        XCTAssertEqual(lost.handle(.asked(pause: true, key: second)), [.send(.init(pause: true, key: first))])
        var other = pausing.after(.failed(first, mayHaveArrived: true))
        XCTAssertEqual(other.handle(.asked(pause: false, key: second)), [.send(.init(pause: false, key: second))])
        var refused = pausing.after(.failed(first, mayHaveArrived: false))
        XCTAssertEqual(refused.handle(.asked(pause: true, key: second)), [.send(.init(pause: true, key: second))])
    }
}

final class AidenBotProfileRouteMachineTests: XCTestCase {
    private typealias Machine = AidenBotProfileRouteMachine

    func testThePageItWasOpenedForShowsOnceWhenReady() {
        let opening = Machine(opensFirst: .memory)
        XCTAssertNil(opening.page)
        XCTAssertNil(opening.after(.ready(.edit)).page)
        let open = opening.after(.ready(.memory))
        XCTAssertEqual(open.page, .memory)
        XCTAssertNil(open.after(.closed, .ready(.memory)).page, "each reload makes it ready again")
        XCTAssertNil(Machine().after(.ready(.memory)).page)
    }

    func testItDoesNotTakeThePersonOffThePageTheyWentToInstead() {
        let machine = Machine(opensFirst: .memory).after(.opened(.edit), .ready(.memory))
        XCTAssertEqual(machine.page, .edit)
        XCTAssertNil(machine.after(.closed, .ready(.memory)).page)
    }

    func testOnlyThePageThatWasLostCloses() {
        XCTAssertNil(Machine().after(.opened(.allowed), .lost(.allowed)).page)
        XCTAssertEqual(Machine().after(.opened(.memory), .lost(.allowed)).page, .memory)
        XCTAssertNil(Machine().after(.opened(.memory), .startedOver).page)
        XCTAssertNil(Machine().after(.opened(.edit), .startedOver).page)
    }
}

final class AidenBotIdentityEditTests: XCTestCase {
    func testAnEditShowsOnTopOfWhatWasReadAndKeepsTheRest() throws {
        let bot = try BotPageFixtures.bot()
        var edits = AidenPendingEdits<AidenBotIdentityEdit>()
        XCTAssertTrue(edits.adopt(bot, readAt: edits.readMark))
        let first = edits.enqueue(AidenBotIdentityEdit(patch: try AidenBotIdentityPatch(name: "Renamed")))
        _ = edits.enqueue(AidenBotIdentityEdit(patch: try AidenBotIdentityPatch(purpose: "Plans trips")))
        XCTAssertEqual(edits.shown?.name, "Renamed")
        XCTAssertEqual(edits.shown?.purpose, "Plans trips")
        XCTAssertEqual(edits.shown?.avatar.asset, bot.avatar.asset)
        XCTAssertEqual(edits.shown?.revision, bot.revision)
        edits.fail(first)
        XCTAssertEqual(edits.shown?.name, bot.name, "only the one that failed is taken back")
        XCTAssertEqual(edits.shown?.purpose, "Plans trips")
    }
}

// MARK: - Bots home

final class AidenBotsHomeListMachineTests: XCTestCase {
    private typealias Machine = AidenBotsHomeListMachine
    private let studio = AidenBotsHomeScope(instanceID: "studio", deviceID: "phone")
    private let laptop = AidenBotsHomeScope(instanceID: "laptop", deviceID: "phone")

    private func reading(_ reach: Machine.Reach = .connected) -> Machine { Machine().after(.asked(studio, reach)) }

    func testAnOldTokenChangesNothingInAnyState() {
        expectIgnored([.savedListRead(99, hasList: true), .loaded(99, nil), .failed(99, "No", hasList: false)], in: [
            "closed": Machine(), "reading": reading(), "waiting": reading(.connecting).after(.savedListRead(1, hasList: false)),
            "settled": reading().after(.loaded(1, nil)),
        ])
    }

    func testTheListIsForgottenOnlyForAnotherComputer() {
        var machine = Machine()
        XCTAssertEqual(machine.handle(.asked(studio, .connected)), [.forgetList, .read(1)])
        XCTAssertEqual(machine.handle(.asked(studio, .connected)), [.read(2)])
        XCTAssertEqual(machine.handle(.asked(laptop, .connected)), [.forgetList, .read(3)])
        XCTAssertEqual(machine.handle(.closed), [.forgetList])
        XCTAssertNil(machine.scope)
    }

    func testConnectingWithNothingSavedIsNotAnEmptyList() {
        let machine = reading(.connecting).after(.savedListRead(1, hasList: false))
        XCTAssertEqual(machine.state, .waiting(studio))
        XCTAssertTrue(machine.isLoading)
        XCTAssertEqual(reading(.connecting).after(.savedListRead(1, hasList: true)).note, .offline)
    }

    func testOfflineSaysSoOnlyOverASavedList() {
        XCTAssertFalse(reading(.offline).isLoading)
        XCTAssertEqual(reading(.offline).after(.savedListRead(1, hasList: true)).state, .settled(studio, .offline))
        XCTAssertEqual(reading(.offline).after(.savedListRead(1, hasList: false)).state, .settled(studio, nil))
    }

    func testAReadThatFailsKeepsTheSavedListAndSaysWhatIsShown() {
        let machine = reading().after(.savedListRead(1, hasList: true))
        XCTAssertTrue(machine.isLoading)
        XCTAssertEqual(machine.after(.failed(1, "No", hasList: true)).note, .couldNotRefresh)
        XCTAssertEqual(machine.after(.failed(1, "No", hasList: false)).note, .failed("No"))
        XCTAssertEqual(machine.after(.loaded(1, .partlyRead)).note, .partlyRead)
        XCTAssertNil(machine.after(.loaded(1, nil)).note)
    }
}

final class AidenBotTemplateStartMachineTests: XCTestCase {
    private typealias Machine = AidenBotTemplateStartMachine
    private let studio = AidenBotsHomeScope(instanceID: "studio", deviceID: "phone")
    private let laptop = AidenBotsHomeScope(instanceID: "laptop", deviceID: "phone")
    private let first = UUID()
    private let second = UUID()

    private var starting: Machine {
        Machine().after(.used(scope: studio, presetID: "meals", version: 1, key: first))
    }

    func testAnOldKeyChangesNothingInAnyState() {
        expectIgnored([.made(second), .failed(second, "No", mayHaveArrived: true), .lapsed(second)], in: [
            "idle": Machine(), "starting": starting, "failed": starting.after(.failed(first, "No", mayHaveArrived: true)),
        ])
    }

    func testOneTemplateAtATime() {
        expectRefused(.used(scope: studio, presetID: "trips", version: 1, key: second), "used", in: ["starting": starting])
        expectRefused(.couldNotOpen("No"), "couldNotOpen", in: ["starting": starting])
    }

    func testOnlyTheSameTemplateInTheSameVersionOnTheSameComputerUsesALostAttemptsKeyAgain() {
        func next(_ scope: AidenBotsHomeScope, _ preset: String, _ version: Int?) -> [Machine.Effect] {
            var machine = starting.after(.failed(first, "No", mayHaveArrived: true))
            return machine.handle(.used(scope: scope, presetID: preset, version: version, key: second))
        }
        XCTAssertEqual(next(studio, "meals", 1), [.make(.init(scope: studio, presetID: "meals", version: 1, key: first))])
        XCTAssertEqual(next(laptop, "meals", 1), [.make(.init(scope: laptop, presetID: "meals", version: 1, key: second))])
        XCTAssertEqual(next(studio, "meals", 2), [.make(.init(scope: studio, presetID: "meals", version: 2, key: second))])
        XCTAssertEqual(next(studio, "trips", 1), [.make(.init(scope: studio, presetID: "trips", version: 1, key: second))])
        var lapsed = starting.after(.lapsed(first))
        XCTAssertEqual(
            lapsed.handle(.used(scope: laptop, presetID: "meals", version: 1, key: second)),
            [.make(.init(scope: laptop, presetID: "meals", version: 1, key: second))],
            "A lapsed key from one computer must never be reused on another"
        )
        var refused = starting.after(.failed(first, "No", mayHaveArrived: false))
        XCTAssertEqual(
            refused.handle(.used(scope: studio, presetID: "meals", version: 1, key: second)),
            [.make(.init(scope: studio, presetID: "meals", version: 1, key: second))]
        )
    }

    func testScopeChangeClearsInFlightAndKeptRetries() {
        var changed = starting.after(.scopeChanged)
        XCTAssertFalse(changed.isStarting)
        XCTAssertEqual(changed.state, .idle(retry: nil))
        XCTAssertEqual(changed.after(.failed(first, "Stale", mayHaveArrived: true)).state, .idle(retry: nil))
        XCTAssertEqual(
            changed.handle(.used(scope: studio, presetID: "meals", version: 1, key: second)),
            [.make(.init(scope: studio, presetID: "meals", version: 1, key: second))]
        )
    }

    func testWhatWentWrongIsSaidUntilTheNextTryOrList() {
        let failed = starting.after(.failed(first, "No", mayHaveArrived: true))
        XCTAssertEqual(failed.message, "No")
        XCTAssertNil(failed.after(.used(scope: studio, presetID: "meals", version: 1, key: second)).message)
        XCTAssertEqual(failed.after(.listRead).state, .idle(retry: .init(scope: studio, presetID: "meals", version: 1, key: first)))
        XCTAssertEqual(Machine().after(.couldNotOpen("Not listed")).message, "Not listed")
        XCTAssertNil(starting.after(.made(first)).message)
        XCTAssertFalse(starting.after(.lapsed(first)).isStarting)
    }
}

final class AidenBotsHomeSheetMachineTests: XCTestCase {
    private typealias Machine = AidenBotsHomeSheetMachine

    private let failure = AidenBotCreateFlow.Failure(
        message: "No", input: AidenBotCreateInput(name: "Scout", purpose: "Finds things")
    )

    func testABotOpenedAgainIsLetGoOnlyWhenItWasNotSent() {
        let retrying = Machine().after(.opened(.create(retrying: failure)))
        XCTAssertEqual(retrying.retrying, failure)
        var closed = retrying
        XCTAssertEqual(closed.handle(.closed), [.letGo(failure)])
        XCTAssertEqual(closed.state, .closed)
        var sent = retrying
        XCTAssertEqual(sent.handle(.sent), [])
        XCTAssertEqual(sent.sheet?.id, retrying.sheet?.id, "the sheet isn't rebuilt as it sends")
        XCTAssertEqual(sent.handle(.closed), [])
        var replaced = retrying
        XCTAssertEqual(replaced.handle(.opened(.templates)), [.letGo(failure)])
    }

    func testSendingWithNoNewBotSheetChangesNothing() {
        expectIgnored([.sent], in: ["closed": Machine(), "templates": Machine().after(.opened(.templates))])
        expectIgnored([.closed], in: ["closed": Machine()])
    }
}

// MARK: - A Bot's route

final class AidenBotRouteMachineTests: XCTestCase {
    private typealias Machine = AidenBotRouteMachine

    private func noChat(canStart: Bool = true) -> Machine {
        Machine().after(.asked, .foundNoChat(1, name: "Scout", canStart: canStart))
    }

    func testAnOldTokenChangesNothingInAnyState() {
        expectIgnored([.foundSession(99), .foundNoChat(99, name: "Scout", canStart: true), .foundNothing(99, "Gone")], in: [
            "loading": Machine().after(.asked), "session": Machine().after(.asked, .foundSession(1)),
            "noChat": noChat(), "starting": noChat().after(.startAsked), "unavailable": Machine().after(.asked, .foundNothing(1, "Gone")),
        ])
    }

    func testAFirstChatIsStartedOnceAndOnlyWhereItCanBe() {
        expectRefused(.startAsked, "startAsked", in: ["loading": Machine(), "session": Machine().after(.asked, .foundSession(1))])
        expectRefused(.startAsked, "startAsked", in: ["noChat": noChat(canStart: false)])
        expectRefused(.startAsked, "startAsked", in: ["noChat": noChat().after(.startAsked)])
        var machine = noChat()
        XCTAssertEqual(machine.handle(.startAsked), [.start])
        XCTAssertEqual(machine.state, .noChat(name: "Scout", start: .starting))
        XCTAssertEqual(machine.after(.startFailed).state, .noChat(name: "Scout", start: .ready))
        XCTAssertEqual(
            machine.after(.asked, .foundNoChat(2, name: "Scout", canStart: true)).state, .noChat(name: "Scout", start: .starting),
            "a read meanwhile doesn't offer it a second time"
        )
        XCTAssertEqual(machine.handle(.started), [.read(2)])
        XCTAssertEqual(machine.state, .loading)
    }

    func testWhatWasFoundStaysThroughAnotherRead() {
        var machine = Machine().after(.asked, .foundSession(1))
        XCTAssertEqual(machine.handle(.asked), [.read(2)])
        XCTAssertEqual(machine.state, .session)
        expectIgnored([.started, .startFailed], in: ["session": machine])
    }
}
