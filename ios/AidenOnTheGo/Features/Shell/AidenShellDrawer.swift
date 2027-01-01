import Observation
import SwiftUI

/// A sheet of the shell's own.
enum AidenShellSheet: Identifiable, Equatable, Sendable {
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

    /// Pairing leads with the camera, which takes the whole screen.
    var coversScreen: Bool {
        switch self {
        case .pairing: true
        case .runningChats, .runOn: false
        }
    }
}

/// The drawer over the tabs: runs what `AidenDrawerMachine` decides.
@MainActor @Observable
final class AidenShellDrawer {
    let reveal = AidenDrawerReveal()
    private(set) var coverIsUp = false
    private(set) var showsSearch = false
    private(set) var buildsDrawer = true
    private(set) var isSearchAlone = false
    /// How often Search went back to the open drawer, so VoiceOver lands on
    /// the search entry rather than the drawer's heading. Zero once it closes.
    private(set) var searchReturns = 0

    @ObservationIgnored var reduceMotion = false
    @ObservationIgnored var rightToLeft = false
    @ObservationIgnored var putKeyboardAway: () -> Void = {}
    /// Fires once when a finger drag settles on the opposite side from where it started.
    @ObservationIgnored var onSettledDrag: () -> Void = {}
    /// What opens, or takes VoiceOver, once the drawer has gone.
    @ObservationIgnored var go: (AidenDrawerMachine.Next) -> Void = { _ in }

    @ObservationIgnored private var machine = AidenDrawerMachine()
    /// Where the drawer and the finger were when it took hold.
    @ObservationIgnored private var grip: (progress: CGFloat, translation: CGFloat, startedOpen: Bool)?
    /// How fast the finger that just let go was moving, toward open.
    @ObservationIgnored private var flick: CGFloat = 0
    @ObservationIgnored private let navigation: AidenAppNavigation
    /// Slides the drawer and says when it has stopped. Tests stop it themselves.
    @ObservationIgnored private let slide: ((Bool, @escaping () -> Void) -> Void)?

    init(navigation: AidenAppNavigation, slide: ((Bool, @escaping () -> Void) -> Void)? = nil) {
        self.navigation = navigation
        self.slide = slide
    }

    func open() { send(.menuOpened(slide: UUID())) }

    /// Over the drawer when it's up, otherwise over the screen.
    func openSearch() { send(.searchOpened(slide: UUID())) }

    func leaveSearch() { send(.searchBack(slide: UUID())) }

    func coverAppeared() { send(.coverUp(slide: UUID())) }

    func close(then next: AidenDrawerMachine.Next? = nil) { send(.closed(then: next, slide: UUID())) }

    /// Something the person opened put the drawer away.
    func navigationClosedIt() {
        if !navigation.drawerIsOpen, machine.isOpen { close() }
    }

    func coverLeft() {
        searchReturns = 0
        send(.coverGone)
    }

    // MARK: Under a finger

    func swipeBegan() {
        let wasOpen = machine.isOpen
        send(.swiped)
        if machine.state == .tracking { grip = (reveal.progress, 0, wasOpen) }
    }

    func swiped(_ movement: AidenDrawerEdgeSwipe.Movement) {
        follow(movement.translation)
    }

    /// Nil when the system cancelled the swipe.
    func swipeEnded(_ movement: AidenDrawerEdgeSwipe.Movement?) {
        letGo(velocity: movement?.velocity, cancelled: movement == nil)
    }

    func dragged(_ translation: CGFloat) {
        if machine.state != .tracking {
            let wasOpen = machine.isOpen
            send(.dragged)
            guard machine.state == .tracking else { return }
            grip = (reveal.progress, translation, wasOpen)
        }
        follow(translation)
    }

    /// Nil when the system took the drag away: it settles on its nearer side.
    func dragEnded(velocity: CGFloat?) {
        letGo(velocity: velocity ?? 0, cancelled: velocity == nil)
    }

    private func follow(_ translation: CGFloat) {
        guard machine.state == .tracking, let grip else { return }
        reveal.progress = AidenDrawerGeometry.progress(
            start: grip.progress, translation: translation - grip.translation,
            width: reveal.travel, rightToLeft: rightToLeft
        )
    }

    private func letGo(velocity: CGFloat?, cancelled: Bool) {
        guard machine.state == .tracking else { return }
        let startedOpen = grip?.startedOpen ?? false
        grip = nil
        let opens = velocity.map {
            AidenDrawerGeometry.settlesOpen(
                progress: reveal.progress, velocity: $0, width: reveal.travel, rightToLeft: rightToLeft
            )
        } ?? false
        if !cancelled, opens != startedOpen {
            onSettledDrag()
        }
        flick = (velocity ?? 0) * (rightToLeft ? -1 : 1)
        send(.letGo(open: opens, slide: UUID()))
        flick = 0
    }

    // MARK: Effects

    private func send(_ event: AidenDrawerMachine.Event) {
        let effects = machine.handle(event)
        let nextShowsSearch = machine.showsSearch
        let animatesSearch = effects.contains {
            if case .slideSearch = $0 { return true }
            return false
        }
        if coverIsUp != machine.coverIsUp { coverIsUp = machine.coverIsUp }
        if !animatesSearch, showsSearch != nextShowsSearch {
            withAnimation(AidenMotion.fade.animation(reduceMotion: reduceMotion)) {
                showsSearch = nextShowsSearch
            }
        }
        if buildsDrawer != machine.buildsDrawer { buildsDrawer = machine.buildsDrawer }
        if isSearchAlone != machine.isSearchAlone { isSearchAlone = machine.isSearchAlone }
        if navigation.drawerIsOpen != machine.isOpen { navigation.drawerIsOpen = machine.isOpen }
        effects.forEach(run)
    }

    private func run(_ effect: AidenDrawerMachine.Effect) {
        switch effect {
        case .slide(let open, let id):
            let stopped = { [weak self] in
                guard let self else { return }
                self.send(.stopped(id))
            }
            if let slide {
                slide(open, stopped)
            } else {
                reveal.settle(open: open, velocity: flick, reduceMotion: reduceMotion, completion: stopped)
            }
        case .follow:
            reveal.hold()
        case .slideSearch(let id):
            let next = machine.showsSearch
            withAnimation(AidenMotion.fade.animation(reduceMotion: reduceMotion)) {
                if showsSearch != next { showsSearch = next }
            } completion: { [weak self] in
                Task { @MainActor [weak self] in
                    self?.send(.stopped(id))
                }
            }
        case .returnFromSearch:
            searchReturns += 1
        case .putKeyboardAway:
            putKeyboardAway()
        case .go(let next):
            go(next)
        }
    }
}
