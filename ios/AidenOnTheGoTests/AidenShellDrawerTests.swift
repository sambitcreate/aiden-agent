#if DEBUG
import XCTest
@testable import AidenOnTheGo

/// The drawer as the shell drives it: its button, the edge, a finger on it, and
/// what opens once it has gone.
@MainActor
final class AidenShellDrawerTests: XCTestCase {
    private let navigation = AidenAppNavigation()
    /// Slides under way, newest last. A later one takes an earlier one's place.
    private var slides: [(open: Bool, stop: () -> Void)] = []
    private var presented: [AidenShellSheet] = []
    private var menuFocuses = 0
    private var searchFocuses = 0
    private var keyboardPutAway = 0
    private lazy var drawer: AidenShellDrawer = {
        let drawer = AidenShellDrawer(navigation: navigation) { [unowned self] open, stop in
            self.drawer.reveal.progress = open ? 1 : 0
            slides.append((open, stop))
        }
        drawer.go = { [unowned self] in
            switch $0 {
            case .sheet(let sheet): presented.append(sheet)
            case .menuButton: menuFocuses += 1
            case .searchButton: searchFocuses += 1
            }
        }
        drawer.putKeyboardAway = { [unowned self] in keyboardPutAway += 1 }
        drawer.reveal.measure(screen: .init(width: 402, leadingInset: 0))
        return drawer
    }()

    private func stopSlide() { slides.last?.stop() }

    /// A drag counts from where it took hold.
    private func drag(by distance: CGFloat) {
        drawer.dragged(-12)
        drawer.dragged(distance - 12)
    }

    private func opened() {
        drawer.open()
        drawer.coverAppeared()
        stopSlide()
    }

    func testTheMenuButtonSlidesTheDrawerInOnceItsCoverIsUp() {
        drawer.open()
        XCTAssertTrue(drawer.coverIsUp)
        XCTAssertTrue(navigation.drawerIsOpen)
        XCTAssertEqual(keyboardPutAway, 1)
        XCTAssertTrue(slides.isEmpty, "slid before there was anything to slide")

        drawer.coverAppeared()
        XCTAssertEqual(slides.map(\.open), [true])
        stopSlide()
        XCTAssertTrue(drawer.coverIsUp)
    }

    func testClosingSlidesItShutThenTakesTheCoverAway() {
        opened()
        drawer.close(then: .menuButton)
        XCTAssertEqual(slides.last?.open, false)
        XCTAssertTrue(drawer.coverIsUp, "the cover went before the drawer had")

        stopSlide()
        XCTAssertFalse(drawer.coverIsUp)
        XCTAssertFalse(navigation.drawerIsOpen)
        drawer.coverLeft()
        XCTAssertEqual(menuFocuses, 1)
        XCTAssertEqual(presented, [])
    }

    func testASheetWaitsForTheDrawerToGo() {
        opened()
        drawer.close(then: .sheet(.runOn))
        stopSlide()
        XCTAssertEqual(presented, [], "presented over a cover on its way out")
        drawer.coverLeft()
        XCTAssertEqual(presented, [.runOn])
        XCTAssertEqual(menuFocuses, 0, "VoiceOver goes to the sheet")

        opened()
        drawer.close(then: .menuButton)
        stopSlide()
        drawer.coverLeft()
        XCTAssertEqual(presented, [.runOn], "the sheet came back with a later close")
    }

    func testSomethingThePersonOpensPutsTheDrawerAway() {
        opened()
        navigation.openNewChat(AidenHostObjectID(instanceId: "studio", deviceId: "phone", objectId: "one"))
        drawer.navigationClosedIt()
        XCTAssertEqual(slides.last?.open, false)
        stopSlide()
        XCTAssertFalse(drawer.coverIsUp)
        drawer.coverLeft()
        XCTAssertEqual(menuFocuses, 0, "VoiceOver follows what opened")
    }

    func testAnEdgeSwipeFollowsTheFingerThenSettles() {
        drawer.swipeBegan()
        drawer.coverAppeared()
        drawer.swiped(.init(translation: 165, velocity: 0))
        XCTAssertEqual(drawer.reveal.progress, 0.5, accuracy: 0.001)
        XCTAssertTrue(slides.isEmpty, "the drawer slid itself in under a finger")
        drawer.swipeEnded(.init(translation: 165, velocity: 900))
        XCTAssertEqual(slides.map(\.open), [true])
        XCTAssertEqual(keyboardPutAway, 1)
        stopSlide()
        XCTAssertTrue(navigation.drawerIsOpen)
    }

    func testAnEdgeSwipeTheSystemTakesShutsTheDrawer() {
        drawer.swipeBegan()
        drawer.swiped(.init(translation: 300, velocity: 900))
        drawer.swipeEnded(nil)
        XCTAssertEqual(slides.map(\.open), [false])
        stopSlide()
        XCTAssertFalse(drawer.coverIsUp)
        XCTAssertEqual(keyboardPutAway, 0)
    }

    func testAFingerDragsTheDrawerShutOrLeavesIt() {
        opened()
        drag(by: -60)
        drawer.dragEnded(velocity: 0)
        XCTAssertEqual(slides.last?.open, true)
        drag(by: -60)
        drawer.dragEnded(velocity: -900)
        XCTAssertEqual(slides.last?.open, false)
        stopSlide()
        XCTAssertFalse(drawer.coverIsUp)
    }

    // MARK: Caught on its way out

    func testAFingerKeepsTheDrawerItCaught() {
        opened()
        drawer.close(then: .menuButton)
        drawer.reveal.progress = 0.5
        drag(by: -33)
        stopSlide()
        XCTAssertTrue(drawer.coverIsUp, "the drawer went from under the finger")
        XCTAssertEqual(drawer.reveal.progress, 0.4, accuracy: 0.001)
    }

    func testASheetAskedForDoesntOutliveADrawerPulledBackOpen() {
        opened()
        drawer.close(then: .sheet(.runOn))
        drag(by: -60)
        drawer.dragEnded(velocity: 900)
        stopSlide()

        drawer.close(then: .menuButton)
        stopSlide()
        drawer.coverLeft()
        XCTAssertEqual(presented, [], "Computers came up after an ordinary close")
    }

    func testADrawerPulledBackOverAChatStillCloses() {
        opened()
        navigation.openNewChat(AidenHostObjectID(instanceId: "studio", deviceId: "phone", objectId: "one"))
        drawer.navigationClosedIt()
        drag(by: -60)
        drawer.dragEnded(velocity: 900)
        stopSlide()
        XCTAssertTrue(navigation.drawerIsOpen)

        drawer.close(then: .menuButton)
        stopSlide()
        XCTAssertFalse(drawer.coverIsUp, "the drawer stayed up however it was closed")
    }

    func testADragTheSystemTakesAwaySettlesOnTheNearerSide() {
        opened()
        drag(by: -60)
        drawer.dragEnded(velocity: nil)
        XCTAssertEqual(slides.last?.open, true)
        drag(by: -250)
        drawer.dragEnded(velocity: nil)
        XCTAssertEqual(slides.last?.open, false)
    }

    // MARK: Search

    /// A moment longer than Search's own slide.
    private func searchSlides() async throws { try await Task.sleep(for: .milliseconds(120)) }

    func testSearchCoversTheDrawerAndGoesBackToIt() async throws {
        drawer.reduceMotion = true
        opened()
        drawer.openSearch()
        XCTAssertTrue(drawer.showsSearch)
        XCTAssertTrue(drawer.buildsDrawer, "the drawer went before Search was over it")
        try await searchSlides()
        XCTAssertFalse(drawer.buildsDrawer)

        drawer.leaveSearch()
        XCTAssertFalse(drawer.showsSearch)
        XCTAssertTrue(drawer.buildsDrawer, "Search slid off an empty drawer")
        XCTAssertEqual(drawer.searchReturns, 1)
        XCTAssertTrue(drawer.coverIsUp)

        drawer.close(then: .menuButton)
        stopSlide()
        drawer.coverLeft()
        XCTAssertEqual(drawer.searchReturns, 0)
    }

    func testSearchOpenedFromAScreenGoesBackToTheScreen() async throws {
        drawer.reduceMotion = true
        drawer.openSearch()
        XCTAssertTrue(drawer.coverIsUp)
        XCTAssertFalse(drawer.showsSearch, "the page would appear without its slide")
        drawer.coverAppeared()
        XCTAssertTrue(drawer.showsSearch)
        XCTAssertTrue(drawer.isSearchAlone)
        try await searchSlides()

        keyboardPutAway = 0
        drawer.leaveSearch()
        XCTAssertEqual(keyboardPutAway, 1, "the keyboard stayed up under the screen, then vanished with the cover")
        XCTAssertFalse(drawer.showsSearch)
        XCTAssertTrue(drawer.coverIsUp, "the cover took the page with it")
        try await searchSlides()
        XCTAssertFalse(drawer.coverIsUp)
        drawer.coverLeft()
        XCTAssertEqual(searchFocuses, 1)
        XCTAssertEqual(menuFocuses, 0)
        XCTAssertTrue(slides.isEmpty, "the drawer moved")
        XCTAssertEqual(drawer.reveal.progress, 0)
    }

    // MARK: The slide

    func testASlideKnowsWhereItsDrawn() {
        let start = ContinuousClock.now
        for reduceMotion in [false, true] {
            let closing = AidenDrawerSlide(from: 1, to: 0, reduceMotion: reduceMotion, started: start)
            XCTAssertEqual(closing.progress(at: start), 1, accuracy: 0.001)
            let mid = closing.progress(at: start + .milliseconds(100))
            XCTAssertGreaterThan(mid, 0.1)
            XCTAssertLessThan(mid, 0.9)
            XCTAssertEqual(closing.progress(at: start + .seconds(2)), 0, accuracy: 0.001)
        }
        let flicked = AidenDrawerSlide(from: 0.5, to: 1, velocity: 1200, travel: 330, reduceMotion: false, started: start)
        let settled = AidenDrawerSlide(from: 0.5, to: 1, reduceMotion: false, started: start)
        XCTAssertGreaterThan(
            flicked.progress(at: start + .milliseconds(50)), settled.progress(at: start + .milliseconds(50)),
            "a flick carries on"
        )
        XCTAssertLessThanOrEqual(flicked.progress(at: start + .milliseconds(120)), 1)
    }

    func testNormalizedVelocityHandlesZeroDistanceAndRightToLeft() {
        XCTAssertEqual(AidenDrawerSlide.normalizedVelocity(900, from: 1, to: 1, travel: 330), 0)
        XCTAssertEqual(AidenDrawerSlide.normalizedVelocity(900, from: 0.999, to: 1, travel: 330), 0)
        XCTAssertEqual(AidenDrawerSlide.normalizedVelocity(900, from: 0, to: 1, travel: 0), 0)
        XCTAssertEqual(AidenDrawerSlide.normalizedVelocity(-900, from: 0, to: 1, travel: 330), 0)
        XCTAssertEqual(
            AidenDrawerSlide.normalizedVelocity(-660, from: 0, to: 1, travel: 330, rightToLeft: true),
            2,
            accuracy: 0.001
        )
        XCTAssertEqual(
            AidenDrawerSlide.normalizedVelocity(660, from: 1, to: 0, travel: 330, rightToLeft: true),
            2,
            accuracy: 0.001
        )
        XCTAssertEqual(AidenDrawerSlide.normalizedVelocity(100_000, from: 0, to: 1, travel: 330), 12)
    }

    func testSettledDragPlaysHapticOnceOnlyWhenLandingOnTheOppositeSide() {
        var settledDrags = 0
        drawer.onSettledDrag = { settledDrags += 1 }

        // Menu button open / close: no drag haptic.
        opened()
        drawer.close(then: .menuButton)
        stopSlide()
        drawer.coverLeft()
        XCTAssertEqual(settledDrags, 0)

        // Edge swipe that falls back closed: no haptic.
        drawer.swipeBegan()
        drawer.swiped(.init(translation: 30, velocity: 0))
        drawer.swipeEnded(.init(translation: 30, velocity: 0))
        stopSlide()
        drawer.coverLeft()
        XCTAssertEqual(settledDrags, 0)

        // Cancelled edge swipe: no haptic.
        drawer.swipeBegan()
        drawer.swiped(.init(translation: 280, velocity: 900))
        drawer.swipeEnded(nil)
        stopSlide()
        drawer.coverLeft()
        XCTAssertEqual(settledDrags, 0)

        // Edge swipe that opens: one haptic.
        drawer.swipeBegan()
        drawer.swiped(.init(translation: 200, velocity: 900))
        drawer.swipeEnded(.init(translation: 200, velocity: 900))
        stopSlide()
        XCTAssertEqual(settledDrags, 1)

        // Drag on open drawer that bounces back open: no haptic.
        drag(by: -40)
        drawer.dragEnded(velocity: 0)
        stopSlide()
        XCTAssertEqual(settledDrags, 1)

        // System-cancelled drag that settles closed: no haptic.
        drag(by: -250)
        drawer.dragEnded(velocity: nil)
        stopSlide()
        drawer.coverLeft()
        XCTAssertEqual(settledDrags, 1)

        // Drag on open drawer that closes: one haptic.
        opened()
        drag(by: -80)
        drawer.dragEnded(velocity: -900)
        stopSlide()
        XCTAssertEqual(settledDrags, 2)
    }
}
#endif
