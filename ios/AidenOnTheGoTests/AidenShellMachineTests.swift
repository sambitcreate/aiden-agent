#if DEBUG
import XCTest
@testable import AidenOnTheGo

/// Every move the shell's machines allow, and the ones they refuse.
@MainActor
final class AidenShellMachineTests: XCTestCase {
    private func chat(_ id: String) -> AidenHostObjectID {
        AidenHostObjectID(instanceId: "studio", deviceId: "phone", objectId: id)
    }

    // MARK: The chat a shortcut opens with the microphone or the camera

    func testAChatLaunchWaitsOnlyForItsOwnChat() {
        typealias Machine = AidenChatLaunchMachine
        let states: [Machine.State] = [.idle, .waiting(chat("one"), .voice), .waiting(chat("one"), .camera)]
        for start in states {
            func after(_ event: Machine.Event) -> Machine.State {
                var machine = Machine()
                if case .waiting(let chat, let action) = start { machine.handle(.asked(chat, action)) }
                XCTAssertEqual(machine.state, start)
                machine.handle(event)
                return machine.state
            }
            XCTAssertEqual(after(.asked(chat("two"), .camera)), .waiting(chat("two"), .camera), "the newest request wins")
            XCTAssertEqual(after(.wentElsewhere), .idle)
            XCTAssertEqual(after(.closed(chat("one"))), .idle)
            XCTAssertEqual(after(.closed(chat("two"))), start, "another chat's screen going says nothing")
        }

        var machine = Machine()
        machine.handle(.asked(chat("one"), .voice))
        XCTAssertEqual(machine.chat(starting: .voice), chat("one"))
        XCTAssertNil(machine.chat(starting: .camera), "one request never opens both")
    }
}
#endif
