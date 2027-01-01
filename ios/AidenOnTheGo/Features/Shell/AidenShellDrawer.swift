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
    /// What opens, or takes VoiceOver, once the drawer has gone.
    @ObservationIgnored var go: (AidenDrawerMachine.Next) -> Void = { _ in }

    @ObservationIgnored private var machine = AidenDrawerMachine()
    @ObservationIgnored private var searchSlide = AidenTaskSlot<UUID>()
    /// Where the drawer and the finger were when it took hold.
    @ObservationIgnored private var grip: (progress: CGFloat, translation: CGFloat)?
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
        send(.swiped)
        if machine.state == .tracking { grip = (reveal.progress, 0) }
    }

    func swiped(_ movement: AidenDrawerEdgeSwipe.Movement) {
        follow(movement.translation)
    }

    /// Nil when the system cancelled the swipe.
    func swipeEnded(_ movement: AidenDrawerEdgeSwipe.Movement?) {
        letGo(velocity: movement?.velocity)
    }

    func dragged(_ translation: CGFloat) {
        if machine.state != .tracking {
            send(.dragged)
            guard machine.state == .tracking else { return }
            grip = (reveal.progress, translation)
        }
        follow(translation)
    }

    /// Nil when the system took the drag away: it settles on its nearer side.
    func dragEnded(velocity: CGFloat?) {
        letGo(velocity: velocity ?? 0)
    }

    private func follow(_ translation: CGFloat) {
        guard machine.state == .tracking, let grip else { return }
        reveal.progress = AidenDrawerGeometry.progress(
            start: grip.progress, translation: translation - grip.translation,
            width: reveal.travel, rightToLeft: rightToLeft
        )
    }

    private func letGo(velocity: CGFloat?) {
        guard machine.state == .tracking else { return }
        grip = nil
        let opens = velocity.map {
            AidenDrawerGeometry.settlesOpen(
                progress: reveal.progress, velocity: $0, width: reveal.travel, rightToLeft: rightToLeft
            )
        } ?? false
        flick = (velocity ?? 0) * (rightToLeft ? -1 : 1)
        send(.letGo(open: opens, slide: UUID()))
        flick = 0
    }

    // MARK: Effects

    private func send(_ event: AidenDrawerMachine.Event) {
        let effects = machine.handle(event)
        if coverIsUp != machine.coverIsUp { coverIsUp = machine.coverIsUp }
        if showsSearch != machine.showsSearch { showsSearch = machine.showsSearch }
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
            // The page's own slide, and a little more, so nothing shows through
            // it on the way in and it's off the screen before its cover goes.
            searchSlide.start(id) { [weak self, reduceMotion] in
                try? await Task.sleep(for: .milliseconds(reduceMotion ? 50 : 350))
                guard !Task.isCancelled, let self else { return }
                self.searchSlide.finish(id)
                self.send(.stopped(id))
            }
        case .returnFromSearch:
            searchSlide.cancel()
            searchReturns += 1
        case .putKeyboardAway:
            putKeyboardAway()
        case .go(let next):
            go(next)
        }
    }
}
