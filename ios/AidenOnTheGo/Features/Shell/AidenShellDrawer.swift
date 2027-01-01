import Observation
import SwiftUI

/// A sheet of the shell's own.
enum AidenShellSheet: Identifiable, Equatable {
    case runningChats
    case pairing(showsDesktopCheck: Bool)
    /// Run on (concept 12): every computer, which one new work starts on,
    /// and pairing another.
    case runOn

    var id: String {
        switch self {
        case .runningChats: "running-chats"
        case .runOn: "run-on"
        case .pairing(let showsDesktopCheck): "pairing-\(showsDesktopCheck)"
        }
    }
}

/// The drawer over the tabs: how it's opened, dragged and put away.
@MainActor @Observable
final class AidenShellDrawer {
    let reveal = AidenDrawerReveal()
    /// It outlasts `navigation.drawerIsOpen` while the drawer slides shut.
    private(set) var coverIsUp = false
    @ObservationIgnored var reduceMotion = false
    @ObservationIgnored var rightToLeft = false
    /// Runs before the drawer stands still over the screen.
    @ObservationIgnored var putKeyboardAway: () -> Void = {}
    @ObservationIgnored var present: (AidenShellSheet) -> Void = { _ in }
    @ObservationIgnored var focusMenuButton: () -> Void = {}
    @ObservationIgnored private var sheetAfterwards: AidenShellSheet?
    @ObservationIgnored private let navigation: AidenAppNavigation
    /// Slides the drawer and says when it has stopped. Tests stop it themselves.
    @ObservationIgnored private let slide: ((Bool, @escaping () -> Void) -> Void)?

    init(navigation: AidenAppNavigation, slide: ((Bool, @escaping () -> Void) -> Void)? = nil) {
        self.navigation = navigation
        self.slide = slide
    }

    private func settle(open: Bool, completion: @escaping () -> Void = {}) {
        if let slide { return slide(open, completion) }
        reveal.settle(open: open, reduceMotion: reduceMotion, completion: completion)
    }

    func open() {
        putKeyboardAway()
        reveal.isTracking = false
        navigation.drawerIsOpen = true
        if coverIsUp {
            settle(open: true)
        } else {
            coverIsUp = true
        }
    }

    func coverAppeared() {
        guard !reveal.isTracking, reveal.progress < 1 else { return }
        settle(open: true)
    }

    func close(refocusingMenu: Bool) {
        guard navigation.drawerIsOpen else { return }
        reveal.isTracking = false
        settle(open: false) { [self] in
            navigation.drawerIsOpen = false
            coverIsUp = false
            if refocusingMenu { focusMenuButton() }
        }
    }

    func close(then sheet: AidenShellSheet) {
        sheetAfterwards = sheet
        close(refocusingMenu: false)
    }

    /// Something the person opened put the drawer away.
    func navigationClosedIt() {
        guard !navigation.drawerIsOpen, coverIsUp else { return }
        reveal.isTracking = false
        guard reveal.progress > 0 else {
            coverIsUp = false
            return
        }
        settle(open: false) { [self] in coverIsUp = false }
    }

    func coverLeft() {
        guard let sheet = sheetAfterwards else { return }
        sheetAfterwards = nil
        present(sheet)
    }

    func swipeBegan() {
        reveal.isTracking = true
        reveal.progress = 0
        navigation.drawerIsOpen = true
        coverIsUp = true
    }

    func swiped(_ movement: AidenDrawerEdgeSwipe.Movement) {
        guard reveal.isTracking else { return }
        reveal.progress = AidenDrawerGeometry.progress(
            start: 0, translation: movement.translation, width: reveal.travel, rightToLeft: rightToLeft
        )
    }

    /// Nil when the system cancelled the swipe.
    func swipeEnded(_ movement: AidenDrawerEdgeSwipe.Movement?) {
        guard reveal.isTracking else { return }
        reveal.isTracking = false
        if let movement, settlesOpen(at: movement.velocity) {
            putKeyboardAway()
            settle(open: true)
        } else {
            close(refocusingMenu: false)
        }
    }

    func dragged(_ translation: CGFloat) {
        reveal.progress = AidenDrawerGeometry.progress(
            start: 1, translation: translation, width: reveal.travel, rightToLeft: rightToLeft
        )
    }

    func dragEnded(velocity: CGFloat) {
        if settlesOpen(at: velocity) {
            settle(open: true)
        } else {
            close(refocusingMenu: true)
        }
    }

    private func settlesOpen(at velocity: CGFloat) -> Bool {
        AidenDrawerGeometry.settlesOpen(
            progress: reveal.progress, velocity: velocity, width: reveal.travel, rightToLeft: rightToLeft
        )
    }
}
