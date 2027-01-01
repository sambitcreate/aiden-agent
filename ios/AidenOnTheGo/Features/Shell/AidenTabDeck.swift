import SwiftUI
import UIKit

/// Which list tabs the compact layout keeps built while another one shows.
///
/// A tab at its root stays in the window, hidden, once it has been built, so
/// choosing it again only uncovers it: nothing is taken out of the window or
/// put back, which is what made a system tab view's switch stall before its
/// first frame. A hidden tab with a screen pushed over its list is let go
/// instead and built again from its path when it's chosen, so that screen
/// really leaves: a chat stops counting as on screen, and a page gives up
/// its haptics and its polling, as they do when a tab view hides them.
struct AidenTabDeckPlan: Equatable {
    var showing: AidenAppTab
    /// Every tab built so far, the one showing among them.
    var built: Set<AidenAppTab>
    /// The tabs with a screen pushed over their list.
    var pushed: Set<AidenAppTab>

    func keeps(_ tab: AidenAppTab) -> Bool {
        tab == showing || (built.contains(tab) && !pushed.contains(tab))
    }

    /// The next tab to build ahead of its first visit, in the dock's order.
    /// Nil while a screen is pushed over the showing tab (a push is no time
    /// for other work) and once every tab is built.
    var nextToWarm: AidenAppTab? {
        guard !pushed.contains(showing) else { return nil }
        return AidenAppTab.allCases.first { !built.contains($0) && !pushed.contains($0) }
    }
}

enum AidenTabDeckMotion {
    /// How long the chosen tab takes to come up over the one before it.
    static let fade: TimeInterval = 0.16
    /// Where the fade itself ends, which no eye tells from whole.
    static let faded = 0.999

    /// The chosen tab fades in over the last one, which stays whole under it
    /// until it's covered: the page never dips to the background between
    /// them. Reduce Motion cuts, as the system tab view did.
    static func animation(arriving: Bool, reduceMotion: Bool) -> Animation? {
        arriving && !reduceMotion ? .easeOut(duration: fade) : nil
    }

    /// `settled` is the last tab that finished arriving. SwiftUI can lose the
    /// end of a fade and leave its tab clear (iOS 27), so the last step to
    /// whole isn't part of the fade, and the tab before goes only with it.
    static func opacity(of tab: AidenAppTab, showing: AidenAppTab, settled: AidenAppTab) -> Double {
        if tab == settled { return 1 }
        return tab == showing ? faded : 0
    }
}

/// The deck's own memory of which tab has finished arriving. Only the layers
/// read it, so settling redraws them and not the lists.
@MainActor @Observable
private final class AidenTabDeckArrival {
    var settled: AidenAppTab

    init(_ tab: AidenAppTab) { settled = tab }
}

/// Which deck tab a view sits in. The value itself never changes for a tab,
/// so choosing another tab doesn't send a new environment through every list
/// row of the two tabs involved: only the few views that ask `isShowing`
/// redraw, because they read the selection themselves.
struct AidenTabPresence: Equatable {
    var tab: AidenAppTab?
    var navigation: AidenAppNavigation?

    /// Whether the list tab is the one showing. Always true in a system tab
    /// view, which takes a hidden tab's views off screen itself; false in a
    /// tab the compact deck keeps built but hidden, where `onAppear`,
    /// `onDisappear` and `task` don't follow the tab.
    @MainActor var isShowing: Bool {
        guard let tab, let navigation else { return true }
        return navigation.tab == tab
    }

    static func == (lhs: Self, rhs: Self) -> Bool {
        lhs.tab == rhs.tab && lhs.navigation === rhs.navigation
    }
}

extension EnvironmentValues {
    @Entry var aidenTabPresence = AidenTabPresence()
}

/// The four list tabs at compact width, in place of a system tab view whose
/// bar is hidden under Aiden's dock.
struct AidenTabDeck<Content: View>: View {
    let navigation: AidenAppNavigation
    @ViewBuilder let content: (AidenAppTab) -> Content

    @State private var built: Set<AidenAppTab> = []
    @State private var arrival: AidenTabDeckArrival
    @Environment(\.aidenReduceMotion) private var reduceMotion

    init(navigation: AidenAppNavigation, @ViewBuilder content: @escaping (AidenAppTab) -> Content) {
        self.navigation = navigation
        self.content = content
        _arrival = State(initialValue: AidenTabDeckArrival(navigation.tab))
    }

    private var plan: AidenTabDeckPlan {
        AidenTabDeckPlan(
            showing: navigation.tab,
            built: built,
            pushed: Set(AidenAppTab.allCases.filter { !navigation.path(of: $0).isEmpty })
        )
    }

    var body: some View {
        let plan = plan
        // A slot is given nothing that changes with the selection, so a
        // switch redraws the layers' opacity and the docks, not the lists.
        ZStack {
            ForEach(AidenAppTab.allCases, id: \.self) { tab in
                AidenTabDeckSlot(
                    tab: tab, isKept: plan.keeps(tab), navigation: navigation, arrival: arrival, content: content
                )
            }
        }
        .onChange(of: navigation.tab, initial: true) { old, tab in
            built.insert(tab)
            // A field in the tab that just hid would keep the keyboard up
            // over this one.
            if old != tab { AidenTabDeckKeyboard.putAway() }
        }
        .task(id: navigation.tab) {
            let tab = navigation.tab
            if !reduceMotion { try? await Task.sleep(for: .seconds(AidenTabDeckMotion.fade)) }
            guard !Task.isCancelled else { return }
            arrival.settled = tab
        }
        .task(id: plan.nextToWarm) { await warm(plan.nextToWarm) }
    }

    /// Builds one more tab ahead of its first visit, so that visit is a
    /// switch like any other and its list is already read. One at a time and
    /// only while the page is still: never under a finger or a scroll.
    private func warm(_ tab: AidenAppTab?) async {
        guard let tab else { return }
        try? await Task.sleep(for: .milliseconds(built.count <= 1 ? 900 : 350))
        while !Task.isCancelled, RunLoop.main.currentMode == .tracking {
            try? await Task.sleep(for: .milliseconds(250))
        }
        guard !Task.isCancelled else { return }
        built.insert(tab)
    }
}

private struct AidenTabDeckSlot<Content: View>: View {
    let tab: AidenAppTab
    let isKept: Bool
    let navigation: AidenAppNavigation
    let arrival: AidenTabDeckArrival
    let content: (AidenAppTab) -> Content

    var body: some View {
        if isKept {
            content(tab).modifier(AidenTabDeckLayer(tab: tab, navigation: navigation, arrival: arrival))
        }
    }
}

/// Shows or hides one tab of the deck. The selection is read here, where
/// only this layer redraws for it.
private struct AidenTabDeckLayer: ViewModifier {
    let tab: AidenAppTab
    let navigation: AidenAppNavigation
    let arrival: AidenTabDeckArrival

    @Environment(\.aidenReduceMotion) private var reduceMotion

    func body(content: Content) -> some View {
        let isShowing = navigation.tab == tab
        let opacity = AidenTabDeckMotion.opacity(of: tab, showing: navigation.tab, settled: arrival.settled)
        content
            .environment(\.aidenTabPresence, AidenTabPresence(tab: tab, navigation: navigation))
            .animation(AidenTabDeckMotion.animation(arriving: opacity == AidenTabDeckMotion.faded, reduceMotion: reduceMotion)) {
                $0.opacity(opacity)
            }
            .zIndex(isShowing ? 1 : 0)
            .allowsHitTesting(isShowing)
            .accessibilityHidden(!isShowing)
    }
}

@MainActor
private enum AidenTabDeckKeyboard {
    static func putAway() {
        UIApplication.shared.sendAction(#selector(UIResponder.resignFirstResponder), to: nil, from: nil, for: nil)
    }
}

// MARK: The hidden tabs' UIKit side

/// Goes behind the list at the root of a deck tab's stack and tells the
/// stack's navigation controller when its tab hides. SwiftUI's accessibility
/// modifiers stop at that controller's view, so the hidden stack is emptied
/// of accessibility elements here: VoiceOver and UI tests find only the
/// showing tab's bar, rows and dock. A hidden tab's lists also stop answering
/// a tap on the status bar: with more than one list answering, none scrolls
/// to its top.
struct AidenTabDeckBacking: View {
    @Environment(\.aidenTabPresence) private var presence

    var body: some View {
        Backing(isShowing: presence.isShowing)
            .frame(width: 0, height: 0)
            .accessibilityHidden(true)
    }

    private struct Backing: UIViewRepresentable {
        let isShowing: Bool

        func makeUIView(context: Context) -> BackingView { BackingView() }

        func updateUIView(_ view: BackingView, context: Context) {
            view.isShowing = isShowing
        }
    }

    final class BackingView: UIView {
        var isShowing = true {
            didSet { if isShowing != oldValue { apply() } }
        }

        override func didMoveToWindow() {
            super.didMoveToWindow()
            guard window != nil else { return }
            apply()
            // The list beside this view may not be in the stack yet.
            DispatchQueue.main.async { [weak self] in self?.apply() }
        }

        private var stackView: UIView? {
            var responder = next
            while let current = responder {
                if let stack = current as? UINavigationController { return stack.view }
                responder = current.next
            }
            return nil
        }

        private func apply() {
            guard let stackView else { return }
            stackView.accessibilityElementsHidden = !isShowing
            stackView.accessibilityElements = isShowing ? nil : []
            var views = [stackView]
            while let view = views.popLast() {
                (view as? UIScrollView)?.scrollsToTop = isShowing
                views.append(contentsOf: view.subviews)
            }
        }
    }
}

// MARK: Following the tab

extension View {
    /// `task(id:)` for a list tab's own screen: it starts again each time the
    /// tab is chosen and is cancelled when the tab hides, as it would be in a
    /// system tab view. With `warms`, it also runs once in a tab built ahead
    /// of its first visit, so the list is read before anyone looks.
    func aidenTabTask<ID: Equatable>(
        id: ID,
        warms: Bool = false,
        _ action: @escaping @MainActor () async -> Void
    ) -> some View {
        modifier(AidenTabTask(id: id, warms: warms, action: action))
    }

    /// Takes a deck tab's list and dock out of VoiceOver's reach while the
    /// tab is hidden. Said inside the stack: the same thing said outside it
    /// stops at the stack's navigation controller.
    func aidenTabDeckReach() -> some View {
        modifier(AidenTabDeckReach())
    }

    /// `onAppear` that also runs each time the view's tab is chosen again.
    func aidenOnTabShown(_ action: @escaping @MainActor () -> Void) -> some View {
        modifier(AidenTabShown(action: action))
    }
}

private struct AidenTabTask<ID: Equatable>: ViewModifier {
    struct Key: Equatable {
        let id: ID
        let isShowing: Bool
    }

    let id: ID
    let warms: Bool
    let action: @MainActor () async -> Void

    @Environment(\.aidenTabPresence) private var presence
    @State private var hasRun = false

    func body(content: Content) -> some View {
        let isShowing = presence.isShowing
        content.task(id: Key(id: id, isShowing: isShowing)) {
            guard isShowing || (warms && !hasRun) else { return }
            hasRun = true
            await action()
        }
    }
}

private struct AidenTabDeckReach: ViewModifier {
    @Environment(\.aidenTabPresence) private var presence

    func body(content: Content) -> some View {
        content.accessibilityHidden(!presence.isShowing)
    }
}

private struct AidenTabShown: ViewModifier {
    let action: @MainActor () -> Void

    @Environment(\.aidenTabPresence) private var presence

    func body(content: Content) -> some View {
        content
            .onAppear { if presence.isShowing { action() } }
            .onChange(of: presence.isShowing) { _, isShowing in
                if isShowing { action() }
            }
    }
}
