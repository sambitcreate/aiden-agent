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

    // MARK: What follows a sheet

    func testWhatASheetAskedForWaitsUntilItHasGone() {
        typealias Handoff = AidenSheetHandoff<String, Int>
        var machine = Handoff()
        XCTAssertEqual(machine.handle(.opened("a")), [])
        XCTAssertEqual(machine.shown, "a")
        XCTAssertEqual(machine.handle(.left), [], "the sheet before it")
        XCTAssertEqual(machine.shown, "a")

        XCTAssertEqual(machine.handle(.closed(then: 1)), [])
        XCTAssertNil(machine.shown)
        XCTAssertEqual(machine.handle(.closed(then: nil)), [], "SwiftUI says it closed as well")
        XCTAssertEqual(machine.handle(.left), [.open(1)])
        XCTAssertEqual(machine.handle(.left), [])
        XCTAssertEqual(machine.state, .none)

        _ = machine.handle(.opened("a"))
        _ = machine.handle(.closed(then: 1))
        _ = machine.handle(.opened("b"))
        XCTAssertEqual(machine.handle(.left), [], "another sheet took its place")
        _ = machine.handle(.closed(then: nil))
        XCTAssertEqual(machine.handle(.left), [])

        XCTAssertEqual(AidenMachineTrace.take(from: Handoff.self), [])
        _ = machine.handle(.closed(then: 1))
        XCTAssertEqual(machine.state, .none)
        XCTAssertEqual(AidenMachineTrace.take(from: Handoff.self).map(\.event), ["closed"])
    }

    // MARK: The drawer

    private typealias Drawer = AidenDrawerMachine

    private func drawer(_ events: Drawer.Event...) -> Drawer {
        var machine = Drawer()
        for event in events { _ = machine.handle(event) }
        return machine
    }

    /// Every event in every state: what it turns into, and nothing else. A state
    /// left out of an event's row stays as it was.
    func testEveryDrawerEventInEveryState() {
        let now = UUID(), next = UUID()
        let states: [String: Drawer] = [
            "closed": drawer(),
            "rising": drawer(.menuOpened(slide: now)),
            "risingSearch": drawer(.searchOpened(slide: now)),
            "tracking": drawer(.swiped),
            "opening": drawer(.menuOpened(slide: now), .coverUp(slide: now)),
            "open": drawer(.menuOpened(slide: now), .coverUp(slide: now), .stopped(now)),
            "closing": drawer(.swiped, .closed(then: .sheet(.runOn), slide: now)),
            "searchOverDrawer": drawer(.swiped, .letGo(open: true, slide: now), .searchOpened(slide: now)),
            "searchOverScreen": drawer(.searchOpened(slide: now), .coverUp(slide: now), .stopped(now)),
            "searchLeaving": drawer(.searchOpened(slide: now), .coverUp(slide: now), .searchBack(slide: now)),
            "leaving": drawer(.menuOpened(slide: now), .closed(then: .sheet(.runOn), slide: now)),
        ]
        XCTAssertEqual(states["closing"]?.state, .closing(now, then: .sheet(.runOn)))
        XCTAssertEqual(states["leaving"]?.state, .leaving(then: .sheet(.runOn)))
        _ = AidenMachineTrace.take(from: Drawer.self)

        typealias Row = (to: Drawer.State, effects: [Drawer.Effect])
        let slideOpen: Row = (.opening(next), [.slide(open: true, next)])
        let held: Row = (.tracking, [.follow])
        let table: [(event: Drawer.Event, moves: [String: Row], refusedIn: Set<String>)] = [
            (.menuOpened(slide: next), [
                "closed": (.rising(search: false), [.putKeyboardAway]),
                "leaving": (.rising(search: false), [.putKeyboardAway]),
                "closing": (.opening(next), [.putKeyboardAway, .slide(open: true, next)]),
            ], ["tracking", "searchOverDrawer", "searchOverScreen", "searchLeaving"]),
            (.searchOpened(slide: next), [
                "closed": (.rising(search: true), [.putKeyboardAway]),
                "leaving": (.rising(search: true), [.putKeyboardAway]),
                "open": (.searching(over: .drawer, arriving: next), [.slideSearch(next)]),
                "opening": (.searching(over: .drawer, arriving: next), [.slideSearch(next)]),
            ], ["rising", "risingSearch", "tracking", "closing", "searchLeaving"]),
            (.coverUp(slide: next), [
                "rising": slideOpen,
                "risingSearch": (.searching(over: .screen, arriving: next), [.slideSearch(next)]),
            ], ["searchOverDrawer", "searchOverScreen", "searchLeaving"]),
            (.swiped, ["closed": held, "leaving": held], [
                "rising", "risingSearch", "tracking", "opening", "open", "closing", "searchOverDrawer",
                "searchOverScreen", "searchLeaving",
            ]),
            (.dragged, ["open": held, "opening": held, "closing": held], [
                "rising", "risingSearch", "searchOverDrawer", "searchOverScreen", "searchLeaving",
            ]),
            (.letGo(open: true, slide: next), [
                "tracking": (.opening(next), [.putKeyboardAway, .slide(open: true, next)]),
            ], ["rising", "risingSearch", "open", "searchOverDrawer", "searchOverScreen", "searchLeaving"]),
            (.letGo(open: false, slide: next), [
                "tracking": (.closing(next, then: .menuButton), [.slide(open: false, next)]),
            ], ["rising", "risingSearch", "open", "searchOverDrawer", "searchOverScreen", "searchLeaving"]),
            (.searchBack(slide: next), [
                "searchOverDrawer": (.open, [.putKeyboardAway, .returnFromSearch]),
                "searchOverScreen": (.searchLeaving(next, then: .searchButton), [.putKeyboardAway, .slideSearch(next)]),
            ], ["closed", "rising", "risingSearch", "tracking", "opening", "open", "leaving"]),
            (.closed(then: nil, slide: next), [
                "rising": (.leaving(then: nil), []),
                "risingSearch": (.leaving(then: nil), []),
                "tracking": (.closing(next, then: nil), [.slide(open: false, next)]),
                "opening": (.closing(next, then: nil), [.slide(open: false, next)]),
                "open": (.closing(next, then: nil), [.slide(open: false, next)]),
                "searchOverDrawer": (.closing(next, then: nil), [.putKeyboardAway, .slide(open: false, next)]),
                "searchOverScreen": (.searchLeaving(next, then: nil), [.putKeyboardAway, .slideSearch(next)]),
                "closing": (.closing(now, then: nil), []),
                "searchLeaving": (.searchLeaving(now, then: nil), []),
            ], []),
            (.stopped(now), [
                "opening": (.open, []),
                "closing": (.leaving(then: .sheet(.runOn)), []),
                "searchOverDrawer": (.searching(over: .drawer, arriving: nil), []),
                "searchLeaving": (.leaving(then: .searchButton), []),
            ], []),
            (.stopped(next), [:], []),
            (.coverGone, [
                "leaving": (.closed, [.go(.sheet(.runOn))]),
                "opening": (.closed, []), "open": (.closed, []), "closing": (.closed, []),
                "searchOverDrawer": (.closed, []), "searchOverScreen": (.closed, []), "searchLeaving": (.closed, []),
            ], []),
        ]
        for (event, moves, refusedIn) in table {
            for (name, start) in states {
                var machine = start
                let effects = machine.handle(event)
                XCTAssertEqual(machine.state, moves[name]?.to ?? start.state, "\(event) in \(name)")
                XCTAssertEqual(effects, moves[name]?.effects ?? [], "\(event) in \(name)")
                XCTAssertEqual(
                    AidenMachineTrace.take(from: Drawer.self).count, refusedIn.contains(name) ? 1 : 0, "\(event) in \(name)"
                )
            }
        }
    }
}
#endif
