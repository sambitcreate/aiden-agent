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

    // MARK: Finding a route's chat

    func testOnlyTheNewestChatLoadIsHeard() {
        typealias Machine = AidenChatRouteMachine
        let old = UUID(), new = UUID()
        for shown in [Machine.Shown.loading, .botChat(chat("bot")), .unavailable("Gone")] {
            var machine = Machine()
            _ = machine.handle(.connectionChanged(load: old))
            _ = machine.handle(.found(old, shown))
            XCTAssertEqual(machine.state, .settled(shown))

            for event in [Machine.Event.connectionChanged(load: new), .appeared(load: new)] {
                var loading = machine
                XCTAssertEqual(loading.handle(event), [.load(new)], "\(shown)")
                XCTAssertEqual(loading.state, .loading(new, over: shown))

                XCTAssertEqual(loading.handle(.found(old, .unavailable("Late"))), [])
                XCTAssertEqual(loading.shown, shown, "a replaced load spoke")
                XCTAssertEqual(loading.handle(.appeared(load: UUID())), [], "an appearance replaced the load")
                XCTAssertEqual(loading.state, .loading(new, over: shown))

                var unheard = loading
                XCTAssertEqual(unheard.handle(.found(new, nil)), [])
                XCTAssertEqual(unheard.state, .settled(shown), "still connecting, so what showed stays")

                XCTAssertEqual(loading.handle(.found(new, .unavailable("New"))), [])
                XCTAssertEqual(loading.state, .settled(.unavailable("New")))
                XCTAssertEqual(loading.handle(.found(new, .loading)), [])
                XCTAssertEqual(loading.state, .settled(.unavailable("New")), "one load speaks once")
            }
        }
    }

    func testAnOpenChatIsNotLoadedAgain() throws {
        typealias Machine = AidenChatRouteMachine
        let object: [String: Any] = [
            "id": "one", "workspaceId": "w", "title": "One", "messages": [[String: Any]](),
            "createdAt": "2026-09-12T10:00:00.000Z", "updatedAt": "2026-09-12T10:00:00.000Z", "revision": "1",
        ]
        let found = try AidenRemoteJSONDecoder.decode(AidenChat.self, from: JSONSerialization.data(withJSONObject: object))
        let ready = Machine.Shown.ready(
            found, owner: AidenRemoteRequestContext(instanceId: "studio", deviceId: "phone", generation: 1)
        )
        let load = UUID()
        var machine = Machine()
        _ = machine.handle(.connectionChanged(load: load))
        _ = machine.handle(.found(load, ready))
        for event in [Machine.Event.connectionChanged(load: UUID()), .appeared(load: UUID()), .found(load, .loading)] {
            XCTAssertEqual(machine.handle(event), [])
            XCTAssertEqual(machine.state, .settled(ready))
        }
    }
}
#endif
