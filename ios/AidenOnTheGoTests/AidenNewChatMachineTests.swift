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
    ) -> AidenHomeAimMachine.Event {
        .looked(AidenHomeAimMachine.Look(
            picker: ObjectIdentifier(picker ?? self.picker), machine: machine, last: last, canStart: canStart
        ))
    }

    func testHomeAimsAtTheLastComputerItUsedElseTheDefault() {
        typealias Machine = AidenHomeAimMachine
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
        var machine = AidenHomeAimMachine()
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
}
#endif
