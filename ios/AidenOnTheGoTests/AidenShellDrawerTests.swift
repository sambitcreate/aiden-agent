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
    private var keyboardPutAway = 0
    private lazy var drawer: AidenShellDrawer = {
        let drawer = AidenShellDrawer(navigation: navigation) { [unowned self] open, stop in
            self.drawer.reveal.progress = open ? 1 : 0
            slides.append((open, stop))
        }
        drawer.present = { [unowned self] in presented.append($0) }
        drawer.focusMenuButton = { [unowned self] in menuFocuses += 1 }
        drawer.putKeyboardAway = { [unowned self] in keyboardPutAway += 1 }
        drawer.reveal.measure(screen: .init(width: 402, leadingInset: 0))
        return drawer
    }()

    private func stopSlide() { slides.last?.stop() }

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
        drawer.close(refocusingMenu: true)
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
        drawer.close(then: .runOn)
        stopSlide()
        XCTAssertEqual(presented, [], "presented over a cover on its way out")
        drawer.coverLeft()
        XCTAssertEqual(presented, [.runOn])
        XCTAssertEqual(menuFocuses, 0, "VoiceOver goes to the sheet")

        opened()
        drawer.close(refocusingMenu: true)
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
        drawer.dragged(-60)
        drawer.dragEnded(velocity: 0)
        XCTAssertEqual(slides.last?.open, true)
        drawer.dragged(-60)
        drawer.dragEnded(velocity: -900)
        XCTAssertEqual(slides.last?.open, false)
        stopSlide()
        XCTAssertFalse(drawer.coverIsUp)
    }
}
#endif
