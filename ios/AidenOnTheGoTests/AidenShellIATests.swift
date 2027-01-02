#if DEBUG
    import SwiftUI
    import UIKit
    import XCTest
    @testable import AidenOnTheGo

    /// The shell's information architecture: the Chats tab, the drawer's pins and
    /// recents, and the move from the v2 bar (Search) to v3 (Chats).
    @MainActor
    final class AidenShellIATests: XCTestCase {
        private let studio = AidenDemoHosts.installation(instanceId: "studio", name: "Studio")
        private let now = Date(timeIntervalSince1970: 1_800_000_000)

        private func id(_ objectId: String, on instanceId: String = "studio", device: String = "demo-device")
            -> AidenHostObjectID
        {
            AidenHostObjectID(instanceId: instanceId, deviceId: device, objectId: objectId)
        }

        // MARK: Navigation store v2 -> v3

        /// A v2 snapshot written by the Search build: Search was its own tab.
        private func v2Snapshot(tab: String) throws -> Data {
            let route = try JSONSerialization.jsonObject(with: JSONEncoder().encode(AidenAppRoute.bot(id("b1"))))
            let chat = try JSONSerialization.jsonObject(with: JSONEncoder().encode(AidenAppRoute.chat(id("c1"))))
            return try JSONSerialization.data(withJSONObject: [
                "tab": tab,
                "inboxPath": [chat],
                "botsPath": [route],
                "workspacesPath": [],
                "savedPaths": [:],
            ])
        }

        func testAV2SnapshotOnSearchOpensOnChatsWithItsPathsKept() throws {
            let defaults = AidenDemoHosts.isolatedDefaults()
            defaults.set(try v2Snapshot(tab: "search"), forKey: AidenAppNavigationStore.previousSnapshotKey)
            let store = AidenAppNavigationStore(defaults: defaults)

            let loaded = store.load()

            XCTAssertEqual(loaded.tab, .chats)
            XCTAssertEqual(loaded.chatsPath, [])
            XCTAssertEqual(loaded.inboxPath, [.chat(id("c1"))])
            XCTAssertEqual(loaded.botsPath, [.bot(id("b1"))])
            XCTAssertNotNil(defaults.object(forKey: AidenAppNavigationStore.previousSnapshotKey), "A read removed v2")
            XCTAssertNil(defaults.object(forKey: AidenAppNavigationStore.snapshotKey), "A read wrote v3")
        }

        func testAV2SnapshotOnAnotherTabKeepsThatTab() throws {
            let defaults = AidenDemoHosts.isolatedDefaults()
            defaults.set(try v2Snapshot(tab: "bots"), forKey: AidenAppNavigationStore.previousSnapshotKey)

            XCTAssertEqual(AidenAppNavigationStore(defaults: defaults).load().tab, .bots)
        }

        func testTheFirstV3WriteRemovesV2AndV3WinsAfterwards() throws {
            let defaults = AidenDemoHosts.isolatedDefaults()
            defaults.set(try v2Snapshot(tab: "search"), forKey: AidenAppNavigationStore.previousSnapshotKey)
            let store = AidenAppNavigationStore(defaults: defaults)
            let navigation = AidenAppNavigation(restoring: store.load(), installations: [studio])
            navigation.open(.chat(id("c2")))

            store.save(navigation.snapshot)

            XCTAssertNil(defaults.object(forKey: AidenAppNavigationStore.previousSnapshotKey))
            let reloaded = store.load()
            XCTAssertEqual(reloaded.tab, .chats)
            XCTAssertEqual(reloaded.chatsPath, [.chat(id("c2"))])
            XCTAssertEqual(reloaded.inboxPath, [.chat(id("c1"))])
        }

        // MARK: Opening

        /// A Home Screen or widget action that starts a voice chat lands on Chats.
        func testAHomeActionChatLandsOnChats() {
            let navigation = AidenAppNavigation()
            navigation.tab = .inbox

            navigation.open(.chat(id("c1")), startsVoice: true)

            XCTAssertEqual(navigation.tab, .chats)
            XCTAssertEqual(navigation.chatsPath, [.chat(id("c1"))])
            XCTAssertEqual(navigation.inboxPath, [])
            XCTAssertEqual(navigation.chatStartingVoice, id("c1"))
        }

        /// Settings from the drawer goes on top of the tab that's showing, so Back
        /// returns there rather than jumping tabs.
        func testSettingsOpensOverTheTabThatIsShowing() {
            let navigation = AidenAppNavigation()
            navigation.open(.bot(id("b1")))

            navigation.open(.settings)

            XCTAssertEqual(navigation.tab, .bots)
            XCTAssertEqual(navigation.botsPath, [.bot(id("b1")), .settings])
            XCTAssertEqual(navigation.chatsPath, [])
            XCTAssertEqual(navigation.inboxPath, [])
        }

        /// Beside the list, a chat picked from the Chats list replaces the one in
        /// the detail instead of stacking, and leaves any other tab holding it.
        func testAChatPickedBesideTheChatsListBecomesItsSelection() {
            let navigation = AidenAppNavigation()
            navigation.besideList = true
            navigation.openInboxRow(.chat(id("c1")))
            XCTAssertEqual(navigation.inboxPath, [.chat(id("c1"))])

            navigation.pick(.chat(id("c1")), fromListOf: .chats)
            navigation.pick(.chat(id("c2")), fromListOf: .chats)

            XCTAssertEqual(navigation.tab, .chats)
            XCTAssertEqual(navigation.chatsPath, [.chat(id("c2"))])
            XCTAssertEqual(navigation.inboxPath, [])
        }

        /// A new chat opens on Chats from every tab but Workspaces, where it
        /// stays so Back returns to the workspace, and it puts the drawer away.
        func testANewChatOpensOnChatsExceptFromWorkspaces() {
            for (from, lands) in [
                (AidenAppTab.inbox, AidenAppTab.chats), (.bots, .chats), (.chats, .chats), (.workspaces, .workspaces),
            ] {
                let navigation = AidenAppNavigation()
                navigation.tab = from
                navigation.drawerIsOpen = true

                navigation.openNewChat(id("new"))

                XCTAssertEqual(navigation.tab, lands, "From \(from)")
                XCTAssertEqual(navigation.path(of: lands), [.chat(id("new"))], "From \(from)")
                XCTAssertFalse(navigation.drawerIsOpen, "From \(from) the drawer stayed open")
            }
        }

        /// Paths changing under the drawer (a machine forgotten elsewhere, the
        /// selected machine changing) don't put it away.
        func testBackgroundPathChangesLeaveTheDrawerOpen() {
            let navigation = AidenAppNavigation()
            navigation.open(.settings)
            navigation.open(.usage)
            navigation.drawerIsOpen = true

            navigation.leaveSelectedMachineRoutes()
            navigation.dropRoutes(outside: [])
            navigation.setPath([.settings], of: navigation.tab)

            XCTAssertTrue(navigation.drawerIsOpen, "A background path change closed the drawer")
        }

        /// A drawer page already open on another tab moves to the tab that's
        /// showing, rather than taking the person to that tab.
        func testADrawerPageOpenOnAnotherTabMovesToTheShowingOne() {
            let navigation = AidenAppNavigation()
            navigation.open(.bot(id("b1")))
            navigation.open(.settings)
            navigation.tab = .chats

            navigation.open(.settings)

            XCTAssertEqual(navigation.tab, .chats)
            XCTAssertEqual(navigation.chatsPath, [.settings])
            XCTAssertEqual(navigation.botsPath, [.bot(id("b1"))])
        }

        /// Show all chats keeps the chat selected beside the list, and on a stack
        /// goes to the list.
        func testShowAllChatsKeepsTheSelectionBesideTheList() {
            let split = AidenAppNavigation()
            split.besideList = true
            split.pick(.chat(id("c1")), fromListOf: .chats)
            split.tab = .bots

            split.showAllChats()

            XCTAssertEqual(split.tab, .chats)
            XCTAssertEqual(split.chatsPath, [.chat(id("c1"))])

            let stack = AidenAppNavigation()
            stack.open(.chat(id("c1")))
            stack.tab = .bots
            stack.showAllChats()
            XCTAssertEqual(stack.tab, .chats)
            XCTAssertEqual(stack.chatsPath, [])
        }

        /// Chats, the Inbox and the open drawer each show a list of chats, which
        /// the inbox store keeps fresh; Bots and Workspaces alone don't, and on a
        /// stack neither does a chat pushed over the list.
        func testAChatListIsOnScreenOnChatsTheInboxOrInTheDrawer() {
            let expected: [AidenAppTab: Bool] = [.chats: true, .inbox: true, .bots: false, .workspaces: false]
            let navigation = AidenAppNavigation()
            for (tab, showsList) in expected {
                navigation.tab = tab
                navigation.drawerIsOpen = false
                XCTAssertEqual(navigation.showsChatList, showsList, "\(tab)")
                navigation.drawerIsOpen = true
                XCTAssertTrue(navigation.showsChatList, "\(tab) with the drawer open")
            }

            // iPhone: a chat pushed over Chats covers the list.
            let stack = AidenAppNavigation()
            stack.open(.chat(id("c1")))
            XCTAssertEqual(stack.tab, .chats)
            XCTAssertFalse(stack.showsChatList, "A chat over the Chats list kept the quick pace")
            stack.drawerIsOpen = true
            XCTAssertTrue(stack.showsChatList)

            // Beside the list, the chat sits next to it.
            let split = AidenAppNavigation()
            split.besideList = true
            split.pick(.chat(id("c1")), fromListOf: .chats)
            XCTAssertTrue(split.showsChatList)
        }

        /// Each device's posture: an iPhone keeps the stack (and the dock) both
        /// upright and sideways, so a Plus or Pro Max doesn't swap layouts as it
        /// turns; an iPad and an open iPhone Duo set the list beside its detail.
        func testOnlyARegularWidthThatIsNotAPhoneOnItsSideSetsTheListBesideItsDetail() {
            XCTAssertFalse(
                AidenTabChrome.besideList(horizontal: .compact, vertical: .regular),
                "An upright iPhone or the closed Duo")
            XCTAssertFalse(
                AidenTabChrome.besideList(horizontal: .regular, vertical: .compact),
                "A Plus or Pro Max on its side swapped to the split")
            XCTAssertFalse(
                AidenTabChrome.besideList(horizontal: .compact, vertical: .compact),
                "A smaller iPhone on its side")
            XCTAssertTrue(
                AidenTabChrome.besideList(horizontal: .regular, vertical: .regular),
                "An iPad or the open Duo")
        }

        /// The dock steps aside only for a keyboard docked along the bottom; a
        /// hardware keyboard's shortcut bar, a floating keyboard or one that has
        /// slid off the screen leave the tabs where they are.
        func testOnlyAKeyboardAlongTheBottomEdgeTakesTheDocksPlace() {
            let screen = CGRect(x: 0, y: 0, width: 402, height: 874)
            func takes(_ keyboard: CGRect) -> Bool {
                AidenTabChrome.keyboardTakesBottomEdge(keyboard: keyboard, screen: screen, window: screen)
            }

            XCTAssertTrue(takes(CGRect(x: 0, y: 874 - 336, width: 402, height: 336)))
            XCTAssertFalse(
                takes(CGRect(x: 0, y: 874 - 55, width: 402, height: 55)),
                "A hardware keyboard's shortcut bar hid the dock")
            XCTAssertFalse(
                takes(CGRect(x: 50, y: 300, width: 300, height: 250)),
                "A floating keyboard hid the dock")
            XCTAssertFalse(
                takes(CGRect(x: 50, y: 874 - 250, width: 300, height: 250)),
                "A floating keyboard against the bottom edge hid the dock")
            XCTAssertFalse(
                takes(CGRect(x: 0, y: 874, width: 402, height: 336)),
                "A keyboard below the screen hid the dock")
        }

        /// On an iPad the shell's window can be narrower or shorter than the
        /// screen (Split View, Slide Over, Stage Manager), and the keyboard's frame
        /// is the screen's. The dock yields only to a docked keyboard that covers
        /// the window's bottom.
        func testTheDockYieldsOnlyToAKeyboardOverItsOwnWindow() {
            let screen = CGRect(x: 0, y: 0, width: 1366, height: 1024)
            let docked = CGRect(x: 0, y: 1024 - 400, width: 1366, height: 400)

            let slideOver = CGRect(x: 1366 - 340, y: 0, width: 320, height: 1024)
            XCTAssertTrue(
                AidenTabChrome.keyboardTakesBottomEdge(keyboard: docked, screen: screen, window: slideOver),
                "A docked keyboard over a Slide Over window kept the dock")

            let floatingOverSlideOver = CGRect(x: slideOver.minX, y: 1024 - 260, width: slideOver.width, height: 260)
            XCTAssertFalse(
                AidenTabChrome.keyboardTakesBottomEdge(
                    keyboard: floatingOverSlideOver, screen: screen, window: slideOver),
                "A floating keyboard as wide as a Slide Over window hid its dock")

            let stageManagerAbove = CGRect(x: 200, y: 40, width: 600, height: 500)
            XCTAssertFalse(
                AidenTabChrome.keyboardTakesBottomEdge(keyboard: docked, screen: screen, window: stageManagerAbove),
                "A keyboard below a Stage Manager window that ends above it hid the window's dock")

            let stageManagerOverlapping = CGRect(x: 200, y: 300, width: 600, height: 600)
            XCTAssertTrue(
                AidenTabChrome.keyboardTakesBottomEdge(
                    keyboard: docked, screen: screen, window: stageManagerOverlapping),
                "A keyboard over a Stage Manager window's bottom kept the dock")
        }

        /// Like the system tab bar: another tab keeps where each tab was, and the
        /// tab already open goes back to its root.
        func testTheDockKeepsEachTabsPlaceAndAReselectReturnsToTheRoot() {
            let navigation = AidenAppNavigation()
            navigation.open(.chat(id("c1")))
            XCTAssertEqual(navigation.tab, .chats)

            navigation.selectFromDock(.bots)
            XCTAssertEqual(navigation.tab, .bots)
            XCTAssertEqual(navigation.chatsPath, [.chat(id("c1"))], "Leaving Chats dropped its open chat")

            navigation.selectFromDock(.chats)
            XCTAssertEqual(navigation.chatsPath, [.chat(id("c1"))], "Coming back to Chats lost its open chat")
            XCTAssertTrue(navigation.showsConversation)

            navigation.selectFromDock(.chats)
            XCTAssertEqual(navigation.tab, .chats)
            XCTAssertEqual(navigation.chatsPath, [], "Choosing the open tab again didn't return to its root")
            XCTAssertFalse(navigation.showsConversation)
        }

        /// The Inbox is a filter of Chats, not a tab of its own: the dock has
        /// three tabs, and leaving Chats on its Inbox filter comes back to the Inbox.
        func testTheInboxIsAChatsFilterTheDockComesBackTo() {
            XCTAssertEqual(AidenAppTab.barTabs, [.chats, .bots, .workspaces])
            XCTAssertEqual(AidenAppTab.inbox.barTab, .chats)

            let navigation = AidenAppNavigation()
            navigation.selectChatsFilter(.inbox)
            XCTAssertEqual(navigation.tab, .inbox)

            navigation.selectFromDock(.bots)
            XCTAssertEqual(navigation.tab, .bots)
            navigation.selectFromDock(.chats)
            XCTAssertEqual(navigation.tab, .inbox, "Coming back to Chats left its Inbox filter")

            navigation.selectChatsFilter(.chats)
            navigation.selectFromDock(.workspaces)
            navigation.selectFromDock(.chats)
            XCTAssertEqual(navigation.tab, .chats, "Coming back to Chats switched to the Inbox")
        }

        /// The Chats tab's dot says nothing to VoiceOver, so the tab tells how many
        /// chats wait on the person; no other tab, and no count of none, adds a value.
        func testTheChatsTabTellsVoiceOverHowManyChatsNeedThePerson() {
            XCTAssertNil(AidenAppTab.chats.accessibilityCount(needsYou: 0))
            XCTAssertEqual(AidenAppTab.chats.accessibilityCount(needsYou: 1), "1 chat needs you")
            XCTAssertEqual(AidenAppTab.chats.accessibilityCount(needsYou: 4), "4 chats need you")
            XCTAssertNil(AidenAppTab.bots.accessibilityCount(needsYou: 4), "Bots read the Inbox's count")
            XCTAssertNil(AidenAppTab.workspaces.accessibilityCount(needsYou: 4), "Workspaces read the Inbox's count")

            // In the dock the count rides in the tab's name, since a tab's value
            // is whether it's chosen.
            let dock = AidenDock(selection: .bots, needsYouCount: 3, onSelect: { _ in })
            XCTAssertEqual(dock.accessibilityName(of: .chats), "Chats, 3 chats need you")
            XCTAssertEqual(dock.accessibilityName(of: .bots), "Bots")
            XCTAssertEqual(
                AidenDock(selection: .chats, needsYouCount: 0, onSelect: { _ in }).accessibilityName(of: .chats),
                "Chats")
        }

        /// Every visible dock tab has a distinct, loadable filled symbol when chosen,
        /// separate from its outlined resting icon.
        func testEachDockTabHasADistinctLoadableFilledSymbol() {
            let selectedSymbols = AidenAppTab.barTabs.map(\.selectedDockSymbol)
            XCTAssertEqual(
                Set(selectedSymbols).count, AidenAppTab.barTabs.count, "Every dock tab needs a distinct chosen icon")

            for tab in AidenAppTab.barTabs {
                XCTAssertFalse(tab.selectedDockSymbol.isEmpty, "\(tab) has an empty selectedDockSymbol")
                XCTAssertNotEqual(
                    tab.selectedDockSymbol, tab.dockSymbol, "\(tab) should switch from outline to fill when chosen")
                if tab.usesCustomDockSymbol {
                    XCTAssertNotNil(
                        UIImage(named: tab.selectedDockSymbol, in: .main, with: nil),
                        "\(tab) selectedDockSymbol \(tab.selectedDockSymbol) did not load from the app bundle"
                    )
                } else {
                    XCTAssertNotNil(
                        UIImage(systemName: tab.selectedDockSymbol),
                        "\(tab) selectedDockSymbol \(tab.selectedDockSymbol) is not a valid SF Symbol"
                    )
                }
            }
        }

        /// On compact Chats root, the unified bottom chrome coordinates the tab bar,
        /// Home composer, and running accessory across keyboard and composer states:
        /// Home's composer stays mounted while the keyboard is up, and stale
        /// `isComposerExpanded` never hides the running accessory when Home's
        /// composer isn't actually shown.
        func testBottomChromePlanCoordinatesCompactChatsRootAcrossKeyboardAndComposerStates() {
            let idle = AidenBottomChromePlan.resolve(
                besideList: false,
                tab: .chats,
                showsConversation: false,
                isAtRoot: true,
                keyboardIsUp: false,
                hasNoComputers: false,
                runningHome: .accessory,
                isComposerExpanded: false
            )
            XCTAssertTrue(idle.showsTabBar)
            XCTAssertTrue(idle.showsHomeComposer)
            XCTAssertTrue(idle.showsRunningAccessory)

            let keyboardUp = AidenBottomChromePlan.resolve(
                besideList: false,
                tab: .chats,
                showsConversation: false,
                isAtRoot: true,
                keyboardIsUp: true,
                hasNoComputers: false,
                runningHome: .accessory,
                isComposerExpanded: true
            )
            XCTAssertFalse(keyboardUp.showsTabBar, "The tab bar stayed up while the keyboard was up")
            XCTAssertTrue(keyboardUp.showsHomeComposer, "Home's composer unmounted when the keyboard rose")
            XCTAssertFalse(keyboardUp.showsRunningAccessory, "The running accessory stayed up over the keyboard")

            let expandedWithoutKeyboard = AidenBottomChromePlan.resolve(
                besideList: false,
                tab: .chats,
                showsConversation: false,
                isAtRoot: true,
                keyboardIsUp: false,
                hasNoComputers: false,
                runningHome: .accessory,
                isComposerExpanded: true
            )
            XCTAssertTrue(expandedWithoutKeyboard.showsTabBar, "The tab bar didn't return once the keyboard dismissed")
            XCTAssertTrue(expandedWithoutKeyboard.showsHomeComposer, "Home's composer hid while expanded")
            XCTAssertFalse(
                expandedWithoutKeyboard.showsRunningAccessory, "The running accessory crowded the active composer")

            let noComputersWithStaleExpanded = AidenBottomChromePlan.resolve(
                besideList: false,
                tab: .chats,
                showsConversation: false,
                isAtRoot: true,
                keyboardIsUp: false,
                hasNoComputers: true,
                runningHome: .accessory,
                isComposerExpanded: true
            )
            XCTAssertTrue(noComputersWithStaleExpanded.showsTabBar)
            XCTAssertFalse(
                noComputersWithStaleExpanded.showsHomeComposer, "Home's composer showed with no paired computers")
            XCTAssertTrue(
                noComputersWithStaleExpanded.showsRunningAccessory,
                "Stale composer expansion hid the running accessory when no composer was shown")
        }

        /// Home's composer stays on Chats root (Current IA); other compact tabs hide
        /// it, a pushed conversation hides all bottom chrome, and regular width leaves
        /// all compact bottom chrome off for the system tabs and split composer.
        func testBottomChromePlanPreservesCurrentIAAndYieldsToConversationsAndRegularWidth() {
            for tab in [AidenAppTab.bots, .workspaces, .inbox] {
                let plan = AidenBottomChromePlan.resolve(
                    besideList: false,
                    tab: tab,
                    showsConversation: false,
                    isAtRoot: true,
                    keyboardIsUp: false,
                    hasNoComputers: false,
                    runningHome: .accessory,
                    isComposerExpanded: true
                )
                XCTAssertTrue(plan.showsTabBar, "\(tab) hid the tab bar")
                XCTAssertFalse(plan.showsHomeComposer, "\(tab) showed Home's composer")
                XCTAssertTrue(
                    plan.showsRunningAccessory, "\(tab) let stale composer expansion hide the running accessory")
            }

            let conversation = AidenBottomChromePlan.resolve(
                besideList: false,
                tab: .chats,
                showsConversation: true,
                isAtRoot: false,
                keyboardIsUp: false,
                hasNoComputers: false,
                runningHome: .accessory,
                isComposerExpanded: false
            )
            XCTAssertFalse(conversation.showsTabBar)
            XCTAssertFalse(conversation.showsHomeComposer)
            XCTAssertFalse(conversation.showsRunningAccessory)

            let pushedNonConversation = AidenBottomChromePlan.resolve(
                besideList: false,
                tab: .chats,
                showsConversation: false,
                isAtRoot: false,
                keyboardIsUp: false,
                hasNoComputers: false,
                runningHome: .accessory,
                isComposerExpanded: false
            )
            XCTAssertTrue(pushedNonConversation.showsTabBar)
            XCTAssertFalse(pushedNonConversation.showsHomeComposer, "Home's composer showed under a pushed page")
            XCTAssertTrue(pushedNonConversation.showsRunningAccessory)

            for runningHome in [AidenRunningHome.inboxRow, .accessory] {
                let regular = AidenBottomChromePlan.resolve(
                    besideList: true,
                    tab: .chats,
                    showsConversation: false,
                    isAtRoot: true,
                    keyboardIsUp: false,
                    hasNoComputers: false,
                    runningHome: runningHome,
                    isComposerExpanded: false
                )
                XCTAssertFalse(regular.showsTabBar, "Regular width showed the compact tab bar")
                XCTAssertFalse(regular.showsHomeComposer, "Regular width showed the compact Home composer")
                XCTAssertFalse(regular.showsRunningAccessory, "Regular width showed the compact running accessory")
            }
        }

        /// Loupe scrubbing resolves the nearest tab from each slot's frame geometry,
        /// across gaps and past either edge, in both LTR and RTL frame arrangements.
        func testDockScrubbingResolvesTabsByFrameGeometryInLTRAndRTL() {
            XCTAssertNil(AidenDockScrubbing.tab(atX: 50, frames: [:]))

            let ltrFrames: [AidenAppTab: CGRect] = [
                .chats: CGRect(x: 0, y: 0, width: 60, height: 48),
                .bots: CGRect(x: 80, y: 0, width: 60, height: 48),
                .workspaces: CGRect(x: 160, y: 0, width: 60, height: 48),
            ]
            XCTAssertEqual(AidenDockScrubbing.tab(atX: -40, frames: ltrFrames), .chats)
            XCTAssertEqual(AidenDockScrubbing.tab(atX: 30, frames: ltrFrames), .chats)
            XCTAssertEqual(AidenDockScrubbing.tab(atX: 64, frames: ltrFrames), .chats)
            XCTAssertEqual(AidenDockScrubbing.tab(atX: 76, frames: ltrFrames), .bots)
            XCTAssertEqual(AidenDockScrubbing.tab(atX: 110, frames: ltrFrames), .bots)
            XCTAssertEqual(AidenDockScrubbing.tab(atX: 144, frames: ltrFrames), .bots)
            XCTAssertEqual(AidenDockScrubbing.tab(atX: 156, frames: ltrFrames), .workspaces)
            XCTAssertEqual(AidenDockScrubbing.tab(atX: 190, frames: ltrFrames), .workspaces)
            XCTAssertEqual(AidenDockScrubbing.tab(atX: 300, frames: ltrFrames), .workspaces)

            let rtlFrames: [AidenAppTab: CGRect] = [
                .workspaces: CGRect(x: 0, y: 0, width: 60, height: 48),
                .bots: CGRect(x: 80, y: 0, width: 60, height: 48),
                .chats: CGRect(x: 160, y: 0, width: 60, height: 48),
            ]
            XCTAssertEqual(AidenDockScrubbing.tab(atX: -40, frames: rtlFrames), .workspaces)
            XCTAssertEqual(AidenDockScrubbing.tab(atX: 30, frames: rtlFrames), .workspaces)
            XCTAssertEqual(AidenDockScrubbing.tab(atX: 64, frames: rtlFrames), .workspaces)
            XCTAssertEqual(AidenDockScrubbing.tab(atX: 76, frames: rtlFrames), .bots)
            XCTAssertEqual(AidenDockScrubbing.tab(atX: 110, frames: rtlFrames), .bots)
            XCTAssertEqual(AidenDockScrubbing.tab(atX: 144, frames: rtlFrames), .bots)
            XCTAssertEqual(AidenDockScrubbing.tab(atX: 156, frames: rtlFrames), .chats)
            XCTAssertEqual(AidenDockScrubbing.tab(atX: 190, frames: rtlFrames), .chats)
            XCTAssertEqual(AidenDockScrubbing.tab(atX: 300, frames: rtlFrames), .chats)
        }

        /// Dragging within the tab span tracks the finger 1:1, while dragging past
        /// either end gives damped rubber-band travel.
        func testDockScrubbingClampsCenterXInsideBoundsAndRubberBandsPastEdges() {
            let minX: CGFloat = 30
            let maxX: CGFloat = 190
            let factor: CGFloat = 0.25

            for x in [minX, 75, 110, maxX] {
                XCTAssertEqual(
                    AidenDockScrubbing.clampedCenterX(x, minX: minX, maxX: maxX, rubberBandFactor: factor),
                    x,
                    accuracy: 0.0001
                )
            }

            let nearLeading = AidenDockScrubbing.clampedCenterX(10, minX: minX, maxX: maxX, rubberBandFactor: factor)
            let farLeading = AidenDockScrubbing.clampedCenterX(-30, minX: minX, maxX: maxX, rubberBandFactor: factor)
            XCTAssertLessThan(nearLeading, minX)
            XCTAssertGreaterThan(nearLeading, 10)
            XCTAssertLessThan(farLeading, nearLeading)
            XCTAssertGreaterThan(farLeading, -30)

            let nearTrailing = AidenDockScrubbing.clampedCenterX(210, minX: minX, maxX: maxX, rubberBandFactor: factor)
            let farTrailing = AidenDockScrubbing.clampedCenterX(250, minX: minX, maxX: maxX, rubberBandFactor: factor)
            XCTAssertGreaterThan(nearTrailing, maxX)
            XCTAssertLessThan(nearTrailing, 210)
            XCTAssertGreaterThan(farTrailing, nearTrailing)
            XCTAssertLessThan(farTrailing, 250)

            XCTAssertEqual(minX - nearLeading, nearTrailing - maxX, accuracy: 0.0001)
        }

        /// Under Reduce Motion the loupe never stretches beyond its resting width,
        /// and post-scrub taps are deterministically swallowed inside the window.
        func testDockLoupeReduceMotionAndPostScrubTapSuppression() {
            let base: CGFloat = 66
            for (velocity, lift) in [(CGFloat(0), CGFloat(0)), (0, 1), (600, 1), (-1200, 1)] {
                XCTAssertEqual(
                    AidenDockScrubbing.lensWidth(baseWidth: base, velocityX: velocity, lift: lift, reduceMotion: true),
                    base,
                    accuracy: 0.0001
                )
            }
            XCTAssertGreaterThan(
                AidenDockScrubbing.lensWidth(baseWidth: base, velocityX: 600, lift: 1, reduceMotion: false),
                base
            )

            let t0 = ContinuousClock.now
            XCTAssertFalse(AidenDockScrubbing.shouldSuppressTap(now: t0, lastScrubEndedAt: nil))
            XCTAssertTrue(
                AidenDockScrubbing.shouldSuppressTap(now: t0.advanced(by: .milliseconds(50)), lastScrubEndedAt: t0))
            XCTAssertFalse(
                AidenDockScrubbing.shouldSuppressTap(now: t0.advanced(by: .milliseconds(350)), lastScrubEndedAt: t0))
        }

        /// The loupe state resets cleanly on disappear, never re-lifts for hidden
        /// docks or scrub commits, and coordinates cross-dock scrub suppression.
        @MainActor
        func testDockLoupeLifecycleAndCrossDockScrubCoordination() {
            var state = AidenDockLoupeState()
            XCTAssertFalse(state.isActive)

            // Visible tab tap animates flight and lifts.
            XCTAssertEqual(
                state.handleSelectionChange(
                    targetX: 120, isShowing: true, wasScrubCommitted: false, reduceMotion: false),
                .animateFlight
            )
            XCTAssertTrue(state.isActive)
            XCTAssertEqual(state.lift, 1)
            XCTAssertEqual(state.centerX, 120)

            // Disappearing mid-flight resets cleanly to rest (no stuck loupe on Back).
            state.resetToRest()
            XCTAssertFalse(state.isActive)
            XCTAssertEqual(state.lift, 0)
            XCTAssertNil(state.centerX)

            // Hidden decks snap without re-lifting, while the departing deck
            // participates in the same flight curve so overlapping crossfades never
            // show two pills at once.
            XCTAssertEqual(
                state.handleSelectionChange(
                    targetX: 200, isShowing: false, isDeparting: false, wasScrubCommitted: false, reduceMotion: false),
                .snap
            )
            XCTAssertFalse(state.isActive)

            XCTAssertEqual(
                state.handleSelectionChange(
                    targetX: 200, isShowing: false, isDeparting: true, wasScrubCommitted: false, reduceMotion: false),
                .animateFlight
            )
            XCTAssertTrue(state.isActive)
            state.resetToRest()

            XCTAssertEqual(
                state.handleSelectionChange(
                    targetX: 200, isShowing: true, wasScrubCommitted: true, reduceMotion: false),
                .snap
            )
            XCTAssertFalse(state.isActive)

            // Cross-dock scrub coordinator matches recent commits for the target bar tab only.
            let coordinator = AidenDockScrubCoordinator()
            let start = ContinuousClock.now
            coordinator.recordCommit(of: .workspaces, at: start)
            XCTAssertTrue(coordinator.isRecentCommit(for: .workspaces, now: start.advanced(by: .milliseconds(100))))
            XCTAssertFalse(coordinator.isRecentCommit(for: .bots, now: start.advanced(by: .milliseconds(100))))
            XCTAssertFalse(coordinator.isRecentCommit(for: .workspaces, now: start.advanced(by: .milliseconds(600))))
        }

        /// Floating composer pills hide worktree controls for non-Git folders,
        /// surface main + existing + new worktree options for Git workspaces, keep
        /// switching available from an existing managed worktree, and filter folders
        /// by name, repository, or branch.
        @MainActor
        func testHomeWorktreeOptionsAndWorkspaceSearch() {
            let notes = AidenWorkspace(
                id: "ws_notes",
                name: "Notes",
                permission: .ask,
                hasFolder: true,
                isManagedWorktree: false,
                branchName: nil,
                repositoryName: nil,
                git: AidenWorkspaceGitSummary(isRepo: false, branch: nil, uncommitted: nil),
                createdAt: now,
                updatedAt: now,
                revision: "rev-1"
            )
            let repo = AidenWorkspace(
                id: "ws_app",
                name: "Aiden Agent",
                permission: .ask,
                hasFolder: true,
                isManagedWorktree: false,
                branchName: "main",
                repositoryName: "Aiden Agent",
                git: AidenWorkspaceGitSummary(isRepo: true, branch: "main", uncommitted: 0),
                createdAt: now,
                updatedAt: now,
                revision: "rev-2"
            )
            let managed = AidenWorkspace(
                id: "ws_wt",
                name: "Upload retry",
                permission: .ask,
                hasFolder: true,
                isManagedWorktree: true,
                branchName: "fix/upload-retry",
                repositoryName: "Aiden Agent",
                git: AidenWorkspaceGitSummary(isRepo: true, branch: "fix/upload-retry", uncommitted: 0),
                createdAt: now,
                updatedAt: now,
                revision: "rev-3"
            )
            let folders = [notes, repo, managed]
            let remoteWorktrees = [
                AidenGitWorktree(id: "ws_app", name: "Aiden Agent", branch: "main", managed: false),
                AidenGitWorktree(id: "ws_wt", name: "Upload retry", branch: "fix/upload-retry", managed: true),
            ]

            // Non-Git folder omits the worktree pill.
            XCTAssertNil(
                AidenHomeWorktreeOptions.resolve(
                    selected: notes,
                    folders: folders,
                    remoteWorktrees: nil,
                    offersNewWorktree: { _ in true },
                    startsInNewWorktree: false
                )
            )

            // Primary Git repo lists main + existing worktree + create new.
            let onMain = AidenHomeWorktreeOptions.resolve(
                selected: repo,
                folders: folders,
                remoteWorktrees: remoteWorktrees,
                offersNewWorktree: { $0 == repo.id },
                startsInNewWorktree: false
            )
            XCTAssertEqual(onMain?.workspacePillTitle, "Aiden Agent")
            XCTAssertEqual(onMain?.pillTitle, "main")
            XCTAssertEqual(onMain?.primary?.id, "ws_app")
            XCTAssertEqual(onMain?.existingWorktrees.map(\.id), ["ws_wt"])
            XCTAssertEqual(onMain?.canCreateNewWorktree, true)
            XCTAssertEqual(onMain?.isHighlighted, false)

            // Selecting an existing managed worktree keeps the repo pill and still
            // offers switching back to main or starting a new worktree from main.
            let onExisting = AidenHomeWorktreeOptions.resolve(
                selected: managed,
                folders: folders,
                remoteWorktrees: remoteWorktrees,
                offersNewWorktree: { $0 == repo.id },
                startsInNewWorktree: false
            )
            XCTAssertEqual(onExisting?.workspacePillTitle, "Aiden Agent")
            XCTAssertEqual(onExisting?.pillTitle, "fix/upload-retry")
            XCTAssertEqual(onExisting?.primary?.id, "ws_app")
            XCTAssertEqual(onExisting?.canCreateNewWorktree, true)
            XCTAssertEqual(onExisting?.isHighlighted, true)

            // Choosing New worktree highlights the pill with its canonical label.
            let onNew = AidenHomeWorktreeOptions.resolve(
                selected: repo,
                folders: folders,
                remoteWorktrees: remoteWorktrees,
                offersNewWorktree: { $0 == repo.id },
                startsInNewWorktree: true
            )
            XCTAssertEqual(onNew?.pillTitle, AidenNewWorktreeCopy.toggle)
            XCTAssertEqual(onNew?.isHighlighted, true)

            // Re-choosing the already-selected primary folder clears startsInNewWorktree
            // so the user can turn "New worktree" back off from the worktree pill.
            let composerModel = AidenHomeComposerModel(
                defaults: AidenDemoHosts.isolatedDefaults(),
                saveDelay: .zero
            )
            composerModel.choose(folder: repo.id, on: "studio")
            composerModel.startsInNewWorktree = true
            composerModel.choose(folder: repo.id, on: "studio")
            XCTAssertFalse(composerModel.startsInNewWorktree)

            // Suppressing the tab bar during an active environment-sheet round trip
            // keeps the dock hidden without hiding Home's composer.
            let sheetRoundTrip = AidenBottomChromePlan.resolve(
                besideList: false,
                tab: .chats,
                showsConversation: false,
                isAtRoot: true,
                keyboardIsUp: false,
                hasNoComputers: false,
                runningHome: .accessory,
                isComposerExpanded: true,
                suppressesTabBar: true
            )
            XCTAssertFalse(sheetRoundTrip.showsTabBar)
            XCTAssertTrue(sheetRoundTrip.showsHomeComposer)

            // Search filters workspaces by name, repository, and branch, and gates Just chat.
            XCTAssertEqual(AidenHomeWorktreeOptions.matchingFolders(folders, query: "retry").map(\.id), ["ws_wt"])
            XCTAssertEqual(AidenHomeWorktreeOptions.matchingFolders(folders, query: "notes").map(\.id), ["ws_notes"])
            XCTAssertEqual(AidenHomeWorktreeOptions.matchingFolders(folders, query: "main").map(\.id), ["ws_app"])
            XCTAssertTrue(AidenHomeWorktreeOptions.matchesJustChat(query: ""))
            XCTAssertTrue(AidenHomeWorktreeOptions.matchesJustChat(query: "just"))
            XCTAssertFalse(AidenHomeWorktreeOptions.matchesJustChat(query: "notes"))
        }

        /// A notification's chat opens beside Chats' list. With a page pushed over
        /// it, the Inbox still counts it as open, so its replies aren't news.
        func testAChatSelectedBesideTheChatsListCountsAsOpenUnderAPage() {
            let navigation = AidenAppNavigation()
            navigation.besideList = true
            navigation.open(.chat(id("c1")))
            navigation.push(.machines, over: .chat(id("c1")))
            XCTAssertEqual(navigation.tab, .chats)
            XCTAssertEqual(navigation.chatsPath.last, .machines)

            XCTAssertEqual(navigation.inboxOpenChat, id("c1"))

            navigation.tab = .bots
            XCTAssertNil(navigation.inboxOpenChat)
        }

        // MARK: Chats list

        private func chat(_ chatID: String, _ title: String, minutesAgo: Double, workspace: String = "default")
            -> AidenChatSummary
        {
            let updated = now.addingTimeInterval(-minutesAgo * 60)
            return AidenChatSummary(
                id: chatID, workspaceId: workspace, title: title, titlePending: false,
                createdAt: updated.addingTimeInterval(-60), updatedAt: updated,
                revision: "rev-\(chatID)", activity: .idle
            )
        }

        private func snapshot(
            _ instanceId: String,
            device: String = "demo-device",
            chats: [AidenChatSummary] = [],
            bots: [AidenBotSummary] = [],
            online: Bool = true,
            blocked: Bool = false
        ) -> AidenHostInboxSnapshot {
            AidenHostInboxSnapshot(
                instanceId: instanceId, deviceId: device, chats: chats,
                workspaceNames: ["default": "Project-\(instanceId)"], isOnline: online, isBlocked: blocked,
                fetchedAt: now, bots: bots
            )
        }

        func testChatsAreNewestFirstAcrossMachinesWithTheirOwnWorkspaceNames() {
            let entries = AidenChatsList.entries(
                snapshots: [
                    snapshot("studio", chats: [chat("a", "Old", minutesAgo: 30), chat("b", "Newest", minutesAgo: 1)]),
                    snapshot("laptop", chats: [chat("a", "Middle", minutesAgo: 10)], online: false),
                ],
                hiddenMachines: []
            )

            XCTAssertEqual(entries.map(\.title), ["Newest", "Middle", "Old"])
            XCTAssertEqual(entries.map(\.workspaceName), ["Project-studio", "Project-laptop", "Project-studio"])
            XCTAssertEqual(entries.map(\.isOnline), [true, false, true])
            XCTAssertEqual(
                entries[1].route, .chat(id("a", on: "laptop")), "The same chat id on two machines is two chats")
        }

        func testBlockedAndHiddenMachinesListNoChats() {
            let entries = AidenChatsList.entries(
                snapshots: [
                    snapshot("studio", chats: [chat("a", "Kept", minutesAgo: 1)]),
                    snapshot("blocked", chats: [chat("b", "Blocked", minutesAgo: 1)], blocked: true),
                    snapshot("hidden", chats: [chat("c", "Hidden", minutesAgo: 1)]),
                ],
                hiddenMachines: ["hidden"]
            )

            XCTAssertEqual(entries.map(\.title), ["Kept"])
        }

        func testARepeatedChatIsListedOnceAsItsNewerCopyAndTheOrderIsStable() {
            let snapshots = [
                snapshot("studio", chats: [chat("a", "Stale", minutesAgo: 20), chat("a", "Fresh", minutesAgo: 2)]),
                snapshot(
                    "studio",
                    chats: [chat("z", "Second snapshot", minutesAgo: 0), chat("a", "Older again", minutesAgo: 30)]),
                snapshot("laptop", chats: [chat("t", "Tie one", minutesAgo: 5)]),
                snapshot("mini", chats: [chat("t", "Tie two", minutesAgo: 5)]),
            ]

            let forward = AidenChatsList.entries(snapshots: snapshots, hiddenMachines: [])
            let backward = AidenChatsList.entries(snapshots: snapshots.reversed(), hiddenMachines: [])

            XCTAssertEqual(forward.filter { $0.id.objectId == "a" }.map(\.title), ["Fresh"])
            XCTAssertEqual(forward.map(\.title), ["Second snapshot", "Fresh", "Tie one", "Tie two"])
            XCTAssertEqual(forward, backward)
        }

        func testTheLimitKeepsTheNewest() {
            let chats = (0..<20).map { chat("c\($0)", "Chat \($0)", minutesAgo: Double($0)) }
            let entries = AidenChatsList.entries(
                snapshots: [snapshot("studio", chats: chats)], hiddenMachines: [], limit: 3)

            XCTAssertEqual(entries.map(\.title), ["Chat 0", "Chat 1", "Chat 2"])
            XCTAssertEqual(
                AidenChatsList.entries(snapshots: [snapshot("studio", chats: chats)], hiddenMachines: [], limit: -1), []
            )
        }

        // MARK: Drawer reveal

        func testTheDrawerTakesTheConceptsShareAndLeavesASliceOfHome() {
            // A Pro Max-class screen, as drawn: 330 of its 402 points.
            XCTAssertEqual(AidenDrawerGeometry.width(in: 402), 330)
            // A narrow screen keeps a slice of Home in view to tap.
            XCTAssertEqual(AidenDrawerGeometry.width(in: 320), 263)
            XCTAssertGreaterThanOrEqual(320 - AidenDrawerGeometry.width(in: 320), 56)
            XCTAssertEqual(AidenDrawerGeometry.width(in: 60), 4)
            // A wide one stops growing it.
            XCTAssertEqual(AidenDrawerGeometry.width(in: 700), 360)
            XCTAssertEqual(AidenDrawerGeometry.width(in: 0), 0)
        }

        func testSidewaysTheDrawerStartsPastTheCameraAndHomeMovesPastBoth() {
            // A Pro Max held sideways: 956 wide, 62 of them beside the camera.
            let column = AidenDrawerGeometry.width(in: 956, leadingInset: 62)
            XCTAssertEqual(column, 360)
            // Home clears the inset and the whole column, so nothing of the drawer sits under it.
            XCTAssertEqual(AidenDrawerGeometry.travel(in: 956, leadingInset: 62), 422)
            // Upright there's no inset and Home moves by the column alone.
            XCTAssertEqual(AidenDrawerGeometry.travel(in: 402, leadingInset: 0), 330)
            // A slice of Home stays in view past the inset too.
            let narrow = AidenDrawerGeometry.travel(in: 400, leadingInset: 62)
            XCTAssertGreaterThanOrEqual(400 - narrow, AidenDrawerGeometry.minimumSlice)
            XCTAssertEqual(AidenDrawerGeometry.travel(in: 50, leadingInset: 62), 0)
        }

        func testTheRevealFollowsTheFingerAndStaysInRange() {
            let width: CGFloat = 330
            XCTAssertEqual(
                AidenDrawerGeometry.progress(start: 0, translation: 165, width: width, rightToLeft: false), 0.5)
            XCTAssertEqual(
                AidenDrawerGeometry.progress(start: 0, translation: 500, width: width, rightToLeft: false), 1)
            XCTAssertEqual(
                AidenDrawerGeometry.progress(start: 0, translation: -40, width: width, rightToLeft: false), 0)
            // Dragging an open drawer back toward the leading edge closes it.
            XCTAssertEqual(
                AidenDrawerGeometry.progress(start: 1, translation: -66, width: width, rightToLeft: false), 0.8,
                accuracy: 0.0001)
            // Right to left, the leading edge is on the right, so the finger moves left.
            XCTAssertEqual(
                AidenDrawerGeometry.progress(start: 0, translation: -165, width: width, rightToLeft: true), 0.5)
            XCTAssertEqual(AidenDrawerGeometry.progress(start: 0, translation: 165, width: width, rightToLeft: true), 0)
        }

        func testMeasuringTheDrawersOwnScreenMidSwipeKeepsHomeWhereItIs() {
            let reveal = AidenDrawerReveal()
            // A closed Duo: the shell sees the whole screen, the drawer's cover a
            // narrower one beside the system rail.
            reveal.measure(screen: .init(width: 402, leadingInset: 0))
            reveal.progress = 0.5
            let before = AidenDrawerGeometry.contentOffset(
                progress: reveal.progress, travel: reveal.travel, reduceMotion: false)
            XCTAssertEqual(before, 165)
            reveal.measure(drawer: .init(width: 360, leadingInset: 0))
            XCTAssertNotEqual(reveal.travel, 330)
            let after = AidenDrawerGeometry.contentOffset(
                progress: reveal.progress, travel: reveal.travel, reduceMotion: false)
            XCTAssertEqual(after, before, accuracy: 0.001)
            // Shut stays shut and open stays open, at the new width.
            reveal.progress = 1
            reveal.measure(drawer: nil)
            XCTAssertEqual(reveal.progress, 1)
            reveal.progress = 0
            reveal.measure(drawer: .init(width: 360, leadingInset: 0))
            XCTAssertEqual(reveal.progress, 0)
        }

        func testLettingGoSettlesByPositionUnlessItWasAFlick() {
            let width: CGFloat = 330
            // Slow: whichever side of halfway it would coast to.
            XCTAssertTrue(AidenDrawerGeometry.settlesOpen(progress: 0.6, velocity: 0, width: width, rightToLeft: false))
            XCTAssertFalse(
                AidenDrawerGeometry.settlesOpen(progress: 0.4, velocity: 0, width: width, rightToLeft: false))
            // A modest push carries a 40% reveal past halfway.
            XCTAssertTrue(
                AidenDrawerGeometry.settlesOpen(progress: 0.4, velocity: 300, width: width, rightToLeft: false))
            // A flick wins whatever the position.
            XCTAssertTrue(
                AidenDrawerGeometry.settlesOpen(progress: 0.1, velocity: 900, width: width, rightToLeft: false))
            XCTAssertFalse(
                AidenDrawerGeometry.settlesOpen(progress: 0.9, velocity: -900, width: width, rightToLeft: false))
            // Right to left, a flick to the left opens it.
            XCTAssertTrue(
                AidenDrawerGeometry.settlesOpen(progress: 0.1, velocity: -900, width: width, rightToLeft: true))
            XCTAssertFalse(
                AidenDrawerGeometry.settlesOpen(progress: 0.9, velocity: 900, width: width, rightToLeft: true))
        }

        func testHomeSlidesByTheRevealAndHoldsStillUnderReduceMotion() {
            XCTAssertEqual(AidenDrawerGeometry.contentOffset(progress: 0.5, travel: 330, reduceMotion: false), 165)
            XCTAssertEqual(AidenDrawerGeometry.contentOffset(progress: 1.4, travel: 330, reduceMotion: false), 330)
            XCTAssertEqual(AidenDrawerGeometry.contentOffset(progress: 1, travel: 330, reduceMotion: true), 0)
            // The drawer drifts in from a little behind, and is in place once open.
            XCTAssertLessThan(AidenDrawerGeometry.drawerOffset(progress: 0, width: 330, reduceMotion: false), 0)
            XCTAssertEqual(AidenDrawerGeometry.drawerOffset(progress: 1, width: 330, reduceMotion: false), 0)
            XCTAssertEqual(AidenDrawerGeometry.drawerOffset(progress: 0, width: 330, reduceMotion: true), 0)
        }

        // MARK: Pins

        func testPinsToggleInOrderAndSurviveARelaunch() {
            let defaults = AidenDemoHosts.isolatedDefaults()
            let store = AidenDrawerPinsStore(defaults: defaults)
            let bot = AidenDrawerPin(kind: .bot, id: id("b1"))
            let workspace = AidenDrawerPin(kind: .workspace, id: id("w1"))

            store.toggle(bot)
            store.toggle(workspace)
            XCTAssertEqual(AidenDrawerPinsStore(defaults: defaults).pins, [bot, workspace])

            store.toggle(bot)
            XCTAssertFalse(store.isPinned(bot))
            XCTAssertEqual(AidenDrawerPinsStore(defaults: defaults).pins, [workspace])

            store.toggle(workspace)
            XCTAssertNil(defaults.object(forKey: AidenDrawerPinsStore.key), "No pins leaves nothing saved")
        }

        func testABotAndAWorkspaceWithTheSameIdAreTwoPins() {
            let store = AidenDrawerPinsStore(defaults: AidenDemoHosts.isolatedDefaults())
            store.toggle(AidenDrawerPin(kind: .bot, id: id("same")))
            store.toggle(AidenDrawerPin(kind: .workspace, id: id("same")))

            XCTAssertEqual(store.pins.map(\.route), [.bot(id("same")), .workspace(id("same"))])
        }

        func testSavedDuplicatePinsLoadOnce() throws {
            let defaults = AidenDemoHosts.isolatedDefaults()
            let pin = AidenDrawerPin(kind: .bot, id: id("b1"))
            defaults.set(try JSONEncoder().encode([pin, pin]), forKey: AidenDrawerPinsStore.key)

            XCTAssertEqual(AidenDrawerPinsStore(defaults: defaults).pins, [pin])
        }

        func testUnpairingAMachinePurgesOnlyItsPins() {
            let defaults = AidenDemoHosts.isolatedDefaults()
            let store = AidenDrawerPinsStore(defaults: defaults)
            let kept = AidenDrawerPin(kind: .bot, id: id("b1", on: "laptop"))
            store.toggle(AidenDrawerPin(kind: .bot, id: id("b1")))
            store.toggle(kept)
            store.toggle(AidenDrawerPin(kind: .workspace, id: id("w1")))

            store.purge(instanceID: "studio")

            XCTAssertEqual(store.pins, [kept])
            XCTAssertEqual(AidenDrawerPinsStore(defaults: defaults).pins, [kept])
        }

        private func bot(_ botID: String, name: String, extra: [String: Any] = [:]) throws -> AidenBotSummary {
            let formatter = ISO8601DateFormatter()
            formatter.formatOptions = [.withInternetDateTime, .withFractionalSeconds]
            var object: [String: Any] = [
                "id": botID, "name": name, "purpose": "",
                "avatar": ["semantic": ["version": 1, "shape": "orb", "color": "rose"]],
                "health": "ready",
                "createdAt": formatter.string(from: now), "updatedAt": formatter.string(from: now),
                "revision": "bot_revision_\(botID)",
            ]
            object.merge(extra) { _, new in new }
            return try AidenRemoteJSONDecoder.decode(
                AidenBotSummary.self, from: JSONSerialization.data(withJSONObject: object))
        }

        func testPinnedItemsAreNamedFromTheirOwnMachineAndAMissingOneIsHiddenNotLost() throws {
            let scout = AidenDrawerPin(kind: .bot, id: id("scout"))
            let project = AidenDrawerPin(kind: .workspace, id: id("default", on: "laptop"))
            let gone = AidenDrawerPin(kind: .bot, id: id("deleted"))
            let elsewhere = AidenDrawerPin(kind: .bot, id: id("scout", on: "unlisted"))
            let pins = [gone, project, scout, elsewhere]
            let snapshots = [
                snapshot("studio", bots: [try bot("scout", name: "Scout")]),
                snapshot("laptop", online: false),
            ]

            let items = AidenDrawerPinned.items(pins: pins, snapshots: snapshots, hiddenMachines: [])

            XCTAssertEqual(items.map(\.pin), [project, scout])
            XCTAssertEqual(items.map(\.name), ["Project-laptop", "Scout"])
            XCTAssertEqual(items.map(\.isOnline), [false, true])
            XCTAssertTrue(
                AidenDrawerPinned.items(pins: pins, snapshots: snapshots, hiddenMachines: ["studio", "laptop"]).isEmpty)
        }

        /// A pinned Bot's dot follows the Inbox: open cards, an interrupted run
        /// and a lost model each need the person; a quiet Bot doesn't.
        func testAPinnedBotNeedsYouWhenTheInboxSaysSo() throws {
            let names = ["quiet", "cards", "interrupted", "model"]
            let bots = [
                try bot("quiet", name: "quiet", extra: ["sessionState": "idle"]),
                try bot("cards", name: "cards", extra: ["issueCount": 2]),
                try bot("interrupted", name: "interrupted", extra: ["sessionState": "interrupted"]),
                try bot("model", name: "model", extra: ["sessionState": "needs_model"]),
            ]
            let items = AidenDrawerPinned.items(
                pins: names.map { AidenDrawerPin(kind: .bot, id: id($0)) },
                snapshots: [snapshot("studio", bots: bots)],
                hiddenMachines: []
            )

            XCTAssertEqual(items.map(\.name), names)
            XCTAssertEqual(items.map(\.needsYou), [false, true, true, true])
        }

        func testAPinOnAnotherPairingOfTheSameMachineIsNotShown() throws {
            let pin = AidenDrawerPin(kind: .bot, id: id("scout", device: "old-phone"))
            let items = AidenDrawerPinned.items(
                pins: [pin],
                snapshots: [snapshot("studio", bots: [try bot("scout", name: "Scout")])],
                hiddenMachines: []
            )

            XCTAssertEqual(items, [])
        }
    }
#endif
