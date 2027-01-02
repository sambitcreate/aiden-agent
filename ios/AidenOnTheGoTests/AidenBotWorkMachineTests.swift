import XCTest

#if canImport(AidenOnTheGo)
    @testable import AidenOnTheGo
#else
    @testable import AidenAgent
#endif

extension AidenBotFileDocumentMachine: BotPageMachine {}
extension AidenBotChatToolsMachine: BotPageMachine {}
extension AidenBotRoutinesMachine: BotPageMachine {}
extension AidenBotRoutineSaveMachine: BotPageMachine {}
extension AidenBotCreateCatalogMachine: BotPageMachine {}

// MARK: - A Bot's file

final class AidenBotFileDocumentMachineTests: XCTestCase {
    private typealias Machine = AidenBotFileDocumentMachine

    private func file(_ id: String = "notes", _ content: String = "Words", version: String = "1") -> AidenWorkspaceFileDocument {
        // Every value here is built from literals.
        try! JSONDecoder().decode(AidenWorkspaceFileDocument.self, from: JSONSerialization.data(withJSONObject: [
            "id": "file_\(String(repeating: id == "notes" ? "N" : "P", count: 43))", "displayPath": "\(id).md",
            "content": content, "version": version, "truncated": false,
        ] as [String: Any]))
    }

    private let why = AidenBotFileDocumentMachine.Notice(message: "No")
    private var opening: Machine { Machine().after(.openAsked(fileID: "notes")) }
    private var editing: Machine { opening.after(.read(1, file())) }
    private var saving: Machine { editing.after(.edited("Mine"), .saveAsked) }
    private var reloading: Machine { editing.after(.edited("Mine"), .reloadAsked) }

    func testAnOldTokenChangesNothingInAnyState() {
        expectIgnored([.read(99, file("plan")), .saved(99, file("plan")), .failed(99, why), .stopped(99)], in: [
            "closed": Machine(), "opening": opening, "editing": editing, "saving": saving, "reloading": reloading,
        ])
    }

    func testTheFileTappedLastIsTheOneThatOpens() {
        var machine = opening
        XCTAssertEqual(machine.handle(.openAsked(fileID: "plan")), [.read(2, fileID: "plan")])
        XCTAssertEqual(machine.openingFileID, "plan")
        XCTAssertEqual(machine.handle(.read(1, file("notes"))), [])
        XCTAssertNil(machine.editing)
        XCTAssertEqual(machine.after(.read(2, file("plan"))).editing?.document, file("plan"))
    }

    func testASaveSendsTheWordsAndVersionAndKeepsWhatWasTypedSince() {
        var machine = editing.after(.edited("Mine"))
        XCTAssertEqual(machine.handle(.saveAsked), [.write(2, file(), content: "Mine")])
        let saved = file("notes", "Mine", version: "2")
        XCTAssertEqual(machine.after(.saved(2, saved)).editing, .init(document: saved, draft: "Mine"))
        XCTAssertEqual(machine.after(.saved(2, saved)).editing?.isDirty, false)
        let typedOn = machine.after(.edited("Mine, and more"), .saved(2, saved))
        XCTAssertEqual(typedOn.editing, .init(document: saved, draft: "Mine, and more"))
        XCTAssertEqual(typedOn.editing?.isDirty, true)
        XCTAssertFalse(typedOn.isSaving)
    }

    func testAFailureKeepsTheWordsAndOnlyAReloadReplacesThem() {
        let conflict = Machine.Notice(message: "Changed", offersReload: true)
        let failed = saving.after(.failed(2, conflict))
        XCTAssertEqual(failed.editing?.draft, "Mine")
        XCTAssertEqual(failed.notice, conflict)
        XCTAssertNil(failed.after(.noticeDismissed).notice)
        var machine = failed
        XCTAssertEqual(machine.handle(.reloadAsked), [.read(3, fileID: file().id)])
        XCTAssertNil(machine.notice)
        XCTAssertEqual(machine.after(.failed(3, why)).editing?.draft, "Mine")
        XCTAssertEqual(machine.after(.stopped(3)).editing?.draft, "Mine")
        XCTAssertEqual(machine.after(.read(3, file("notes", "Theirs"))).editing?.draft, "Theirs")
    }

    func testOneThingAtATimeForAnOpenFile() {
        expectRefused(.saveAsked, "saveAsked", in: ["closed": Machine(), "opening": opening, "editing": saving])
        expectRefused(.saveAsked, "saveAsked", in: ["editing": reloading])
        expectRefused(.reloadAsked, "reloadAsked", in: ["closed": Machine(), "opening": opening, "editing": saving])
        expectRefused(.edited("x"), "edited", in: ["closed": Machine(), "opening": opening])
    }

    func testAFileThatWontOpenLeavesNothingOpen() {
        let failed = opening.after(.failed(1, why))
        XCTAssertEqual(failed.state, .closed)
        XCTAssertEqual(failed.notice, why)
        XCTAssertEqual(opening.after(.stopped(1)).state, .closed)
    }

    func testClosingDropsTheFileButNotOneTappedSince() {
        XCTAssertEqual(saving.after(.closed).state, .closed)
        XCTAssertNil(saving.after(.closed, .saved(2, file())).editing)
        expectIgnored([.closed], in: ["closed": Machine(), "opening": opening])
        XCTAssertEqual(saving.after(.accessEnded).state, .closed)
    }
}

// MARK: - What a Bot's chat can use

final class AidenBotChatToolsMachineTests: XCTestCase {
    private typealias Machine = AidenBotChatToolsMachine

    private let context = AidenRemoteRequestContext(instanceId: "studio", deviceId: "phone", generation: 1)

    private func live() throws -> Machine {
        Machine().after(.asked, .loaded(1, try BotPageFixtures.bot(), try BotPageFixtures.catalog(revision: "live"), context))
    }

    private func copy() throws -> Machine.Shown {
        .init(bot: try BotPageFixtures.bot(["name": "Older"]), catalog: try BotPageFixtures.catalog(revision: "older"))
    }

    func testAnOldTokenChangesNothingInAnyState() throws {
        let bot = try BotPageFixtures.bot()
        let catalog = try BotPageFixtures.catalog(revision: "other")
        let failed = try live().after(.asked, .failed(2, "No"))
        expectIgnored(
            [.savedCopy(99, try copy()), .loaded(99, bot, catalog, context), .failed(99, "No"), .stopped(99), .revoked(99)],
            in: ["none": Machine(), "loading": Machine().after(.asked), "live": try live(), "failed": failed]
        )
    }

    func testASavedCopyShowsUntilTheComputerAnswersAndNeverAfter() throws {
        let saved = Machine().after(.asked, .savedCopy(1, try copy()))
        XCTAssertEqual(saved.shown.bot?.name, "Older")
        XCTAssertNil(saved.liveContext)
        let again = try live().after(.asked, .savedCopy(2, try copy()))
        XCTAssertEqual(again.shown.catalog?.revision, "live")
        XCTAssertEqual(again.liveContext, context)
    }

    /// The phone kept nothing for this Bot: what shows isn't taken away.
    func testAnEmptySavedCopyTakesNothingAway() throws {
        let failed = try live().after(.asked, .failed(2, "No"), .asked, .savedCopy(3, .init()))
        XCTAssertNotNil(failed.shown.bot)
        XCTAssertNotNil(failed.shown.catalog)
    }

    func testAFailureKeepsTheBotButIsNoLongerTheComputersWord() throws {
        let failed = try live().after(.asked, .failed(2, "No"))
        XCTAssertNotNil(failed.shown.bot)
        XCTAssertNil(failed.liveContext)
        XCTAssertEqual(failed.failure, "No")
        XCTAssertNil(failed.after(.asked).failure, "nothing is wrong while it is being tried again")
        XCTAssertEqual(failed.after(.asked, .stopped(3)).failure, "No")
    }

    func testAReadCalledOffLeavesWhatShowed() throws {
        XCTAssertEqual(try live().after(.asked, .stopped(2)).state, try live().state)
        XCTAssertEqual(try live().after(.asked, .revoked(2)).state, .settled(.none))
        XCTAssertEqual(try live().after(.reset).state, .settled(.none))
    }
}

// MARK: - A Bot's routines

final class AidenBotRoutinesMachineTests: XCTestCase {
    private typealias Machine = AidenBotRoutinesMachine

    private func routine(_ id: String, enabled: Bool = true, revision: Int = 1) -> AidenBotRoutine {
        // Every value here is built from literals.
        try! AidenRemoteJSONDecoder.decode(AidenBotRoutine.self, from: JSONSerialization.data(withJSONObject: [
            "id": id, "botId": "bot_scout", "name": id, "message": "What's on?",
            "schedule": ["kind": "daily", "time": "08:00"], "timezone": "UTC", "label": "Every day at 8:00 AM",
            "enabled": enabled, "updatedAt": "2026-12-01T08:00:00.000Z", "revision": "revision_\(revision)",
        ] as [String: Any]))
    }

    private var brief: AidenBotRoutine { routine("brief") }
    private var off: AidenBotRoutine { routine("brief", enabled: false, revision: 2) }
    private var loaded: Machine { Machine().after(.asked, .loaded(1, [brief])) }

    func testAnOldTokenChangesNothingInAnyState() {
        expectIgnored([.savedCopy(99, [off]), .loaded(99, [off]), .failed(99, "No"), .stopped(99)], in: [
            "cold": Machine(), "reading": Machine().after(.asked), "loaded": loaded, "again": loaded.after(.asked),
            "failed": Machine().after(.asked, .failed(1, "No")),
        ])
    }

    func testAChangeMakesTheReadBeforeItStale() {
        let changes: [Machine] = [
            loaded.after(.asked, .flipped(id: "brief", on: false), .flipSaved(id: "brief", off)),
            loaded.after(.asked, .saved(off)),
        ]
        for change in changes {
            var machine = change
            XCTAssertEqual(machine.handle(.loaded(2, [brief])), [.read(3)], "it is asked for again instead")
            XCTAssertEqual(machine.routines, [off])
            XCTAssertEqual(machine.after(.loaded(3, [off, routine("review")])).routines.count, 2)
        }
        var deleted = loaded.after(.asked, .deleted(id: "brief"))
        XCTAssertEqual(deleted.handle(.loaded(2, [brief])), [.read(3)])
        XCTAssertEqual(deleted.routines, [])
    }

    func testASwitchShowsAtOnceOnePerRoutineAndGoesBackWhenRefused() {
        var machine = loaded
        XCTAssertEqual(machine.handle(.flipped(id: "brief", on: false)), [.send(brief, on: false)])
        XCTAssertFalse(machine.isOn(brief))
        expectRefused(.flipped(id: "brief", on: true), "flipped", in: ["loaded": machine])
        expectRefused(.flipped(id: "gone", on: true), "flipped", in: ["loaded": machine])
        expectRefused(.flipped(id: "brief", on: true), "flipped", in: ["cold": Machine(), "failed": Machine().after(.asked, .failed(1, "No"))])
        XCTAssertTrue(machine.after(.flipStopped(id: "brief")).isOn(brief))
        XCTAssertEqual(machine.handle(.flipFailed(id: "brief", "Not saved")), [.read(2)])
        XCTAssertTrue(machine.isOn(brief))
        XCTAssertEqual(machine.message, "Not saved")
        XCTAssertEqual(machine.after(.loaded(2, [brief])).message, "Not saved", "the read it caused doesn't clear it")
        XCTAssertNil(machine.after(.loaded(2, [brief]), .asked, .loaded(3, [brief])).message)
    }

    func testWhatShowedStaysThroughAFailureAndACalledOffRead() {
        let failed = loaded.after(.asked, .failed(2, "No"))
        XCTAssertEqual(failed.routines, [brief])
        XCTAssertEqual(failed.message, "No")
        XCTAssertEqual(loaded.after(.asked, .stopped(2)), loaded.after(.asked, .stopped(2)))
        XCTAssertEqual(loaded.after(.asked, .stopped(2)).routines, [brief])
        XCTAssertEqual(Machine().after(.asked, .failed(1, "No")).state, .failed)
        XCTAssertEqual(Machine().after(.asked, .failed(1, "No"), .asked).state, .cold(.init(token: 2)))
    }

    func testACalledOffFollowUpReadClearsTheFlipErrorReason() {
        let stopped = loaded.after(.flipped(id: "brief", on: false), .flipFailed(id: "brief", "Not saved"), .stopped(2))
        XCTAssertEqual(stopped.message, "Not saved")
        let refreshed = stopped.after(.asked, .loaded(3, [brief]))
        XCTAssertNil(refreshed.message, "A later clean refresh must not resurrect the cancelled flip's error")
    }

    func testASavedRoutineKeepsItsPlaceAndANewOneGoesLast() {
        let two = Machine().after(.asked, .loaded(1, [brief, routine("review")]))
        XCTAssertEqual(two.after(.saved(off)).routines.map(\.id), ["brief", "review"])
        XCTAssertEqual(two.after(.saved(routine("new"))).routines.map(\.id), ["brief", "review", "new"])
    }

    func testASavedCopyNeverReplacesTheComputersAnswer() {
        let saved = Machine().after(.asked, .savedCopy(1, [brief]))
        XCTAssertEqual(saved.routines, [brief])
        XCTAssertEqual(saved.after(.loaded(1, [off])).routines, [off])
        XCTAssertEqual(loaded.after(.asked, .savedCopy(2, [off])).routines, [brief])
    }
}

final class AidenBotRoutineSaveMachineTests: XCTestCase {
    private typealias Machine = AidenBotRoutineSaveMachine

    private let first = UUID()
    private let second = UUID()

    private func request(hour: Int = 8) -> AidenBotRoutineCreateRequest {
        var draft = AidenBotRoutineDraft()
        draft.name = "Brief"
        draft.message = "What's on?"
        draft.hour = hour
        // A literal, valid draft.
        return try! draft.createRequest(timezone: "UTC")
    }

    private var creating: Machine { Machine().after(.createAsked(request(), newKey: first)) }
    private var change: AidenBotRoutineUpdateRequest { try! AidenBotRoutineUpdateRequest(name: "Evening") }

    func testALostCreateKeepsItsKeyForTheSameWordsOnly() {
        let lost = creating.after(.failed("No answer", mayHaveArrived: true))
        var same = lost
        XCTAssertEqual(same.handle(.createAsked(request(), newKey: second)), [.create(.init(request: request(), key: first))])
        var changed = lost
        XCTAssertEqual(
            changed.handle(.createAsked(request(hour: 9), newKey: second)),
            [.create(.init(request: request(hour: 9), key: second))]
        )
        var refused = creating.after(.failed("Too long", mayHaveArrived: false))
        XCTAssertEqual(refused.handle(.createAsked(request(), newKey: second)), [.create(.init(request: request(), key: second))])
        var stopped = creating.after(.stopped)
        XCTAssertEqual(stopped.handle(.createAsked(request(), newKey: second)), [.create(.init(request: request(), key: first))])
    }

    func testALostCreateIsLookedForInTheListAndARefusedOneIsNot() {
        var lost = creating
        XCTAssertEqual(lost.handle(.failed("No answer", mayHaveArrived: true)), [.reread(nil)])
        XCTAssertEqual(lost.message, "No answer")
        var refused = creating
        XCTAssertEqual(refused.handle(.failed("Too long", mayHaveArrived: false)), [])
    }

    func testARoutineThatMovedOnClosesTheEditorAndSaysWhyInTheList() {
        var machine = Machine().after(.updateAsked(change))
        XCTAssertEqual(machine.handle(.outdated("Changed")), [.reread("Changed"), .close])
        XCTAssertTrue(machine.isBusy, "nothing can be sent while the sheet leaves")
        var deleting = Machine().after(.deleteAsked)
        XCTAssertEqual(deleting.handle(.landed), [.close])
    }

    func testOneThingIsSentAtATime() {
        let busy: KeyValuePairs<String, Machine> = [
            "creating": creating, "updating": Machine().after(.updateAsked(change)),
            "deleting": Machine().after(.deleteAsked), "done": creating.after(.landed),
        ]
        expectRefused(.createAsked(request(), newKey: second), "createAsked", in: busy)
        expectRefused(.updateAsked(change), "updateAsked", in: busy)
        expectRefused(.deleteAsked, "deleteAsked", in: busy)
        expectRefused(.landed, "landed", in: ["editing": Machine(), "done": creating.after(.landed)])
        expectRefused(.stopped, "stopped", in: ["editing": Machine(), "done": creating.after(.landed)])
    }
}

// MARK: - New Bot's models

final class AidenBotCreateCatalogMachineTests: XCTestCase {
    private typealias Machine = AidenBotCreateCatalogMachine

    private let studio = AidenNewWorkTarget(instanceId: "studio")
    private let laptop = AidenNewWorkTarget(instanceId: "laptop")

    private func offer(_ revision: String = "1", allowsNoModel: Bool = false, hasModel: Bool = true) throws -> Machine.Offer {
        let catalog = try BotPageFixtures.catalog(revision: revision)
        return .init(
            catalog: catalog,
            recommended: hasModel
                ? try aidenBotEditorResolvedDraft(mode: .create(defaultAccess: .recommended), catalog: catalog, bot: nil)
                : nil,
            allowsNoModel: allowsNoModel
        )
    }

    private func ready() throws -> Machine {
        Machine(target: studio).after(.started(studio), .offered(1, try offer(), isSaved: false))
    }

    func testAnOldTokenChangesNothingInAnyState() throws {
        expectIgnored([.offered(99, try offer("2"), isSaved: false), .failed(99, "No"), .stopped(99)], in: [
            "loading": Machine(target: studio).after(.started(studio)), "ready": try ready(),
            "failed": Machine(target: studio).after(.started(studio), .failed(1, "No")),
        ])
    }

    func testOneComputersModelsNeverLandOnAnother() throws {
        let moved = Machine(target: studio).after(.started(studio), .started(laptop))
        XCTAssertNil(moved.after(.offered(1, try offer(), isSaved: false)).catalog)
        let fromReady = try ready().after(.started(laptop))
        XCTAssertNil(fromReady.catalog)
        XCTAssertNil(fromReady.draft, "the last one's pick doesn't come along")
        XCTAssertNotNil(try ready().after(.started(studio)).catalog, "a page over the sheet closed")
    }

    func testTryAgainTakesTheErrorAway() {
        let failed = Machine(target: studio).after(.started(studio), .failed(1, "No"))
        XCTAssertEqual(failed.failure, "No")
        XCTAssertNil(failed.after(.askedAgain).failure)
        XCTAssertNil(failed.after(.connected).failure)
    }

    func testAPickStaysWhileTheComputerStillOffersIt() throws {
        var picked = try XCTUnwrap(try ready().draft)
        picked.selectModel(providerID: "provider_fixture", modelID: "vision_model_fixture", catalog: try offer().catalog)
        let machine = try ready().after(.picked(picked), .askedAgain, .offered(2, try offer("2"), isSaved: false))
        XCTAssertEqual(machine.draft, picked)
        XCTAssertEqual(machine.catalog?.revision, "2")
        expectRefused(.picked(picked), "picked", in: [
            "loading": Machine(target: studio), "failed": Machine(target: studio).after(.started(studio), .failed(1, "No")),
        ])
        let retried = Machine(target: studio, draft: picked).after(.started(studio), .offered(1, try offer(), isSaved: false))
        XCTAssertEqual(retried.draft, picked, "what Try Again brought back")
    }

    func testAComputerWithNoModelSaysWhetherABotCanStartThere() throws {
        let start = Machine(target: studio).after(.started(studio))
        XCTAssertTrue(start.after(.offered(1, try offer(allowsNoModel: true, hasModel: false), isSaved: false)).needsModel)
        let unusable = start.after(.offered(1, try offer(hasModel: false), isSaved: false))
        XCTAssertFalse(unusable.needsModel)
        XCTAssertNil(unusable.draft)
        XCTAssertNotNil(unusable.catalog)
    }

    func testASavedCopyNeverReplacesTheComputersAnswerAndAFailureKeepsIt() throws {
        let again = try ready().after(.askedAgain)
        XCTAssertEqual(again.after(.offered(2, try offer("saved"), isSaved: true)).catalog?.revision, "1")
        XCTAssertEqual(again.after(.failed(2, "No")), again.after(.stopped(2)))
        XCTAssertNil(again.after(.failed(2, "No")).failure)
        XCTAssertEqual(try ready().after(.connected), try ready())
    }
}
