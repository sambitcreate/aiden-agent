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

    // MARK: Foreground reconnect refresh

    func testForegroundRefreshFencesStaleAttemptsAndKeepsInactiveBounceLive() {
        typealias Machine = AidenSceneForegroundRefreshMachine
        var machine = Machine(refreshOnFirstActivation: true)
        XCTAssertEqual(machine.state, .background)
        XCTAssertFalse(machine.isRefreshing)

        // First activation starts attempt 1.
        XCTAssertEqual(
            machine.handle(.phaseChanged(.active, needsPairing: false)),
            [.startInbox, .reconnectActive(attempt: 1), .foregroundScheduler]
        )
        XCTAssertEqual(machine.state, .refreshing(attempt: 1))
        XCTAssertTrue(machine.isRefreshing)

        // Backgrounding and returning starts attempt 2; stale attempt 1 finishing cannot end attempt 2.
        XCTAssertEqual(
            machine.handle(.phaseChanged(.background, needsPairing: false)),
            [.suspendInbox, .backgroundScheduler, .invalidateLinks, .markLiveActivitiesStale]
        )
        XCTAssertEqual(machine.handle(.refreshFinished(attempt: 1)), [])
        XCTAssertEqual(
            machine.handle(.phaseChanged(.active, needsPairing: false)),
            [.startInbox, .reconnectActive(attempt: 2), .foregroundScheduler]
        )
        XCTAssertEqual(machine.handle(.refreshFinished(attempt: 1)), [], "stale reconnect must not end newer refresh")
        XCTAssertEqual(machine.state, .refreshing(attempt: 2))

        // Transient inactive preserves the in-flight attempt; returning to active waits for it.
        XCTAssertEqual(machine.handle(.phaseChanged(.inactive, needsPairing: false)), [])
        XCTAssertEqual(machine.state, .inactive(refreshAttempt: 2))
        XCTAssertTrue(machine.isRefreshing)
        XCTAssertEqual(machine.handle(.phaseChanged(.active, needsPairing: false)), [])
        XCTAssertEqual(machine.state, .refreshing(attempt: 2))

        // Current attempt finishing releases waiting links.
        XCTAssertEqual(machine.handle(.refreshFinished(attempt: 2)), [.consumeWaitingLinks])
        XCTAssertEqual(machine.state, .active)
        XCTAssertFalse(machine.isRefreshing)

        // Inactive -> active while already active does not reconnect, only consumes waiting links.
        XCTAssertEqual(machine.handle(.phaseChanged(.inactive, needsPairing: false)), [])
        XCTAssertEqual(machine.handle(.phaseChanged(.active, needsPairing: false)), [.consumeWaitingLinks])
        XCTAssertEqual(machine.state, .active)
    }

    func testForegroundRefreshSkipsReconnectWhenPairingIsNeeded() {
        var machine = AidenSceneForegroundRefreshMachine(refreshOnFirstActivation: true)
        XCTAssertEqual(
            machine.handle(.phaseChanged(.active, needsPairing: true)),
            [.startInbox, .foregroundScheduler]
        )
        XCTAssertEqual(machine.state, .active)
        XCTAssertFalse(machine.isRefreshing)
    }

    // MARK: External new-chat link

    func testNewChatLinkKeepsConsentWhenAnotherMacDisconnectsAndReportsExpiry() {
        typealias Machine = AidenNewChatLinkMachine
        let now = Date(timeIntervalSince1970: 1_800_000_000)
        let request = AidenNavigationRequest(destination: .newChat, instanceId: "laptop", workspaceId: "ws", startsVoice: false)
        let entry = AidenExternalNewChatQueue.Entry(
            request: request, origin: nil, instanceID: "laptop", deviceID: "phone", pairedAt: now
        )
        let target = AidenNewChatLinkConsent.Target(
            instanceID: "laptop", deviceID: "phone", pairedAt: now,
            installationName: "Laptop", workspaceID: "ws", workspaceName: "App",
            origin: nil, startsVoice: false, createdAt: now
        )

        var machine = Machine()
        XCTAssertEqual(machine.handle(.received(entry)), [])
        XCTAssertEqual(machine.state, .waiting(entry))
        // Duplicate delivery while waiting does not reset or emit effects.
        XCTAssertEqual(machine.handle(.received(entry)), [])
        XCTAssertEqual(machine.handle(.becameReady(target: target)), [])
        XCTAssertEqual(machine.state, .asking(target))

        // Another Mac dropping must NOT dismiss Laptop's consent prompt.
        XCTAssertEqual(machine.handle(.machineDisconnected(instanceID: "studio")), [])
        XCTAssertEqual(machine.state, .asking(target))

        // Confirming past the 60s window reports expiry instead of failing silently.
        var expiring = machine
        XCTAssertEqual(
            expiring.handle(.confirmed(id: target.id, now: now.addingTimeInterval(60), isValid: true)),
            [.reportExpired]
        )
        XCTAssertEqual(expiring.state, .idle)

        // Dropping Laptop itself dismisses Laptop's consent prompt.
        var dropping = machine
        XCTAssertEqual(dropping.handle(.machineDisconnected(instanceID: "laptop")), [])
        XCTAssertEqual(dropping.state, .idle)

        // Valid confirmation creates once and fences stale finish ids.
        XCTAssertEqual(
            machine.handle(.confirmed(id: target.id, now: now.addingTimeInterval(10), isValid: true)),
            [.createChat(target)]
        )
        XCTAssertEqual(machine.state, .creating(target))
        XCTAssertEqual(machine.handle(.finished(id: UUID(), route: nil, error: "stale")), [])
        XCTAssertEqual(machine.state, .creating(target))
        let createdRoute = AidenNavigationRequest(destination: .chat("c1"), instanceId: "laptop", workspaceId: nil, startsVoice: false)
        XCTAssertEqual(machine.handle(.finished(id: target.id, route: createdRoute, error: nil)), [.open(createdRoute)])
        XCTAssertEqual(machine.state, .idle)

        // Illegal becameReady in idle is traced.
        _ = AidenMachineTrace.take(from: Machine.self)
        XCTAssertEqual(machine.handle(.becameReady(target: target)), [])
        XCTAssertEqual(AidenMachineTrace.take(from: Machine.self).count, 1)
    }

    // MARK: Delegated-agent roster navigation

    func testAgentRosterNavigationReconcilesAndDismissesOnDrop() throws {
        typealias Machine = AidenAgentRosterNavigationMachine
        func makeAgentPayload(_ id: String, parent: String? = nil) -> [String: Any] {
            var payload: [String: Any] = [
                "agentId": id, "depth": parent == nil ? 1 : 2, "revision": 1,
                "role": "scout", "label": id, "taskPreview": "work",
                "state": "running", "startedAt": "2026-11-05T09:00:00Z",
                "updatedAt": "2026-11-05T09:00:01Z", "modelId": "m1",
                "turns": 1, "tools": 0, "tokens": 10,
            ]
            if let parent { payload["parentAgentId"] = parent }
            return payload
        }
        func makeAgent(_ id: String, parent: String? = nil) throws -> AidenRemoteChatAgent {
            try JSONDecoder().decode(
                AidenRemoteChatAgent.self, from: JSONSerialization.data(withJSONObject: makeAgentPayload(id, parent: parent))
            )
        }
        func makeRoster(_ agents: [[String: Any]], turnId: String = "t1", revision: Int = 1) throws -> AidenRemoteChatAgentRoster {
            let payload: [String: Any] = [
                "version": 1, "chatId": "c1", "turnId": turnId,
                "previousTurns": [], "availability": "ready",
                "epoch": "e1", "revision": revision,
                "updatedAt": "2026-11-05T09:00:01Z",
                "agents": agents,
            ]
            return try JSONDecoder().decode(
                AidenRemoteChatAgentRoster.self, from: JSONSerialization.data(withJSONObject: payload)
            )
        }
        let rootPayload = makeAgentPayload("root")
        let childPayload = makeAgentPayload("child", parent: "root")
        let root = try makeAgent("root")
        let child = try makeAgent("child", parent: "root")

        var machine = Machine(isReadable: true)
        XCTAssertEqual(machine.state, .roster(turnID: nil))
        XCTAssertEqual(machine.handle(.selectTurn("t1")), [.loadTurn("t1")])
        XCTAssertEqual(machine.state, .roster(turnID: "t1"))

        XCTAssertEqual(machine.handle(.openAgent("child", agents: [root, child])), [])
        XCTAssertEqual(machine.state, .detail(turnID: "t1", path: ["root", "child"]))
        XCTAssertEqual(machine.path, ["root", "child"])

        // Roster update while in detail reconciles missing child back to surviving parent,
        // and drops to roster when all agents on the path vanish.
        let bothRoster = try makeRoster([rootPayload, childPayload], revision: 1)
        let rootOnlyRoster = try makeRoster([rootPayload], revision: 2)
        let emptyRoster = try makeRoster([], revision: 3)
        XCTAssertEqual(machine.handle(.rosterUpdated(previous: bothRoster, current: rootOnlyRoster)), [])
        XCTAssertEqual(machine.state, .detail(turnID: "t1", path: ["root"]))
        XCTAssertEqual(machine.handle(.rosterUpdated(previous: rootOnlyRoster, current: emptyRoster)), [])
        XCTAssertEqual(machine.state, .roster(turnID: "t1"))

        XCTAssertEqual(machine.handle(.openAgent("child", agents: [root, child])), [])
        // Epoch change drops detail back to roster while keeping turn.
        XCTAssertEqual(machine.handle(.epochChanged), [])
        XCTAssertEqual(machine.state, .roster(turnID: "t1"))

        // Connection change makes it unavailable and dismisses.
        XCTAssertEqual(machine.handle(.connectionChanged), [.dismissSheet])
        XCTAssertEqual(machine.state, .unavailable)

        // Illegal openAgent/selectTurn while unavailable are traced.
        _ = AidenMachineTrace.take(from: Machine.self)
        XCTAssertEqual(machine.handle(.selectTurn("t2")), [])
        XCTAssertEqual(machine.handle(.openAgent("root", agents: [root])), [])
        XCTAssertEqual(AidenMachineTrace.take(from: Machine.self).count, 2)

        // Regaining readability restores roster.
        XCTAssertEqual(machine.handle(.readabilityChanged(true)), [])
        XCTAssertEqual(machine.state, .roster(turnID: nil))
    }
}
#endif
