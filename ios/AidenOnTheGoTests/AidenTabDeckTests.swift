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

    func testOnlyAnArrivingTabFadesAndReduceMotionCuts() {
        XCTAssertNotNil(AidenTabDeckMotion.animation(arriving: true, reduceMotion: false))
        XCTAssertNil(AidenTabDeckMotion.animation(arriving: false, reduceMotion: false))
        XCTAssertNil(AidenTabDeckMotion.animation(arriving: true, reduceMotion: true))
    }

    /// The tab before stays whole until the new one has come to rest, however
    /// the person changes their mind on the way.
    func testSomeTabIsAlwaysWhole() {
        func opacities(_ showing: AidenAppTab, settled: AidenAppTab) -> [Double] {
            [.chats, .inbox, .bots].map { AidenTabDeckMotion.opacity(of: $0, showing: showing, settled: settled) }
        }
        let arriving = AidenTabDeckMotion.faded
        XCTAssertEqual(opacities(.chats, settled: .chats), [1, 0, 0])
        XCTAssertEqual(opacities(.inbox, settled: .chats), [1, arriving, 0])
        XCTAssertEqual(opacities(.bots, settled: .chats), [1, 0, arriving], "passed on to a third tab")
        XCTAssertEqual(opacities(.bots, settled: .bots), [0, 0, 1])
        XCTAssertLessThan(arriving, 1, "the last step to whole has to be a change of its own")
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
