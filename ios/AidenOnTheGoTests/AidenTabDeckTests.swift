#if DEBUG
    import XCTest
    @testable import AidenOnTheGo

    /// Which tabs the compact deck keeps built, which it builds ahead, and how a
    /// view inside one learns that its tab is showing.
    @MainActor
    final class AidenTabDeckTests: XCTestCase {
        private func plan(
            showing: AidenAppTab,
            built: Set<AidenAppTab>,
            pushed: Set<AidenAppTab> = []
        ) -> AidenTabDeckPlan {
            AidenTabDeckPlan(showing: showing, built: built, pushed: pushed)
        }

        func testTheShowingTabIsKeptBeforeAnythingIsBuilt() {
            let plan = plan(showing: .inbox, built: [])
            XCTAssertTrue(plan.keeps(.inbox))
            XCTAssertFalse(plan.keeps(.chats))
            XCTAssertFalse(plan.keeps(.bots))
            XCTAssertFalse(plan.keeps(.workspaces))
        }

        func testAVisitedTabAtItsRootStaysBuiltWhileAnotherShows() {
            let plan = plan(showing: .bots, built: [.chats, .bots])
            XCTAssertTrue(plan.keeps(.chats))
            XCTAssertTrue(plan.keeps(.bots))
            XCTAssertFalse(plan.keeps(.inbox), "A tab nobody has built yet isn't there to keep")
        }

        func testAHiddenTabWithAScreenPushedIsLetGo() {
            let plan = plan(showing: .bots, built: [.chats, .bots, .inbox], pushed: [.chats])
            XCTAssertFalse(plan.keeps(.chats), "The pushed chat would still count as on screen")
            XCTAssertTrue(plan.keeps(.inbox))
        }

        func testTheShowingTabIsKeptWithAScreenPushed() {
            let plan = plan(showing: .chats, built: [.chats], pushed: [.chats])
            XCTAssertTrue(plan.keeps(.chats))
        }

        func testTabsAreBuiltAheadInTheDocksOrder() {
            XCTAssertEqual(plan(showing: .inbox, built: [.inbox]).nextToWarm, .chats)
            XCTAssertEqual(plan(showing: .inbox, built: [.inbox, .chats]).nextToWarm, .bots)
            XCTAssertEqual(plan(showing: .inbox, built: [.inbox, .chats, .bots]).nextToWarm, .workspaces)
            XCTAssertNil(plan(showing: .inbox, built: Set(AidenAppTab.allCases)).nextToWarm)
        }

        func testNothingIsBuiltAheadUnderAPushedScreen() {
            XCTAssertNil(plan(showing: .chats, built: [.chats], pushed: [.chats]).nextToWarm)
        }

        func testATabThatWouldOpenOnAPushedScreenIsNotBuiltAhead() {
            // Built hidden, its pushed chat would be let go at once; it waits
            // for its own visit instead.
            let plan = plan(showing: .chats, built: [.chats], pushed: [.bots])
            XCTAssertEqual(plan.nextToWarm, .workspaces)
        }

        func testReduceMotionCutsBothWays() {
            XCTAssertNil(AidenTabDeckMotion.animation(arriving: true, reduceMotion: true))
            XCTAssertNil(AidenTabDeckMotion.animation(arriving: false, reduceMotion: true))
            XCTAssertNotNil(AidenTabDeckMotion.animation(arriving: true, reduceMotion: false))
            XCTAssertNotNil(AidenTabDeckMotion.animation(arriving: false, reduceMotion: false))
        }

        func testAViewOutsideTheDeckIsAlwaysShowing() {
            XCTAssertTrue(AidenTabPresence().isShowing)
        }

        func testAViewInTheDeckFollowsTheChosenTab() {
            let navigation = AidenAppNavigation()
            let bots = AidenTabPresence(tab: .bots, navigation: navigation)
            let chats = AidenTabPresence(tab: .chats, navigation: navigation)
            XCTAssertTrue(chats.isShowing)
            XCTAssertFalse(bots.isShowing)
            navigation.tab = .bots
            XCTAssertTrue(bots.isShowing)
            XCTAssertFalse(chats.isShowing)
        }
    }
#endif
