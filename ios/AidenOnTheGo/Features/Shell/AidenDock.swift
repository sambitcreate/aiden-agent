import SwiftUI
import UIKit

/// Which tab chrome the shell draws. On a stack (an iPhone in either
/// orientation, a closed iPhone Duo, a narrow iPad window) the system tab bar
/// is hidden and Aiden draws its own dock; beside the list (an iPad, an open
/// iPhone Duo) the system's sidebar-adaptable tab view stays as it is.
enum AidenTabChrome: Equatable {
    case dock, system

    static func resolve(besideList: Bool) -> Self {
        besideList ? .system : .dock
    }

    /// Whether the lists sit beside their detail: at regular width, except
    /// on an iPhone held sideways. A Plus or Pro Max in landscape is regular
    /// wide but compact tall; it keeps the stack and the dock it had upright,
    /// as every smaller iPhone does, instead of swapping layouts as it turns.
    /// An iPad and an open iPhone Duo are regular both ways.
    static func besideList(horizontal: UserInterfaceSizeClass?, vertical: UserInterfaceSizeClass?) -> Bool {
        horizontal == .regular && vertical != .compact
    }

    /// Whether the keyboard takes the shell's bottom edge, so the dock steps
    /// aside: a keyboard docked along the bottom of the screen (as wide as the
    /// screen and taller than a hardware keyboard's shortcut bar) that covers
    /// the bottom of the shell's window. A floating or undocked keyboard (which
    /// can sit against any edge, the bottom too, and can be as wide as a Slide
    /// Over window), the shortcut bar alone, a keyboard off screen, or one
    /// below a Stage Manager window that ends above it leave the dock where it
    /// is. Every frame is in the screen's coordinate space, as the keyboard
    /// notifications give theirs; `window` is the shell window's frame there.
    static func keyboardTakesBottomEdge(keyboard: CGRect, screen: CGRect, window: CGRect) -> Bool {
        let visible = keyboard.intersection(screen)
        guard !visible.isNull,
              visible.maxY >= screen.maxY - 1,
              visible.width >= screen.width - 1,
              visible.height >= minimumKeyboardHeight else { return false }
        let overWindow = visible.intersection(window)
        return !overWindow.isNull && overWindow.height > 0 && overWindow.maxY >= window.maxY - 1
    }

    /// Taller than a shortcut or predictive bar, shorter than any on-screen keyboard.
    static let minimumKeyboardHeight: CGFloat = 120

    /// Whether the dock is on screen now. It gives the bottom edge to a
    /// conversation's composer, as the system bar did, and to the keyboard.
    static func showsDock(besideList: Bool, showsConversation: Bool, keyboardIsUp: Bool) -> Bool {
        resolve(besideList: besideList) == .dock && !showsConversation && !keyboardIsUp
    }
}

/// Which bottom chrome pieces belong on screen for the current compact shell state.
struct AidenBottomChromePlan: Equatable {
    let showsTabBar: Bool
    let showsHomeComposer: Bool
    let showsRunningAccessory: Bool

    static func resolve(
        besideList: Bool,
        tab: AidenAppTab,
        showsConversation: Bool,
        isAtRoot: Bool,
        keyboardIsUp: Bool,
        hasNoComputers: Bool,
        runningHome: AidenRunningHome,
        isComposerExpanded: Bool,
        suppressesTabBar: Bool = false
    ) -> Self {
        let isDock = AidenTabChrome.resolve(besideList: besideList) == .dock
        let showsHomeComposer = isDock && isAtRoot && tab == .chats && !hasNoComputers
        return Self(
            showsTabBar: AidenTabChrome.showsDock(
                besideList: besideList,
                showsConversation: showsConversation,
                keyboardIsUp: keyboardIsUp || suppressesTabBar
            ),
            showsHomeComposer: showsHomeComposer,
            showsRunningAccessory: isDock
                && runningHome == .accessory
                && !showsConversation
                && !keyboardIsUp
                && !(showsHomeComposer && isComposerExpanded)
        )
    }
}

/// Non-observed reference box shared across the shell's docks so a scrub commit
/// from the departing stack suppresses a duplicate flight animation and duplicate
/// selection haptic on the arriving stack's dock.
@MainActor
final class AidenDockScrubCoordinator {
    private var lastCommit: (tab: AidenAppTab, at: ContinuousClock.Instant)?

    func recordCommit(of tab: AidenAppTab, at now: ContinuousClock.Instant = .now) {
        lastCommit = (tab.barTab, now)
    }

    func isRecentCommit(for tab: AidenAppTab, now: ContinuousClock.Instant = .now) -> Bool {
        guard let lastCommit, lastCommit.tab == tab.barTab else { return false }
        return now - lastCommit.at < .milliseconds(500)
    }
}

/// Pure geometry, suppression, and loupe-state helpers for horizontal scrubbing across the dock.
enum AidenDockScrubbing {
    /// Tap suppression window after a scrub ends, preventing a trailing Button
    /// tap on the same lift from double-firing selection or opening recents.
    static let postScrubTapSuppression: Duration = .milliseconds(300)

    /// Resolves the tab whose slot centre is nearest to `x`.
    static func tab(atX x: CGFloat, frames: [AidenAppTab: CGRect]) -> AidenAppTab? {
        frames.min { abs($0.value.midX - x) < abs($1.value.midX - x) }?.key
    }

    /// Keeps `x` exact within `minX...maxX` and applies rubber-band damping beyond either end.
    static func clampedCenterX(
        _ x: CGFloat,
        minX: CGFloat,
        maxX: CGFloat,
        rubberBandFactor: CGFloat = 0.25
    ) -> CGFloat {
        let lower = min(minX, maxX)
        let upper = max(minX, maxX)
        if x < lower {
            return lower - (lower - x) * rubberBandFactor
        }
        if x > upper {
            return upper + (x - upper) * rubberBandFactor
        }
        return x
    }

    /// Computes the loupe capsule width from rest width, lift, and horizontal velocity.
    static func lensWidth(
        baseWidth: CGFloat,
        velocityX: CGFloat,
        lift: CGFloat,
        reduceMotion: Bool
    ) -> CGFloat {
        guard !reduceMotion else { return baseWidth }
        return baseWidth + lift * 6 + min(18, abs(velocityX) * 0.018)
    }

    /// Returns `true` when a Button tap arrives inside the post-scrub suppression window.
    static func shouldSuppressTap(now: ContinuousClock.Instant, lastScrubEndedAt: ContinuousClock.Instant?) -> Bool {
        guard let lastScrubEndedAt else { return false }
        return now - lastScrubEndedAt < postScrubTapSuppression
    }
}

/// Pure loupe lifecycle state shared by `AidenDock` and unit tests.
struct AidenDockLoupeState: Equatable {
    enum DragLock: Equatable {
        case undecided
        case horizontal
        case vertical
    }

    enum SelectionOutcome: Equatable {
        case snap
        case animateFlight
    }

    /// Nil at rest so the pill derives its X directly from measured slot frames.
    var centerX: CGFloat? = nil
    var lift: CGFloat = 0
    var velocityX: CGFloat = 0
    var dragLock: DragLock = .undecided
    var hoveredTab: AidenAppTab? = nil
    var lastScrubEndedAt: ContinuousClock.Instant? = nil

    var isActive: Bool {
        lift > 0.01 || dragLock == .horizontal || centerX != nil
    }

    mutating func handleSelectionChange(
        targetX: CGFloat?,
        isShowing: Bool,
        isDeparting: Bool = false,
        wasScrubCommitted: Bool,
        reduceMotion: Bool
    ) -> SelectionOutcome {
        if (!isShowing && !isDeparting) || wasScrubCommitted || reduceMotion || targetX == nil {
            resetToRest()
            return .snap
        }
        lift = 1
        centerX = targetX
        return .animateFlight
    }

    mutating func finishSettle() {
        lift = 0
        velocityX = 0
        centerX = nil
    }

    mutating func resetToRest() {
        lift = 0
        velocityX = 0
        centerX = nil
        dragLock = .undecided
        hoveredTab = nil
    }
}

/// Even-odd inverse capsule mask for bisecting outline and filled icons during
/// loupe flight/scrubbing without an offscreen `destinationOut` compositing group.
private struct AidenDockLensCutout: Shape {
    var centerX: CGFloat
    var midY: CGFloat
    var width: CGFloat
    var height: CGFloat

    var animatableData: AnimatablePair<CGFloat, AnimatablePair<CGFloat, CGFloat>> {
        get { AnimatablePair(centerX, AnimatablePair(width, height)) }
        set {
            centerX = newValue.first
            width = newValue.second.first
            height = newValue.second.second
        }
    }

    func path(in rect: CGRect) -> Path {
        var path = Path(rect)
        let lensRect = CGRect(
            x: centerX - width * 0.5,
            y: midY - height * 0.5,
            width: width,
            height: height
        )
        path.addRoundedRect(
            in: lensRect,
            cornerSize: CGSize(width: height * 0.5, height: height * 0.5)
        )
        return path
    }
}

extension AidenAppTab {
    /// The tab's name, as the system tab bar and the dock show it.
    var title: String {
        switch self {
        case .chats: String(localized: "Chats")
        case .bots: String(localized: "Bots")
        case .workspaces: String(localized: "Workspaces")
        case .inbox: String(localized: "Inbox")
        }
    }

    /// The dock's outline icon, shown outside the active loupe.
    var dockSymbol: String {
        switch self {
        case .chats: "bubble"
        case .bots: AidenChromeSymbols.bots
        case .workspaces: AidenChromeSymbols.workspaces
        case .inbox: AidenChromeSymbols.inbox
        }
    }

    /// The dock's filled icon, illuminated inside the loupe over the chosen or hovered tab.
    var selectedDockSymbol: String {
        switch self {
        case .chats: "bubble.fill"
        case .bots: AidenChromeSymbols.botsFill
        case .workspaces: AidenChromeSymbols.workspacesFill
        case .inbox: AidenChromeSymbols.inboxFill
        }
    }

    var usesCustomDockSymbol: Bool {
        switch self {
        case .chats: false
        case .bots, .workspaces, .inbox: true
        }
    }

    /// What VoiceOver adds to the Chats tab's name and its Inbox filter's: how
    /// many chats wait on the person, since the dot or count that shows it
    /// says nothing. Nil with none waiting, and for Bots and Workspaces.
    func accessibilityCount(needsYou count: Int) -> String? {
        guard barTab == .chats, count > 0 else { return nil }
        return count == 1
            ? String(localized: "1 chat needs you")
            : String(localized: "\(count) chats need you")
    }
}

/// The compact-width borderless tab dock: three centered icon-only tabs with a
/// calm neutral resting pill and a Clear Liquid Glass loupe that lifts during
/// tap transitions and horizontal scrubbing, plus a dot on Chats while chats
/// wait in its Inbox.
///
/// VoiceOver reads it as a tab bar with exactly three buttons: each tab says
/// its name, whether it's chosen and, for Chats, how many chats need the person.
///
/// It takes plain values and compares equal on them, so a shell that redraws
/// for something else leaves it alone (`.equatable()`). Closures and the scrub
/// coordinator are not compared.
struct AidenDock: View, Equatable {
    let selection: AidenAppTab
    let needsYouCount: Int
    /// What a tap on the chosen tab does, as VoiceOver's hint for it.
    var chosenTabHint: String? = nil
    /// Shared across the shell's tab docks so scrub commits suppress duplicate
    /// flight animation on the arriving dock.
    var scrubCoordinator: AidenDockScrubCoordinator? = nil
    /// Fired when horizontal scrubbing crosses into a different tab slot.
    var onScrubHoverChanged: (() -> Void)? = nil
    let onSelect: (AidenAppTab) -> Void

    @Environment(\.aidenPalette) private var palette
    @Environment(\.aidenReduceMotion) private var reduceMotion
    @Environment(\.accessibilityReduceTransparency) private var reduceTransparency
    @Environment(\.aidenTabPresence) private var tabPresence
    @ScaledMetric(relativeTo: .subheadline) private var scaledIconSize: CGFloat = 20

    @State private var slotFrames: [AidenAppTab: CGRect] = [:]
    @State private var loupe = AidenDockLoupeState()
    @State private var settleTask: Task<Void, Never>? = nil

    private static let trackCoordinateSpace = "aiden.dock.track"
    private static let targetSlotWidth: CGFloat = 86
    private static let targetTrackWidth: CGFloat = targetSlotWidth * CGFloat(AidenAppTab.barTabs.count)
    private static let restingPillWidth: CGFloat = 66
    private static let restingPillHeight: CGFloat = 41
    private static let settleDelay: Duration = .milliseconds(180)

    nonisolated static func == (lhs: Self, rhs: Self) -> Bool {
        lhs.selection == rhs.selection
            && lhs.needsYouCount == rhs.needsYouCount
            && lhs.chosenTabHint == rhs.chosenTabHint
    }

    /// The metric reads the text size above the dock, which the dock's own
    /// clamp doesn't reach, so it stops where the clamp does (xxxLarge).
    private var iconSize: CGFloat { min(scaledIconSize, 27) }

    /// The loupe's flight and snap spring: quick and settled without overshoot.
    static let selectionSpring = Animation.spring(response: 0.24, dampingFraction: 0.86)

    private var basePillWidth: CGFloat {
        let slotWidth = slotFrames.values.first?.width ?? Self.targetSlotWidth
        return min(Self.restingPillWidth, slotWidth)
    }

    private var currentLensWidth: CGFloat {
        AidenDockScrubbing.lensWidth(
            baseWidth: basePillWidth,
            velocityX: loupe.velocityX,
            lift: loupe.lift,
            reduceMotion: reduceMotion
        )
    }

    private var currentLensHeight: CGFloat {
        Self.restingPillHeight + (reduceMotion ? 0 : loupe.lift * 5)
    }

    private var trackMidY: CGFloat {
        slotFrames[selection.barTab]?.midY ?? (AidenSettingsTokens.minimumHitSize * 0.5)
    }

    private var currentCenterX: CGFloat? {
        loupe.centerX ?? slotFrames[selection.barTab]?.midX
    }

    private var showsDynamicLoupeMask: Bool {
        loupe.isActive && slotFrames.count == AidenAppTab.barTabs.count
    }

    var body: some View {
        track
            .frame(maxWidth: Self.targetTrackWidth)
            .frame(maxWidth: .infinity)
            .padding(.horizontal, AidenSpacing.s)
            .padding(.vertical, AidenSpacing.xs)
            // A bar keeps its height; held presses show the large version.
            .dynamicTypeSize(...DynamicTypeSize.xxxLarge)
            .background {
                if reduceTransparency {
                    palette.canvas
                        .overlay(alignment: .top) {
                            Rectangle()
                                .fill(AidenSettingsTokens.separator(palette))
                                .frame(height: 0.5)
                        }
                        .ignoresSafeArea(edges: .bottom)
                }
            }
            .accessibilityRepresentation {
                HStack(spacing: 0) {
                    ForEach(AidenAppTab.barTabs, id: \.self) { tab in
                        let isSelected = tab == selection.barTab
                        Button {
                            onSelect(tab)
                        } label: {
                            Text(accessibilityName(of: tab))
                                .frame(maxWidth: .infinity, minHeight: AidenSettingsTokens.minimumHitSize)
                        }
                        .accessibilityLabel(Text(accessibilityName(of: tab)))
                        .accessibilityAddTraits(isSelected ? .isSelected : [])
                        .accessibilityHint(Text(isSelected ? chosenTabHint ?? "" : ""))
                        .accessibilityInputLabels([Text(tab.title)])
                        .accessibilityShowsLargeContentViewer {
                            if tab.usesCustomDockSymbol {
                                Label(tab.title, image: tab.dockSymbol)
                            } else {
                                Label(tab.title, systemImage: tab.dockSymbol)
                            }
                        }
                        .accessibilityIdentifier("aiden.dock.\(tab.rawValue)")
                    }
                }
                .accessibilityElement(children: .contain)
                .accessibilityAddTraits(.isTabBar)
                .accessibilityIdentifier("aiden.dock")
            }
            .onChange(of: selection.barTab) { oldBarTab, newBarTab in
                handleSelectionChange(from: oldBarTab, to: newBarTab)
            }
            .onAppear {
                if settleTask == nil, loupe.lift != 0 {
                    resetLoupeImmediately()
                }
            }
            .onDisappear {
                settleTask?.cancel()
                settleTask = nil
                resetLoupeImmediately()
            }
    }

    private var track: some View {
        HStack(spacing: 0) {
            ForEach(AidenAppTab.barTabs, id: \.self) { tab in
                tabButton(tab)
            }
        }
        .gesture(AidenDockHorizontalPanGesture(
            onChanged: handlePanChanged,
            onEnded: handlePanEnded,
            onCancelled: cancelScrub
        ))
        .background {
            // Resting calm pill + continuously interpolated lifted loupe behind
            // the buttons. Every fill, rim, and shadow scales smoothly with
            // `loupe.lift` (zero discrete glass-effect threshold pop or
            // optical refraction smear across tab crossfades), and plain shapes
            // carry no accessibility elements under `.isTabBar`.
            if let centerX = currentCenterX {
                let lift = reduceTransparency ? 0 : loupe.lift
                ZStack {
                    Capsule()
                        .fill(AidenListRowBackground.selectedFill(palette))
                        .frame(width: currentLensWidth, height: currentLensHeight)
                        .opacity(1 - lift * 0.45)

                    if !reduceTransparency {
                        Capsule()
                            .fill(palette.raised.opacity(0.68 * lift))
                            .overlay {
                                Capsule()
                                    .strokeBorder(palette.foreground.opacity(0.08 * lift), lineWidth: 0.75)
                            }
                            .frame(width: currentLensWidth, height: currentLensHeight)
                            .shadow(color: palette.foreground.opacity(0.09 * lift), radius: 8, y: 3)
                    }
                }
                .position(x: centerX, y: trackMidY)
                .environment(\.layoutDirection, .leftToRight)
                .allowsHitTesting(false)
            }
        }
        .coordinateSpace(name: Self.trackCoordinateSpace)
    }

    private func tabButton(_ tab: AidenAppTab) -> some View {
        let isSelected = tab == selection.barTab
        return Button {
            handleTap(tab)
        } label: {
            tabButtonLabel(tab, isSelected: isSelected)
        }
        .buttonStyle(AidenDockItemButtonStyle())
        .onGeometryChange(for: CGRect.self) { proxy in
            proxy.frame(in: .named(Self.trackCoordinateSpace))
        } action: { rect in
            guard rect.width > 0 else { return }
            slotFrames[tab] = rect
        }
        // In a tab bar the tab's value is whether it's chosen, so the Chats
        // tab's count rides in its name ("Chats, 3 chats need you"); Voice Control
        // still answers to the bare name.
        .accessibilityLabel(Text(accessibilityName(of: tab)))
        .accessibilityAddTraits(isSelected ? .isSelected : [])
        .accessibilityHint(Text(isSelected ? chosenTabHint ?? "" : ""))
        .accessibilityInputLabels([Text(tab.title)])
        .accessibilityShowsLargeContentViewer {
            if tab.usesCustomDockSymbol {
                Label(tab.title, image: tab.dockSymbol)
            } else {
                Label(tab.title, systemImage: tab.dockSymbol)
            }
        }
        .accessibilityIdentifier("aiden.dock.\(tab.rawValue)")
    }

    /// Both icon states live inside the Button's own label so SwiftUI collapses
    /// them into one accessible tab button and press feedback covers active and
    /// inactive tabs alike. At rest, renders a single unmasked glyph with zero
    /// offscreen passes; during loupe flight/scrubbing, bisects outline vs filled
    /// cleanly with an even-odd path mask.
    @ViewBuilder
    private func tabButtonLabel(_ tab: AidenAppTab, isSelected: Bool) -> some View {
        ZStack {
            if showsDynamicLoupeMask, let centerX = currentCenterX, let slot = slotFrames[tab] {
                let localX = centerX - slot.minX
                let localY = slot.height * 0.5
                let width = currentLensWidth
                let height = currentLensHeight

                ZStack {
                    tabGlyph(tab, filled: false)
                        .foregroundStyle(palette.secondary)
                        .frame(maxWidth: .infinity, minHeight: AidenSettingsTokens.minimumHitSize)
                        .mask {
                            AidenDockLensCutout(centerX: localX, midY: localY, width: width, height: height)
                                .fill(style: FillStyle(eoFill: true))
                        }

                    tabGlyph(tab, filled: true)
                        .foregroundStyle(palette.foreground)
                        .scaleEffect(reduceMotion ? 1 : (1 + 0.08 * loupe.lift))
                        .frame(maxWidth: .infinity, minHeight: AidenSettingsTokens.minimumHitSize)
                        .mask {
                            Capsule()
                                .frame(width: width, height: height)
                                .position(x: localX, y: localY)
                        }
                }
                .environment(\.layoutDirection, .leftToRight)
            } else {
                tabGlyph(tab, filled: isSelected)
                    .foregroundStyle(isSelected ? palette.foreground : palette.secondary)
                    .frame(maxWidth: .infinity, minHeight: AidenSettingsTokens.minimumHitSize)
            }
        }
        .overlay {
            if tab == .chats, needsYouCount > 0 {
                // Kept outside the glyph scale so the unread dot never shows a double edge.
                Color.clear
                    .frame(width: iconSize + 2, height: iconSize + 2)
                    .overlay(alignment: .topTrailing) {
                        Circle()
                            .fill(palette.danger)
                            .frame(width: 8, height: 8)
                            .offset(x: 3, y: -2)
                    }
                    .allowsHitTesting(false)
            }
        }
        .contentShape(Rectangle())
    }

    private func tabGlyph(_ tab: AidenAppTab, filled: Bool) -> some View {
        let symbol = filled ? tab.selectedDockSymbol : tab.dockSymbol
        return (tab.usesCustomDockSymbol ? Image(decorative: symbol) : Image(systemName: symbol))
            .font(.system(size: iconSize, weight: .medium))
            .frame(width: iconSize + 2, height: iconSize + 2)
            .accessibilityHidden(true)
    }

    private func handleTap(_ tab: AidenAppTab) {
        if AidenDockScrubbing.shouldSuppressTap(now: .now, lastScrubEndedAt: loupe.lastScrubEndedAt) {
            return
        }
        onSelect(tab)
    }

    private func handleSelectionChange(from oldBarTab: AidenAppTab, to newBarTab: AidenAppTab) {
        settleTask?.cancel()
        settleTask = nil

        let targetX = slotFrames[newBarTab]?.midX
        let wasScrubCommitted = scrubCoordinator?.isRecentCommit(for: newBarTab) == true
        let isDeparting = tabPresence.tab?.barTab == oldBarTab

        if (!tabPresence.isShowing && !isDeparting) || wasScrubCommitted || reduceMotion || targetX == nil {
            _ = loupe.handleSelectionChange(
                targetX: targetX,
                isShowing: tabPresence.isShowing,
                isDeparting: isDeparting,
                wasScrubCommitted: wasScrubCommitted,
                reduceMotion: reduceMotion
            )
            return
        }

        // Anchor the start position to the departing slot before animating so
        // both the departing and arriving docks interpolate in lockstep across
        // `AidenTabDeck`'s crossfade without double-pill ghosting.
        if loupe.centerX == nil {
            loupe.centerX = slotFrames[oldBarTab]?.midX
        }

        let outcome = withAnimation(Self.selectionSpring) {
            loupe.handleSelectionChange(
                targetX: targetX,
                isShowing: tabPresence.isShowing,
                isDeparting: isDeparting,
                wasScrubCommitted: wasScrubCommitted,
                reduceMotion: reduceMotion
            )
        }
        guard outcome == .animateFlight else { return }

        settleTask = Task { @MainActor in
            try? await Task.sleep(for: Self.settleDelay)
            guard !Task.isCancelled, loupe.dragLock != .horizontal else { return }
            withAnimation(Self.selectionSpring) {
                loupe.finishSettle()
            }
            settleTask = nil
        }
    }

    private func handlePanChanged(locationX: CGFloat, velocityX: CGFloat) {
        if loupe.dragLock != .horizontal {
            loupe.dragLock = .horizontal
            loupe.lastScrubEndedAt = nil
            settleTask?.cancel()
            settleTask = nil
            loupe.hoveredTab = selection.barTab
            if !reduceMotion {
                withAnimation(Self.selectionSpring) {
                    loupe.lift = 1
                }
            } else {
                loupe.lift = 0
            }
        }

        let centers = slotFrames.values.map(\.midX)
        guard let minX = centers.min(), let maxX = centers.max() else { return }

        let clampedX = AidenDockScrubbing.clampedCenterX(locationX, minX: minX, maxX: maxX)
        loupe.centerX = clampedX
        loupe.velocityX = reduceMotion ? 0 : velocityX

        if let nextHovered = AidenDockScrubbing.tab(atX: clampedX, frames: slotFrames),
           nextHovered != loupe.hoveredTab {
            loupe.hoveredTab = nextHovered
            onScrubHoverChanged?()
        }
    }

    private func handlePanEnded() {
        let wasHorizontal = loupe.dragLock == .horizontal
        let finalHovered = loupe.hoveredTab
        loupe.dragLock = .undecided
        loupe.hoveredTab = nil

        guard wasHorizontal else { return }

        loupe.lastScrubEndedAt = .now
        let targetTab = finalHovered ?? selection.barTab
        let didChangeTab = targetTab != selection.barTab

        if didChangeTab {
            scrubCoordinator?.recordCommit(of: targetTab)
        }

        let snapX = slotFrames[targetTab]?.midX
        if reduceMotion {
            loupe.resetToRest()
        } else {
            withAnimation(Self.selectionSpring) {
                loupe.centerX = didChangeTab ? snapX : nil
                loupe.lift = 0
                loupe.velocityX = 0
            }
        }

        if didChangeTab {
            onSelect(targetTab)
            Task { @MainActor in
                loupe.finishSettle()
            }
        }
    }

    private func cancelScrub() {
        let wasHorizontal = loupe.dragLock == .horizontal
        loupe.dragLock = .undecided
        loupe.hoveredTab = nil
        guard wasHorizontal else { return }

        loupe.lastScrubEndedAt = .now
        if reduceMotion {
            loupe.resetToRest()
        } else {
            withAnimation(Self.selectionSpring) {
                loupe.finishSettle()
            }
        }
    }

    private func resetLoupeImmediately() {
        var transaction = Transaction()
        transaction.disablesAnimations = true
        withTransaction(transaction) {
            loupe.resetToRest()
        }
    }
}

extension AidenDock {
    func accessibilityName(of tab: AidenAppTab) -> String {
        guard let count = tab.accessibilityCount(needsYou: needsYouCount) else { return tab.title }
        return "\(tab.title), \(count)"
    }
}

/// Horizontal pan recognizer for scrubbing across dock slots. Using UIKit's
/// `UIPanGestureRecognizer` via `UIGestureRecognizerRepresentable` keeps
/// horizontal scrubbing completely clear of vertical scrolls, button taps, and
/// SwiftUI's gesture-synthesized accessibility buttons.
private struct AidenDockHorizontalPanGesture: UIGestureRecognizerRepresentable {
    let onChanged: (CGFloat, CGFloat) -> Void
    let onEnded: () -> Void
    let onCancelled: () -> Void

    final class Coordinator: NSObject, UIGestureRecognizerDelegate {
        func gestureRecognizerShouldBegin(_ gestureRecognizer: UIGestureRecognizer) -> Bool {
            guard let pan = gestureRecognizer as? UIPanGestureRecognizer else { return false }
            let velocity = pan.velocity(in: pan.view)
            return abs(velocity.x) > abs(velocity.y)
        }

        func gestureRecognizer(
            _ gestureRecognizer: UIGestureRecognizer,
            shouldRecognizeSimultaneouslyWith otherGestureRecognizer: UIGestureRecognizer
        ) -> Bool {
            false
        }
    }

    func makeCoordinator(converter: CoordinateSpaceConverter) -> Coordinator {
        Coordinator()
    }

    func makeUIGestureRecognizer(context: Context) -> UIPanGestureRecognizer {
        let recognizer = UIPanGestureRecognizer()
        recognizer.maximumNumberOfTouches = 1
        recognizer.cancelsTouchesInView = true
        recognizer.delegate = context.coordinator
        return recognizer
    }

    func handleUIGestureRecognizerAction(_ recognizer: UIPanGestureRecognizer, context: Context) {
        switch recognizer.state {
        case .began, .changed:
            let location = context.converter.location(in: .named("aiden.dock.track"))
            let velocityX = recognizer.velocity(in: recognizer.view).x
            onChanged(location.x, velocityX)
        case .ended:
            onEnded()
        case .cancelled, .failed:
            onCancelled()
        default:
            break
        }
    }
}

/// A dock tab's press: it dims and settles a little, as a system tab does.
private struct AidenDockItemButtonStyle: ButtonStyle {
    @Environment(\.aidenReduceMotion) private var reduceMotion

    func makeBody(configuration: Configuration) -> some View {
        configuration.label
            .opacity(configuration.isPressed ? 0.6 : 1)
            .scaleEffect(configuration.isPressed && !reduceMotion ? 0.94 : 1)
            .animation(reduceMotion ? nil : .snappy(duration: 0.2), value: configuration.isPressed)
    }
}

/// The round glass buttons of Home's own header: 44 points, the icon in the
/// foreground colour, on the chrome glass the rest of the bars use.
struct AidenChromeIconButtonStyle: ButtonStyle {
    @Environment(\.aidenPalette) private var palette
    @Environment(\.aidenReduceMotion) private var reduceMotion
    @Environment(\.isEnabled) private var isEnabled
    @ScaledMetric(relativeTo: .body) private var scaledIconSize: CGFloat = 17

    /// Fits the 44-point circle at any text size; a held press shows it large.
    private var iconSize: CGFloat { min(scaledIconSize, 24) }

    func makeBody(configuration: Configuration) -> some View {
        configuration.label
            .labelStyle(.iconOnly)
            .font(.system(size: iconSize, weight: .medium))
            .foregroundStyle(palette.foreground)
            .opacity(isEnabled ? 1 : 0.4)
            .frame(width: AidenSettingsTokens.minimumHitSize, height: AidenSettingsTokens.minimumHitSize)
            .contentShape(Circle())
            .aidenChromeGlass(isInteractive: true, in: Circle())
            .scaleEffect(configuration.isPressed && !reduceMotion ? 0.94 : 1)
            .animation(reduceMotion ? nil : .snappy(duration: 0.2), value: configuration.isPressed)
    }
}

/// The Chats tab's All / Inbox filter: a glass capsule at the top of both
/// lists, the chosen side in the dock's neutral pill. Inbox carries the same
/// dot as the dock while chats wait on the person.
///
/// VoiceOver reads each side as a tab, chosen or not, with the Inbox's count
/// in its name, as the dock reads Chats.
struct AidenChatsFilterPicker: View {
    let selection: AidenAppTab
    let needsYouCount: Int
    let onSelect: (AidenAppTab) -> Void

    @Environment(\.aidenPalette) private var palette

    var body: some View {
        HStack(spacing: 0) {
            segment(.chats, title: String(localized: "All"))
            segment(.inbox, title: AidenAppTab.inbox.title)
        }
        .padding(2)
        .aidenChromeGlass(isInteractive: true, in: Capsule())
        .accessibilityElement(children: .contain)
        .accessibilityAddTraits(.isTabBar)
        .accessibilityIdentifier("aiden.chatsFilter")
    }

    private func segment(_ filter: AidenAppTab, title: String) -> some View {
        let isSelected = filter == selection
        return Button {
            onSelect(filter)
        } label: {
            HStack(spacing: 6) {
                Text(title)
                    .font(.subheadline.weight(.semibold))
                    .lineLimit(1)
                    .fixedSize()
                if filter == .inbox, needsYouCount > 0 {
                    Circle()
                        .fill(palette.danger)
                        .frame(width: 7, height: 7)
                        .accessibilityHidden(true)
                }
            }
            .foregroundStyle(isSelected ? palette.foreground : palette.secondary)
            .padding(.horizontal, AidenSpacing.l)
            .frame(minHeight: AidenSettingsTokens.minimumHitSize - 4)
            .background {
                if isSelected {
                    Capsule().fill(AidenListRowBackground.selectedFill(palette))
                }
            }
            .contentShape(Capsule())
        }
        .buttonStyle(AidenDockItemButtonStyle())
        .accessibilityLabel(Text(accessibilityName(of: filter, title: title)))
        .accessibilityAddTraits(isSelected ? .isSelected : [])
        .accessibilityInputLabels([Text(title)])
        .accessibilityIdentifier("aiden.chatsFilter.\(filter.rawValue)")
    }

    private func accessibilityName(of filter: AidenAppTab, title: String) -> String {
        guard filter == .inbox, let count = filter.accessibilityCount(needsYou: needsYouCount) else { return title }
        return "\(title), \(count)"
    }
}
