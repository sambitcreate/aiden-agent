import Foundation

/// The drawer's cover, from its first point to what opens once it has gone. The
/// cover holds the drawer, Search over the drawer, or Search alone over the
/// screen it was opened from.
struct AidenDrawerMachine: Equatable, Sendable {
    enum Under: Equatable, Sendable {
        case drawer, screen
    }

    enum Next: Equatable, Sendable {
        case sheet(AidenShellSheet)
        case menuButton
        case searchButton
    }

    enum State: Equatable, Sendable {
        case closed
        /// The cover is on its way up. What's on it slides in once it's there.
        case rising(search: Bool)
        /// Under a finger.
        case tracking
        case opening(UUID)
        case open
        case closing(UUID, then: Next?)
        /// `arriving` is its slide in; without one, nothing under it shows.
        case searching(over: Under, arriving: UUID?)
        /// Search opened over a screen slides off it.
        case searchLeaving(UUID, then: Next?)
        /// The cover has been told to go.
        case leaving(then: Next?)
    }

    /// `slide` names the slide an event may start.
    enum Event: Equatable, Sendable {
        case menuOpened(slide: UUID)
        case searchOpened(slide: UUID)
        case coverUp(slide: UUID)
        /// A finger on the screen's edge.
        case swiped
        /// A finger on the drawer itself.
        case dragged
        case letGo(open: Bool, slide: UUID)
        case searchBack(slide: UUID)
        case closed(then: Next?, slide: UUID)
        case stopped(UUID)
        case coverGone
    }

    enum Effect: Equatable, Sendable {
        case slide(open: Bool, UUID)
        /// Stop where it's drawn now and follow the finger.
        case follow
        case slideSearch(UUID)
        /// Search went back to the drawer, and VoiceOver to its Search button.
        case returnFromSearch
        case putKeyboardAway
        case go(Next)
    }

    private(set) var state: State = .closed

    var coverIsUp: Bool {
        switch state {
        case .closed, .leaving: false
        case .rising, .tracking, .opening, .open, .closing, .searching, .searchLeaving: true
        }
    }

    /// Up, and not on its way out.
    var isOpen: Bool {
        switch state {
        case .rising, .tracking, .opening, .open, .searching: true
        case .closed, .closing, .searchLeaving, .leaving: false
        }
    }

    var showsSearch: Bool {
        if case .searching = state { return true }
        return false
    }

    /// Nothing of the drawer's own shows, only the screen and the page sliding over it.
    var isSearchAlone: Bool {
        switch state {
        case .rising(search: true), .searching(over: .screen, _), .searchLeaving: true
        case .closed, .rising(search: false), .tracking, .opening, .open, .closing, .searching(over: .drawer, _),
             .leaving: false
        }
    }

    /// Once Search covers the drawer it isn't built at all: its list is UIKit's,
    /// and neither hiding nor fading it keeps its rows out of VoiceOver and the
    /// accessibility audit. It comes back before Search leaves it.
    var buildsDrawer: Bool {
        switch state {
        case .rising(search: true), .searching(over: .screen, _), .searching(over: .drawer, arriving: nil),
             .searchLeaving: false
        case .closed, .rising(search: false), .tracking, .opening, .open, .closing,
             .searching(over: .drawer, .some), .leaving: true
        }
    }

    /// By event, then by state: every pair in one switch is more than the
    /// compiler will check.
    mutating func handle(_ event: Event) -> [Effect] {
        switch event {
        case .menuOpened(let slide):
            switch state {
            case .closed, .leaving:
                state = .rising(search: false)
                return [.putKeyboardAway]
            case .closing:
                state = .opening(slide)
                return [.putKeyboardAway, .slide(open: true, slide)]
            case .rising, .opening, .open: return []
            case .tracking, .searching, .searchLeaving: return refuse(event)
            }

        case .searchOpened(let slide):
            switch state {
            case .closed, .leaving:
                state = .rising(search: true)
                return [.putKeyboardAway]
            case .open, .opening:
                state = .searching(over: .drawer, arriving: slide)
                return [.slideSearch(slide)]
            case .searching: return []
            case .rising, .tracking, .closing, .searchLeaving: return refuse(event)
            }

        case .coverUp(let slide):
            switch state {
            case .rising(search: false):
                state = .opening(slide)
                return [.slide(open: true, slide)]
            case .rising(search: true):
                state = .searching(over: .screen, arriving: slide)
                return [.slideSearch(slide)]
            // A finger already brought it, or a close sent it, before it was up.
            case .tracking, .opening, .open, .closing, .leaving, .closed: return []
            case .searching, .searchLeaving: return refuse(event)
            }

        case .swiped:
            switch state {
            case .closed, .leaving:
                state = .tracking
                return [.follow]
            case .rising, .tracking, .opening, .open, .closing, .searching, .searchLeaving: return refuse(event)
            }

        case .dragged:
            switch state {
            // What was to follow a close goes with it: the person took the
            // drawer back.
            case .open, .opening, .closing:
                state = .tracking
                return [.follow]
            case .tracking, .leaving, .closed: return []
            case .rising, .searching, .searchLeaving: return refuse(event)
            }

        case .letGo(let open, let slide):
            switch state {
            case .tracking:
                state = open ? .opening(slide) : .closing(slide, then: .menuButton)
                return (open ? [.putKeyboardAway] : []) + [.slide(open: open, slide)]
            // Put away under the finger still on it.
            case .opening, .closing, .leaving, .closed: return []
            case .rising, .open, .searching, .searchLeaving: return refuse(event)
            }

        case .searchBack(let slide):
            switch state {
            case .searching(over: .drawer, _):
                state = .open
                return [.putKeyboardAway, .returnFromSearch]
            case .searching(over: .screen, _):
                state = .searchLeaving(slide, then: .searchButton)
                return [.putKeyboardAway, .slideSearch(slide)]
            case .closing, .searchLeaving: return []
            case .closed, .rising, .tracking, .opening, .open, .leaving: return refuse(event)
            }

        case .closed(let next, let slide):
            switch state {
            case .tracking, .opening, .open:
                state = .closing(slide, then: next)
                return [.slide(open: false, slide)]
            case .searching(over: .drawer, _):
                state = .closing(slide, then: next)
                return [.putKeyboardAway, .slide(open: false, slide)]
            case .searching(over: .screen, _):
                state = .searchLeaving(slide, then: next)
                return [.putKeyboardAway, .slideSearch(slide)]
            case .rising: state = .leaving(then: next)
            // On its way already; the newest choice is what follows.
            case .closing(let slide, _): state = .closing(slide, then: next)
            case .searchLeaving(let slide, _): state = .searchLeaving(slide, then: next)
            // Whatever opens a screen says to close the drawer, up or not.
            case .closed, .leaving: break
            }
            return []

        case .stopped(let slide):
            switch state {
            case .opening(let current): if slide == current { state = .open }
            case .searching(let under, arriving: .some(let current)):
                if slide == current { state = .searching(over: under, arriving: nil) }
            case .closing(let current, let next), .searchLeaving(let current, let next):
                if slide == current { state = .leaving(then: next) }
            // Something newer took the drawer first.
            case .closed, .rising, .tracking, .open, .searching(_, arriving: nil), .leaving: break
            }
            return []

        case .coverGone:
            switch state {
            case .leaving(let next):
                state = .closed
                return next.map { [.go($0)] } ?? []
            // The system took the cover down by itself.
            case .opening, .open, .closing, .searching, .searchLeaving: state = .closed
            // The cover before this one.
            case .rising, .tracking, .closed: break
            }
            return []
        }
    }

    private func refuse(_ event: Event) -> [Effect] {
        AidenMachineTrace.refused(event, in: state, by: Self.self)
        return []
    }
}
