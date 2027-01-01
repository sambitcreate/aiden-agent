#if DEBUG
import XCTest
@testable import AidenOnTheGo

/// Every move the new-chat composer's machines allow, and the ones they refuse.
@MainActor
final class AidenNewChatMachineTests: XCTestCase {
    // MARK: Which computer Home is aimed at

    private final class Picker {}
    private let picker = Picker()
    private let otherPicker = Picker()

    private func look(
        _ machine: String?, last: String? = nil, canStart: Bool = true, in picker: Picker? = nil
    ) -> AidenNewChatAimMachine.Event {
        .looked(AidenNewChatAimMachine.Look(
            picker: ObjectIdentifier(picker ?? self.picker), machine: machine, last: last, canStart: canStart
        ))
    }

    func testHomeAimsAtTheLastComputerItUsedElseTheDefault() {
        typealias Machine = AidenNewChatAimMachine
        let cases: [(event: Machine.Event, effects: [Machine.Effect])] = [
            (look("studio"), []),
            (look("studio", last: "studio"), []),
            (look("studio", last: "mini"), [.pick("mini")]),
            (look(nil, last: "mini", canStart: false), [.pick("mini")]),
            (look(nil, canStart: false), [.startOver]),
            (look("studio", canStart: false), [.startOver]),
        ]
        for start in [Machine(), { var followed = Machine(); _ = followed.handle(look("studio")); return followed }()] {
            for (event, effects) in cases {
                var machine = start
                XCTAssertEqual(machine.handle(event), effects, "\(event) from \(start.state)")
                XCTAssertEqual(machine.state, .following(picker: ObjectIdentifier(picker)))
            }
        }
    }

    func testAPickedComputerHoldsWhileItCanTakeAChat() {
        var machine = AidenNewChatAimMachine()
        _ = machine.handle(look("studio", last: "mini"))
        XCTAssertEqual(machine.handle(.pickedByHand(picker: ObjectIdentifier(picker), machine: "studio")), [])
        let picked = machine

        XCTAssertEqual(machine.handle(look("studio", last: "mini")), [], "Home's own choice doesn't come back over it")
        XCTAssertEqual(machine.state, picked.state)

        XCTAssertEqual(machine.handle(look("studio", last: "mini", canStart: false)), [.pick("mini")])
        XCTAssertEqual(machine.state, .following(picker: ObjectIdentifier(picker)))

        machine = picked
        XCTAssertEqual(
            machine.handle(look("studio", last: "mini", in: otherPicker)), [.pick("mini")],
            "A choice made on one picker says nothing about another"
        )
    }

    // MARK: Home's Sends

    private typealias Sending = AidenNewChatSendMachine

    private func send(_ prompt: String, on machine: String? = nil) -> Sending.Send {
        Sending.Send(id: UUID(), prompt: prompt, machine: machine)
    }

    private func chat(_ id: String) -> AidenHostObjectID {
        AidenHostObjectID(instanceId: "studio", deviceId: "phone", objectId: id)
    }

    private func sending(_ events: Sending.Event...) -> Sending {
        var machine = Sending()
        for event in events { _ = machine.handle(event) }
        return machine
    }

    func testOnlyTheNewestSendOpensItsChatAndOnlyOnHome() {
        let first = send("one"), second = send("two")
        var machine = sending(.sent(first), .sent(second))
        XCTAssertEqual(machine.inFlight, [first, second])
        XCTAssertEqual(machine.handle(.started(first.id, chat("c1"), isOnHome: true)), [.save])
        XCTAssertEqual(machine.state, .ready(chat("c1")))
        XCTAssertEqual(machine.handle(.started(second.id, chat("c2"), isOnHome: true)), [.save, .open(chat("c2"))])
        XCTAssertEqual(machine.inFlight, [])

        machine = sending(.sent(first))
        XCTAssertEqual(machine.handle(.started(first.id, chat("c1"), isOnHome: false)), [.save])
        XCTAssertEqual(machine.state, .ready(chat("c1")))
        XCTAssertEqual(machine.handle(.openedReady), [.open(chat("c1"))])
        XCTAssertEqual(machine.state, .quiet)
    }

    func testARefusedSendGivesItsWordsBackAndKeepsItsReason() {
        let first = send("one"), second = send("two")
        for reason in [Sending.Reason.needsChoice, .failed("No."), .failed(nil)] {
            var machine = sending(.sent(first), .sent(second))
            XCTAssertEqual(machine.handle(.refused(second.id, reason)), [.giveBack(second)])
            XCTAssertEqual(machine.state, .gaveBack(reason))
            XCTAssertEqual(machine.inFlight, [first])

            XCTAssertEqual(machine.handle(.started(first.id, chat("c1"), isOnHome: false)), [.save])
            XCTAssertEqual(machine.state, .gaveBack(reason), "The words are still in the field")
            XCTAssertEqual(machine.handle(.typed), [])
            XCTAssertEqual(machine.state, .quiet)
        }
    }

    func testWhatTheLineSaysGivesWayToTheNextThing() {
        let refused = send("one"), started = send("two")
        let lines: [(machine: Sending, state: Sending.State)] = [
            (sending(), .quiet),
            (sending(.foundNoComputer), .noComputer),
            (sending(.sent(refused), .refused(refused.id, .needsChoice)), .gaveBack(.needsChoice)),
            (sending(.sent(started), .started(started.id, chat("c1"), isOnHome: false)), .ready(chat("c1"))),
        ]
        for (from, state) in lines {
            XCTAssertEqual(from.state, state)
            for (event, next) in [(.foundNoComputer, .noComputer), (.sent(send("x")), .quiet), (.typed, .quiet)]
                as [(Sending.Event, Sending.State)] {
                var machine = from
                XCTAssertEqual(machine.handle(event), [])
                XCTAssertEqual(machine.state, next, "\(event) from \(state)")
            }
        }
    }

    func testASendThatAlreadyLandedChangesNothing() {
        let only = send("one")
        let landed = sending(.sent(only), .refused(only.id, .failed("No.")))
        for event in [Sending.Event.started(only.id, chat("c1"), isOnHome: true), .refused(only.id, .needsChoice)] {
            var machine = landed
            XCTAssertEqual(machine.handle(event), [])
            XCTAssertEqual(machine, landed)
        }
        _ = AidenMachineTrace.take(from: Sending.self)
        var machine = landed
        XCTAssertEqual(machine.handle(.openedReady), [], "Nothing is ready to open")
        XCTAssertEqual(AidenMachineTrace.take(from: Sending.self).map(\.event), ["openedReady"])
    }

    // MARK: Home's saved draft

    private typealias Drafting = AidenNewChatDraftMachine

    private func drafting(_ events: Drafting.Event...) -> Drafting {
        var machine = Drafting()
        for event in events { _ = machine.handle(event) }
        return machine
    }

    func testTheSavedDraftFillsOnlyAnEmptyFieldNothingHasChanged() {
        let cases: [(from: Drafting, saved: String?, fieldIsEmpty: Bool, effects: [Drafting.Effect])] = [
            (drafting(), "Saved", true, [.fill("Saved")]),
            (drafting(), "Saved", false, []),
            (drafting(), "", true, []),
            (drafting(), nil, true, []),
            (drafting(.fieldChanged("Typed")), "Saved", false, []),
            // Typed and rubbed out: the field is empty because the person wants it so.
            (drafting(.fieldChanged("T"), .fieldChanged("")), "Saved", true, []),
            (drafting(.wrote("", over: "Sent")), "Saved", true, []),
        ]
        for (from, saved, fieldIsEmpty, effects) in cases {
            var machine = from
            XCTAssertEqual(machine.handle(.readBack(saved: saved, fieldIsEmpty: fieldIsEmpty)), effects, "\(from)")
            XCTAssertEqual(machine.state, .inStep)
        }

        _ = AidenMachineTrace.take(from: Drafting.self)
        var machine = drafting(.readBack(saved: nil, fieldIsEmpty: true))
        XCTAssertEqual(machine.handle(.readBack(saved: "Again", fieldIsEmpty: true)), [])
        XCTAssertEqual(AidenMachineTrace.take(from: Drafting.self).map(\.event), ["readBack"])
    }

    func testOnlyTheEchoOfHomesOwnWriteIsntThePersonTyping() {
        for start in [drafting(), drafting(.readBack(saved: nil, fieldIsEmpty: true))] {
            var machine = start
            XCTAssertEqual(machine.handle(.wrote("Back", over: "")), [.save])
            XCTAssertEqual(machine.handle(.fieldChanged("Back")), [], "The field reporting what Home wrote")
            XCTAssertEqual(machine.handle(.fieldChanged("Back")), [.personTyped, .save], "The echo comes once")
            XCTAssertEqual(machine.handle(.fieldChanged("Back again")), [.personTyped, .save])

            XCTAssertEqual(machine.handle(.wrote("Same", over: "Same")), [.save])
            XCTAssertEqual(
                machine.handle(.fieldChanged("Same")), [.personTyped, .save],
                "Writing what was there changes no field, so no echo is due"
            )
        }
    }

    // MARK: Open, and back again

    private typealias Focus = AidenNewChatFocusMachine

    func testEveryMoveOfTheComposersFocus() {
        let moves: [(from: [Focus.Event], event: Focus.Event, to: Focus.State, effects: [Focus.Effect])] = [
            ([], .appeared, .resting, []),
            ([.appeared], .focused, .composing, []),
            ([.appeared, .focused], .unfocused, .resting, []),
            ([.appeared], .opened, .away(returns: false), []),
            ([.appeared, .focused], .opened, .away(returns: true), []),
            ([.appeared, .focused, .opened], .unfocused, .away(returns: true), []),
            ([.appeared, .focused, .opened], .closed(canReturn: true), .returning, [.raiseKeyboard]),
            ([.appeared, .focused, .opened], .closed(canReturn: false), .resting, []),
            ([.appeared, .opened], .closed(canReturn: true), .resting, []),
            ([.appeared, .focused, .opened], .focused, .composing, []),
            ([.appeared, .focused, .opened, .closed(canReturn: true)], .focused, .composing, [.stopWaiting]),
            ([.appeared, .focused, .opened, .closed(canReturn: true)], .keyboardStayedAway, .resting, []),
            ([.appeared, .focused, .opened, .closed(canReturn: true)], .opened, .away(returns: true), [.stopWaiting]),
            ([.appeared, .focused, .opened, .closed(canReturn: true)], .disappeared, .offScreen, [.stopWaiting]),
            ([.appeared, .focused, .opened, .closed(canReturn: true)], .drawerOpened, .covered(hasFocus: false), [.stopWaiting]),
            ([.appeared, .focused], .drawerOpened, .covered(hasFocus: false), []),
            // The field can have its focus back before the drawer has gone.
            ([.appeared, .focused, .drawerOpened], .focused, .covered(hasFocus: true), []),
            ([.appeared, .focused, .drawerOpened, .focused], .drawerClosed, .composing, []),
            ([.appeared, .focused, .drawerOpened], .drawerClosed, .resting, []),
            ([.appeared, .focused], .disappeared, .offScreen, []),
            // A page coming back can hand the field its focus before it has appeared.
            ([.appeared, .focused, .disappeared], .focused, .composing, []),
            ([.appeared, .focused, .disappeared, .focused], .appeared, .composing, []),
        ]
        for (from, event, to, effects) in moves {
            var machine = Focus()
            for event in from { _ = machine.handle(event) }
            let start = machine.state
            XCTAssertEqual(machine.handle(event), effects, "\(event) from \(start)")
            XCTAssertEqual(machine.state, to, "\(event) from \(start)")
        }
    }

    func testTheCardStaysOpenAndTheDockAwayUntilTheKeyboardIsBack() {
        var machine = Focus()
        func after(_ event: Focus.Event) -> [Bool] {
            _ = machine.handle(event)
            return [machine.isOpen, machine.holdsDockAway]
        }
        XCTAssertEqual(after(.appeared), [false, false])
        XCTAssertEqual(after(.focused), [true, false])
        XCTAssertEqual(after(.opened), [true, true])
        XCTAssertEqual(after(.unfocused), [true, true])
        XCTAssertEqual(after(.closed(canReturn: true)), [true, true])
        XCTAssertEqual(after(.focused), [true, false])
        XCTAssertEqual(after(.drawerOpened), [false, false])
    }

    func testAnOpenedOrClosedThingTheComposerNeverOpenedIsRefused() {
        _ = AidenMachineTrace.take(from: Focus.self)
        var machine = Focus()
        XCTAssertEqual(machine.handle(.opened), [])
        XCTAssertEqual(machine.state, .offScreen)
        _ = machine.handle(.appeared)
        XCTAssertEqual(machine.handle(.closed(canReturn: true)), [])
        XCTAssertEqual(machine.handle(.keyboardStayedAway), [])
        XCTAssertEqual(machine.state, .resting)
        XCTAssertEqual(AidenMachineTrace.take(from: Focus.self).count, 3)
    }

    // MARK: The model a new chat starts on

    func testAModelListCountsOnlyForTheComputerShown() {
        typealias Agent = AidenNewChatAgentMachine
        let moves: [(from: [Agent.Event], event: Agent.Event, to: Agent.State, effects: [Agent.Effect])] = [
            ([], .looked(at: nil), .hidden, []),
            ([], .looked(at: "a"), .reading(machine: "a"), [.read("a")]),
            ([.looked(at: "a")], .looked(at: "a"), .reading(machine: "a"), []),
            ([.looked(at: "a")], .looked(at: "b"), .reading(machine: "b"), [.read("b")]),
            ([.looked(at: "a")], .looked(at: nil), .hidden, [.stop]),
            ([.looked(at: "a")], .read(machine: "a", offersModels: true), .known(machine: "a"), []),
            ([.looked(at: "a")], .read(machine: "a", offersModels: false), .hidden, []),
            ([.looked(at: "a"), .looked(at: "b")], .read(machine: "a", offersModels: true), .reading(machine: "b"), []),
            ([.looked(at: "a"), .looked(at: nil)], .read(machine: "a", offersModels: true), .hidden, []),
            ([.looked(at: "a"), .read(machine: "a", offersModels: true)], .looked(at: "a"), .known(machine: "a"), [.read("a")]),
            ([.looked(at: "a"), .read(machine: "a", offersModels: true)], .looked(at: "b"), .reading(machine: "b"), [.read("b")]),
            ([.looked(at: "a"), .read(machine: "a", offersModels: true)], .looked(at: nil), .hidden, [.stop]),
            ([.looked(at: "a"), .read(machine: "a", offersModels: true)], .read(machine: "a", offersModels: false), .hidden, []),
        ]
        for (from, event, to, effects) in moves {
            var machine = Agent()
            for event in from { _ = machine.handle(event) }
            let start = machine.state
            XCTAssertEqual(machine.handle(event), effects, "\(event) from \(start)")
            XCTAssertEqual(machine.state, to, "\(event) from \(start)")
        }
    }
}
#endif
