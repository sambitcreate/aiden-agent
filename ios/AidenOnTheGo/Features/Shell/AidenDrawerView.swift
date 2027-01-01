import SwiftUI

/// Pins a Bot or workspace to the drawer, or unpins it. For a row's context menu.
struct AidenDrawerPinButton: View {
    let pin: AidenDrawerPin
    var store: AidenDrawerPinsStore = .shared

    var body: some View {
        if store.isPinned(pin) {
            Button("Unpin", systemImage: "pin.slash") { store.toggle(pin) }
        } else {
            Button("Pin", systemImage: "pin") { store.toggle(pin) }
                .accessibilityHint("Shows it at the top of the menu.")
        }
    }
}

/// The drawer: top search button, five navigation rows (All chats, Needs you,
/// Scheduled, Usage, Computers), Pinned list, and floating bottom controls
/// (solid New chat / Add Computer capsule and Settings text capsule). At
/// compact width it lies under the screen, which slides aside to show it; at
/// regular width it lays over the content (`AidenDrawerOverlay`).
struct AidenDrawerView<Compose: View>: View {
    /// The shell's. The entry shows its query.
    let search: AidenSearchModel
    /// Draws a pinned Bot's avatar as the Bots list does, photo included.
    let coordinator: AidenRemoteCoordinator
    let inboxStore: AidenUnifiedInboxStore
    let pins: AidenDrawerPinsStore
    let usageUnavailable: Bool
    /// Opens a route and closes the drawer.
    let onOpen: (AidenAppRoute) -> Void
    let onShowAllChats: () -> Void
    let onShowInbox: () -> Void
    /// The Run on sheet, which the shell presents once the drawer has gone.
    let onOpenComputers: () -> Void
    let onClose: () -> Void
    let onSearch: () -> Void
    /// Counts the times Search went back to this drawer. Zero lands VoiceOver
    /// on the first navigation row; after Search it lands on the entry the
    /// person left from.
    var searchReturns = 0
    /// New chat, or Add Computer with none paired.
    @ViewBuilder let compose: () -> Compose

    @Environment(\.aidenPalette) private var palette
    @Environment(\.accessibilityReduceTransparency) private var reduceTransparency
    @Environment(\.dynamicTypeSize) private var dynamicTypeSize
    @ScaledMetric(relativeTo: .body) private var scaledRowIconSize: CGFloat = 18
    @ScaledMetric(relativeTo: .body) private var scaledNavIconSize: CGFloat = 20
    /// VoiceOver lands on the first navigation row when the drawer opens.
    @AccessibilityFocusState private var headingIsFocused: Bool
    @AccessibilityFocusState private var searchEntryIsFocused: Bool

    /// Optical row glyph size, scaling with Dynamic Type while staying balanced at AX sizes.
    private var rowIconSize: CGFloat { min(scaledRowIconSize, 26) }
    private var rowIconColumnWidth: CGFloat { max(24, rowIconSize.rounded(.up)) }
    private var navIconSize: CGFloat { min(scaledNavIconSize, 26) }
    private var navIconColumnWidth: CGFloat { max(28, navIconSize.rounded(.up)) }

    var body: some View {
        VStack(spacing: 0) {
            searchBar
            sections
                .frame(maxHeight: .infinity)
        }
        .background(palette.sidebar.ignoresSafeArea())
        .foregroundStyle(palette.foreground)
        .task(id: searchReturns) {
            // After the first frame, so VoiceOver has somewhere to move to.
            await Task.yield()
            if searchReturns > 0 {
                searchEntryIsFocused = true
            } else {
                headingIsFocused = true
            }
        }
        .accessibilityElement(children: .contain)
        .accessibilityAddTraits(.isModal)
        .accessibilityAction(.escape, onClose)
    }

    // MARK: Top search

    private var searchBar: some View {
        Button(action: onSearch) {
            HStack(spacing: AidenSpacing.s) {
                Image(systemName: "magnifyingglass")
                    .font(.system(size: min(scaledRowIconSize, 24), weight: .regular))
                    .foregroundStyle(search.hasQuery ? palette.accent : palette.secondary)
                    .accessibilityHidden(true)
                Text(search.hasQuery ? search.query : String(localized: "Search chats and Bots"))
                    .aidenType(.rowTitle)
                    .foregroundStyle(search.hasQuery ? palette.foreground : palette.secondary)
                    .multilineTextAlignment(.leading)
                    .lineLimit(dynamicTypeSize.isAccessibilitySize ? nil : 1)
                    .fixedSize(horizontal: false, vertical: true)
                Spacer(minLength: 0)
            }
            .padding(.horizontal, AidenSpacing.l)
            .padding(.vertical, dynamicTypeSize.isAccessibilitySize ? AidenSpacing.s : 0)
            .frame(maxWidth: .infinity, minHeight: AidenDrawerBarMetrics.height, alignment: .leading)
            .background(
                AidenSettingsTokens.cardFill(palette),
                in: RoundedRectangle(cornerRadius: AidenDrawerBarMetrics.height / 2, style: .continuous)
            )
            .contentShape(RoundedRectangle(cornerRadius: AidenDrawerBarMetrics.height / 2, style: .continuous))
        }
        .buttonStyle(AidenPressStyle(scale: 0.98))
        .accessibilityLabel("Search chats and Bots")
        .accessibilityValue(search.hasQuery ? search.query : "")
        .accessibilityIdentifier("aiden.drawer.search")
        .accessibilityFocused($searchEntryIsFocused)
        .padding(.horizontal, AidenSpacing.xl)
        .padding(.top, AidenSpacing.l)
        .padding(.bottom, AidenSpacing.s)
    }

    // MARK: Sections

    private var sections: some View {
        let snapshots = Array(inboxStore.snapshots.values)
        let pinned = AidenDrawerPinned.items(
            pins: pins.pins,
            snapshots: snapshots,
            hiddenMachines: inboxStore.hiddenMachines
        )
        return List {
            Section {
                navRow(
                    String(localized: "All chats"),
                    systemImage: "bubble.left.and.bubble.right",
                    action: onShowAllChats
                )
                .accessibilityFocused($headingIsFocused)

                navRow(
                    String(localized: "Needs you"),
                    accessibilityValue: AidenAppTab.chats.accessibilityCount(needsYou: inboxStore.needsYouCount)
                        ?? String(localized: "Nothing waiting"),
                    systemImage: "tray",
                    count: inboxStore.needsYouCount,
                    action: onShowInbox
                )
                .accessibilityHint("Opens the Inbox, with Done chats.")
                .accessibilityIdentifier("aiden.drawer.inbox")

                navRow(
                    String(localized: "Scheduled"),
                    accessibilityName: String(localized: "Scheduled tasks"),
                    systemImage: "calendar.badge.clock"
                ) {
                    onOpen(.scheduled)
                }

                navRow(
                    String(localized: "Usage"),
                    systemImage: "chart.bar.xaxis"
                ) {
                    onOpen(.usage)
                }
                .disabled(usageUnavailable)

                navRow(
                    String(localized: "Computers"),
                    systemImage: "desktopcomputer",
                    action: onOpenComputers
                )
            }

            if !pinned.isEmpty {
                Section {
                    ForEach(pinned) { item in
                        pinnedRow(
                            item.name,
                            systemImage: "folder",
                            detail: item.isOnline ? nil : String(localized: "offline"),
                            botAvatar: item.botAvatar.map { ($0, item.pin.id.instanceId, item.pin.id.objectId) },
                            needsYou: item.needsYou
                        ) { onOpen(item.pin.route) }
                        .contextMenu { AidenDrawerPinButton(pin: item.pin, store: pins) }
                    }
                } header: {
                    sectionHeader("Pinned", topPadding: AidenSpacing.xl)
                }
            }
        }
        .accessibilityIdentifier("aiden.drawer.list")
        .listStyle(.plain)
        .scrollContentBackground(.hidden)
        .environment(\.defaultMinListRowHeight, AidenDrawerBarMetrics.rowHeight)
        .contentMargins(.bottom, AidenDrawerBarMetrics.bottomFeatherHeight, for: .scrollContent)
        .safeAreaInset(edge: .bottom, spacing: 0) { bottomBar }
        .aidenComposerSoftScrollEdge()
    }

    private func navRow(
        _ title: String,
        accessibilityName: String? = nil,
        accessibilityValue: String = "",
        systemImage: String,
        count: Int = 0,
        action: @escaping () -> Void
    ) -> some View {
        Button(action: action) {
            HStack(spacing: AidenSpacing.m) {
                Image(systemName: systemImage)
                    .font(.system(size: navIconSize, weight: .regular))
                    .foregroundStyle(palette.secondary)
                    .frame(width: navIconColumnWidth, alignment: .center)
                    .accessibilityHidden(true)
                Text(title)
                    .aidenType(.rowTitle)
                    .foregroundStyle(palette.foreground)
                    .lineLimit(dynamicTypeSize.isAccessibilitySize ? 2 : 1)
                Spacer(minLength: 0)
                if count > 0 {
                    Text(count, format: .number)
                        .aidenType(.rowValue)
                        .monospacedDigit()
                        .foregroundStyle(palette.secondary)
                        .aidenValueTransition(Double(count))
                }
            }
            .frame(minHeight: AidenDrawerBarMetrics.rowHeight)
            .contentShape(Rectangle())
        }
        .buttonStyle(AidenPressStyle(scale: 1))
        .accessibilityLabel(accessibilityName ?? title)
        .accessibilityValue(accessibilityValue)
        .listRowBackground(Color.clear)
        .listRowSeparator(.hidden)
        .listRowInsets(EdgeInsets(top: 0, leading: AidenSpacing.xl, bottom: 0, trailing: AidenSpacing.xl))
    }

    private func sectionHeader(_ title: LocalizedStringKey, topPadding: CGFloat = AidenSpacing.m) -> some View {
        Text(title)
            .aidenType(.sectionCaption)
            .foregroundStyle(palette.secondary)
            .accessibilityAddTraits(.isHeader)
            .frame(maxWidth: .infinity, alignment: .leading)
            .padding(.horizontal, AidenSpacing.xl)
            .padding(.top, topPadding)
            .padding(.bottom, AidenSpacing.s)
            .background(palette.sidebar)
            .listRowInsets(EdgeInsets())
    }

    private func pinnedRow(
        _ title: String,
        systemImage: String,
        detail: String? = nil,
        /// A pinned Bot's avatar, its machine and its id.
        botAvatar: (avatar: AidenBotAvatarView, machine: String, botID: String)? = nil,
        needsYou: Bool = false,
        action: @escaping () -> Void
    ) -> some View {
        Button(action: action) {
            HStack(spacing: AidenSpacing.m) {
                Group {
                    if let botAvatar {
                        AidenBotCanonicalAvatarView(
                            coordinator: coordinator,
                            machine: botAvatar.machine,
                            botID: botAvatar.botID,
                            avatar: botAvatar.avatar,
                            name: title,
                            size: 22
                        )
                    } else {
                        Image(systemName: systemImage)
                            .font(.system(size: rowIconSize, weight: .regular))
                            .foregroundStyle(palette.secondary)
                    }
                }
                .frame(width: rowIconColumnWidth, alignment: .center)
                .accessibilityHidden(true)
                Text(title)
                    .aidenType(.rowTitle)
                    .foregroundStyle(palette.foreground)
                    .lineLimit(dynamicTypeSize.isAccessibilitySize ? 2 : 1)
                Spacer(minLength: AidenSpacing.s)
                if needsYou {
                    AidenStatusText("Needs you", tone: .warning)
                }
                if let detail {
                    Text(detail)
                        .aidenType(.footnote)
                        .foregroundStyle(palette.secondary)
                }
            }
            .frame(minHeight: AidenDrawerBarMetrics.rowHeight)
            .contentShape(Rectangle())
        }
        .buttonStyle(AidenPressStyle(scale: 1))
        .accessibilityElement(children: .combine)
        .listRowBackground(Color.clear)
        .listRowSeparator(.hidden)
        .listRowInsets(EdgeInsets(top: 0, leading: AidenSpacing.xl, bottom: 0, trailing: AidenSpacing.xl))
    }

    // MARK: Floating bottom bar

    /// Floating bottom controls: a solid primary New chat (or Add Computer)
    /// capsule and a Settings text capsule over a soft progressive fade.
    /// Stacks full-width at accessibility text sizes so neither label truncates.
    private var bottomBar: some View {
        Group {
            if dynamicTypeSize.isAccessibilitySize {
                VStack(spacing: AidenSpacing.s) {
                    compose()
                        .labelStyle(.titleOnly)
                        .buttonStyle(AidenCapsuleButtonStyle(kind: .primary, fullWidth: true))

                    Button { onOpen(.settings) } label: {
                        Text("Settings")
                    }
                    .buttonStyle(AidenCapsuleButtonStyle(kind: .soft, fullWidth: true))
                    .accessibilityLabel("Settings")
                }
            } else {
                HStack(spacing: AidenDrawerBarMetrics.spacing) {
                    compose()
                        .labelStyle(.titleOnly)
                        .buttonStyle(AidenCapsuleButtonStyle(kind: .primary))

                    Spacer(minLength: AidenSpacing.s)

                    Button { onOpen(.settings) } label: {
                        Text("Settings")
                    }
                    .buttonStyle(AidenChromeTextButtonStyle())
                    .accessibilityLabel("Settings")
                }
            }
        }
        .padding(.horizontal, AidenSpacing.xl)
        .padding(.top, AidenSpacing.s)
        .padding(.bottom, AidenSpacing.m)
        .contentShape(Rectangle())
        .background(alignment: .bottom) {
            bottomFadeBackdrop
        }
    }

    @ViewBuilder
    private var bottomFadeBackdrop: some View {
        if !reduceTransparency {
            ZStack {
                Rectangle().fill(.ultraThinMaterial)
                palette.sidebar.opacity(0.76)
            }
            .mask {
                VStack(spacing: 0) {
                    LinearGradient(
                        stops: [
                            .init(color: .clear, location: 0.0),
                            .init(color: .black.opacity(0.70), location: 0.55),
                            .init(color: .black, location: 1.0),
                        ],
                        startPoint: .top,
                        endPoint: .bottom
                    )
                    .frame(height: AidenDrawerBarMetrics.bottomFeatherHeight)
                    Rectangle().fill(.black)
                }
            }
            .padding(.top, -AidenDrawerBarMetrics.bottomFeatherHeight)
            .ignoresSafeArea(edges: .bottom)
            .allowsHitTesting(false)
            .accessibilityHidden(true)
        } else {
            palette.sidebar
                .overlay(alignment: .top) {
                    Rectangle()
                        .fill(AidenSettingsTokens.separator(palette))
                        .frame(height: 0.5)
                }
                .ignoresSafeArea(edges: .bottom)
                .allowsHitTesting(false)
                .accessibilityHidden(true)
        }
    }

}

/// The drawer bar's measurements.
private enum AidenDrawerBarMetrics {
    static let height: CGFloat = 48
    static let rowHeight: CGFloat = 54
    static let spacing: CGFloat = 10
    static let bottomFeatherHeight: CGFloat = 24
}

/// How far the drawer is open, shared by the screen it pushes aside and the
/// drawer itself, so the two move as one while a finger drags them.
@MainActor @Observable
final class AidenDrawerReveal {
    /// 0 shut, 1 open.
    var progress: CGFloat = 0
    /// A width and leading safe-area inset to size the column from
    /// (`AidenDrawerGeometry`).
    struct Space: Equatable {
        var width: CGFloat
        var leadingInset: CGFloat
    }
    /// The pushed screen's space, from the shell, used until the drawer is up.
    private(set) var screenSpace = Space(width: 0, leadingInset: 0)
    /// The drawer's own space while it's up. It wins: the closed iPhone Duo
    /// keeps a system rail at the trailing edge that the screen's safe area
    /// doesn't report but the drawer's cover spans, so only this one matches
    /// the column the drawer draws.
    private(set) var drawerSpace: Space?
    /// The motion of the settle in flight, if any. A settle stores its end
    /// value at once and only the drawn offset moves toward it, so a new
    /// measurement then moves the target under the animation; taking it
    /// with the same motion lets the screen glide to the new target rather
    /// than jump by the difference.
    @ObservationIgnored private(set) var settlingMotion: Animation?
    /// The slide in flight, to tell where it's drawn now.
    @ObservationIgnored private var slide: AidenDrawerSlide?

    /// How far the pushed screen moves for the whole drawer, and so how far
    /// a finger drags to open or close it.
    var travel: CGFloat {
        let space = drawerSpace ?? screenSpace
        return AidenDrawerGeometry.travel(in: space.width, leadingInset: space.leadingInset)
    }

    /// Records the pushed screen's space.
    func measure(screen space: Space) {
        keepingTheScreenInPlace { screenSpace = space }
    }

    /// Records the drawer's own space, or forgets it as the drawer goes.
    func measure(drawer space: Space?) {
        keepingTheScreenInPlace { drawerSpace = space }
    }

    /// A new measurement changes `travel`, so a part-open drawer (a finger
    /// dragging, or one that came up mid-swipe) takes the progress that keeps
    /// the screen where it is, rather than jumping. Shut stays shut and open
    /// stays open, at the new width; while a settle is sliding it there, the
    /// new width rides the settle's motion.
    private func keepingTheScreenInPlace(_ change: () -> Void) {
        let before = travel
        if let settlingMotion {
            withAnimation(settlingMotion, change)
        } else {
            change()
        }
        let after = travel
        guard progress > 0, progress < 1, before > 0, after > 0, before != after else { return }
        progress = min(1, progress * before / after)
    }

    /// Slides it open or shut from where it is, carrying on at the speed of the
    /// finger that let it go.
    func settle(open: Bool, velocity: CGFloat = 0, reduceMotion: Bool, completion: @escaping () -> Void = {}) {
        let slide = AidenDrawerSlide(
            from: progress, to: open ? 1 : 0, velocity: velocity, travel: travel, reduceMotion: reduceMotion
        )
        self.slide = slide
        settlingMotion = AidenDrawerSlide.motion(reduceMotion: reduceMotion)
        withAnimation(slide.animation) {
            progress = slide.to
        } completion: { [weak self] in
            if let self, self.slide == slide { self.forgetSlide() }
            completion()
        }
    }

    /// Stops a slide where it's drawn, for the finger that caught it.
    func hold() {
        guard let slide else { return }
        var still = Transaction()
        still.disablesAnimations = true
        withTransaction(still) { progress = slide.progress(at: .now) }
        forgetSlide()
    }

    private func forgetSlide() {
        slide = nil
        settlingMotion = nil
    }
}

/// One slide of the drawer. A settle stores where it ends at once, and only
/// what's drawn moves there, so a finger that catches it asks here how far it
/// had got.
struct AidenDrawerSlide: Equatable {
    let from: CGFloat
    let to: CGFloat
    /// Toward `to`, as a share of the whole slide each second.
    let velocity: CGFloat
    let reduceMotion: Bool
    let started: ContinuousClock.Instant

    private static let spring = Spring(duration: 0.32, bounce: 0)
    private static let fade = (curve: UnitCurve.easeInOut, duration: 0.2)

    /// Normalizes a finger's speed (points/second toward open) into a
    /// unit-distance spring velocity toward `to`, returning 0 when virtually
    /// no distance remains or the velocity points away from `to`.
    static func normalizedVelocity(
        _ velocity: CGFloat,
        from: CGFloat,
        to: CGFloat,
        travel: CGFloat,
        rightToLeft: Bool = false
    ) -> CGFloat {
        let directed = rightToLeft ? -velocity : velocity
        let left = (to - from) * travel
        guard abs(left) >= 1 else { return 0 }
        return min(max(directed / left, 0), 12)
    }

    /// `velocity` is in points a second, toward open.
    init(
        from: CGFloat, to: CGFloat, velocity: CGFloat = 0, travel: CGFloat = 1,
        reduceMotion: Bool, started: ContinuousClock.Instant = .now
    ) {
        self.from = from
        self.to = to
        // A flick over the last few points would otherwise fling it past its end.
        self.velocity = Self.normalizedVelocity(velocity, from: from, to: to, travel: travel)
        self.reduceMotion = reduceMotion
        self.started = started
    }

    static func motion(reduceMotion: Bool) -> Animation {
        if reduceMotion {
            return AidenMotion.fade.animation(reduceMotion: true)
                ?? .timingCurve(fade.curve, duration: fade.duration)
        }
        return .spring(spring)
    }

    var animation: Animation {
        reduceMotion || velocity == 0
            ? Self.motion(reduceMotion: reduceMotion)
            : .interpolatingSpring(Self.spring, initialVelocity: velocity)
    }

    func progress(at now: ContinuousClock.Instant) -> CGFloat {
        let elapsed = max(0, (now - started) / .seconds(1))
        let share = reduceMotion
            ? Self.fade.curve.value(at: min(1, elapsed / Self.fade.duration))
            : Self.spring.value(target: 1.0, initialVelocity: Double(velocity), time: elapsed)
        return min(1, max(0, from + (to - from) * share))
    }
}

/// Moves the screen aside for the drawer at compact width: it slides toward
/// the trailing edge by the drawer's width, its corners following the
/// display's own, and the shell records the window's width for both. Off
/// (beside the list, or Reduce Motion) it stays in place.
struct AidenDrawerPush: ViewModifier {
    let reveal: AidenDrawerReveal
    let isEnabled: Bool
    @Environment(\.aidenReduceMotion) private var reduceMotion

    /// The pushed screen's outline: concentric with the window, so its
    /// corners are the display's and its leading edge reads as the iPhone's
    /// own edge sliding aside. The fixed minimum stands in where the system
    /// has no display shape to follow.
    static let screenShape = ConcentricRectangle(corners: .concentric(minimum: .fixed(40)), isUniform: true)

    func body(content: Content) -> some View {
        let progress = isEnabled ? reveal.progress : 0
        let offset = AidenDrawerGeometry.contentOffset(
            progress: progress, travel: reveal.travel, reduceMotion: reduceMotion
        )
        content
            .onGeometryChange(for: AidenDrawerReveal.Space.self) { proxy in
                let insets = proxy.safeAreaInsets
                return .init(width: proxy.size.width + insets.leading + insets.trailing, leadingInset: insets.leading)
            } action: { space in
                reveal.measure(screen: space)
            }
            // Rounded only while it's moved; at rest nothing is clipped, so
            // what draws into the safe area keeps doing so.
            .mask {
                if offset > 0 {
                    Self.screenShape.ignoresSafeArea()
                } else {
                    Rectangle().padding(-400).ignoresSafeArea()
                }
            }
            .shadow(
                color: Color.black.opacity(offset != 0 ? 0.14 * progress : 0),
                radius: 18,
                x: offset >= 0 ? -4 : 4,
                y: 0
            )
            .offset(x: offset)
    }
}

/// The drawer, presented by the shell as a clear full-screen cover so it's
/// modal. At compact width (`pushesContent`) the screen under the cover slides
/// aside (`AidenDrawerPush`) and the drawer shows in the space it leaves, as
/// if lying beneath it; the slice of the screen still in view closes it. At
/// regular width it lays over the content with a dimmed scrim. A drag toward
/// the leading edge or Escape closes it, and Reduce Motion fades it in place.
///
/// The cover comes and goes without the system's animation; the drawer runs
/// its own slide in when it appears and the shell slides it out before it
/// takes the cover away (`close`).
struct AidenDrawerOverlay<Drawer: View>: View {
    /// The shell's, and not the content below.
    let model: AidenShellDrawer
    let pushesContent: Bool
    @ViewBuilder let drawer: () -> Drawer

    @Environment(\.aidenReduceMotion) private var reduceMotion
    @Environment(\.aidenPalette) private var palette
    /// A drag's direction, fixed by its first move: only a sideways drag moves the drawer.
    @State private var dragIsSideways: Bool?
    /// Resets however the drag ends. `onEnded` never comes for one the system
    /// takes away, which would leave the drawer part open.
    @GestureState private var isDragging = false

    private var reveal: AidenDrawerReveal { model.reveal }

    /// Whether the screen slides aside, not only the drawer.
    private var slides: Bool { pushesContent && !reduceMotion }

    var body: some View {
        GeometryReader { proxy in
            let inset = proxy.safeAreaInsets.leading
            let container = proxy.size.width + inset + proxy.safeAreaInsets.trailing
            let width = AidenDrawerGeometry.width(in: container, leadingInset: inset)
            let travel = AidenDrawerGeometry.travel(in: container, leadingInset: inset)
            let progress = reveal.progress
            // The part of the window the drawer shows in, from its leading
            // edge (the masks and the slice ignore the safe area, so they
            // measure from there; the drawer's column starts after the inset).
            let revealed = slides ? travel * progress : travel
            ZStack(alignment: .leading) {
                if !slides {
                    palette.scrim
                        .opacity(progress)
                        .ignoresSafeArea()
                        .accessibilityHidden(true)
                }
                ZStack(alignment: .leading) {
                    if slides {
                        // The drawer's ground runs on under the pushed
                        // screen's rounded corners, so the edge between them
                        // is the screen's own curve.
                        palette.sidebar
                            .ignoresSafeArea()
                            .accessibilityHidden(true)
                    }
                    drawer()
                        .frame(width: width)
                        .frame(maxHeight: .infinity)
                        .offset(x: drawerOffset(progress: progress, width: width))
                        .opacity(reduceMotion ? progress : 1)
                }
                .mask(alignment: .leading) { revealedArea(revealed) }
                if slides {
                    // A light dim tied to reveal.progress over the pushed screen,
                    // replacing the old 1pt hairline.
                    AidenDrawerPush.screenShape
                        .fill(palette.scrim.opacity(progress * 0.22))
                        .ignoresSafeArea()
                        .offset(x: revealed)
                        .allowsHitTesting(false)
                        .accessibilityHidden(true)
                }
                closeTarget
                    .frame(width: max(0, container - revealed))
                    .frame(maxWidth: .infinity, maxHeight: .infinity, alignment: .trailing)
                    .ignoresSafeArea()
            }
            .frame(maxWidth: .infinity, maxHeight: .infinity, alignment: .leading)
            .simultaneousGesture(dragToClose)
        }
        // The screen under the cover moves by the same travel as this column.
        .onGeometryChange(for: AidenDrawerReveal.Space.self) { proxy in
            let insets = proxy.safeAreaInsets
            return .init(width: proxy.size.width + insets.leading + insets.trailing, leadingInset: insets.leading)
        } action: { space in
            reveal.measure(drawer: space)
        }
        .onDisappear { reveal.measure(drawer: nil) }
        // The cover arrives with animations off, which would take Search's
        // slide with it, so what it holds moves once it has arrived.
        .onAppear { Task { model.coverAppeared() } }
        .onChange(of: isDragging) { _, isDragging in
            guard !isDragging, let wasSideways = dragIsSideways else { return }
            dragIsSideways = nil
            if wasSideways { model.dragEnded(velocity: nil) }
        }
    }

    /// Where the drawer shows: the window up to `revealed`, and when the
    /// screen slides aside, the corners its rounded leading edge leaves
    /// open too, so the drawer's edge follows the screen's curve.
    @ViewBuilder
    private func revealedArea(_ revealed: CGFloat) -> some View {
        if slides {
            ZStack(alignment: .leading) {
                Rectangle()
                    .frame(width: max(0, revealed + Self.cornerAllowance))
                AidenDrawerPush.screenShape
                    .offset(x: revealed)
                    .blendMode(.destinationOut)
            }
            .compositingGroup()
            .ignoresSafeArea()
        } else {
            Rectangle()
                .frame(width: max(0, revealed))
                .ignoresSafeArea()
        }
    }

    /// Wider than any display's corner radius.
    private static var cornerAllowance: CGFloat { 96 }

    /// The pushed screen's slice, or the scrim: a tap puts the drawer away.
    private var closeTarget: some View {
        Button { model.close(then: .menuButton) } label: {
            Color.clear.contentShape(Rectangle())
        }
        .buttonStyle(.plain)
        .accessibilityLabel("Close menu")
        .accessibilityIdentifier("aiden.drawer.close")
        // A hardware keyboard's Escape.
        .keyboardShortcut(.cancelAction)
    }

    private func drawerOffset(progress: CGFloat, width: CGFloat) -> CGFloat {
        if reduceMotion { return 0 }
        if slides { return AidenDrawerGeometry.drawerOffset(progress: progress, width: width, reduceMotion: false) }
        // Over the content it slides in whole from the leading edge.
        return -(1 - progress) * width
    }

    /// The drawer follows a sideways drag and settles by where it's let go
    /// and how fast. Global coordinates, so the drawer moving under the
    /// finger doesn't change the drag's own measure.
    private var dragToClose: some Gesture {
        DragGesture(minimumDistance: 12, coordinateSpace: .global)
            .updating($isDragging) { _, isDragging, _ in isDragging = true }
            .onChanged { value in
                if dragIsSideways == nil {
                    dragIsSideways = abs(value.translation.width) > abs(value.translation.height)
                }
                guard dragIsSideways == true else { return }
                model.dragged(value.translation.width)
            }
            .onEnded { value in
                if dragIsSideways == true { model.dragEnded(velocity: value.velocity.width) }
                dragIsSideways = nil
            }
    }
}

/// The system's swipe in from the leading screen edge, which opens the
/// drawer. A screen-edge recogniser, not an invisible strip over the content,
/// so a tap at the edge and a row's leading swipe that starts inside the
/// screen still reach what's under them. Off (`isEnabled`), it never begins,
/// so a pushed screen's own Back swipe keeps the edge. The drawer follows the
/// finger, and where and how fast it's let go decides whether it stays open.
struct AidenDrawerEdgeSwipe: UIGestureRecognizerRepresentable {
    /// A swipe's travel and speed, in points on the screen (not mirrored for
    /// a right-to-left language).
    struct Movement {
        var translation: CGFloat
        var velocity: CGFloat

        /// Far or fast enough, as it's let go, to have meant Back.
        func goesBack(_ direction: LayoutDirection) -> Bool {
            let side: CGFloat = direction == .rightToLeft ? -1 : 1
            return translation * side > 80 || (translation * side > 0 && velocity * side > 400)
        }
    }

    let isEnabled: Bool
    /// The leading edge, on the screen.
    let layoutDirection: LayoutDirection
    let onBegan: () -> Void
    let onChanged: (Movement) -> Void
    /// Nil when the system cancelled the swipe.
    let onEnded: (Movement?) -> Void

    func makeUIGestureRecognizer(context: Context) -> UIScreenEdgePanGestureRecognizer {
        let recognizer = UIScreenEdgePanGestureRecognizer()
        recognizer.edges = layoutDirection == .rightToLeft ? .right : .left
        recognizer.delegate = context.coordinator
        context.coordinator.isEnabled = isEnabled
        context.coordinator.isRightToLeft = layoutDirection == .rightToLeft
        return recognizer
    }

    func updateUIGestureRecognizer(_ recognizer: UIScreenEdgePanGestureRecognizer, context: Context) {
        // The layout direction can change while the shell is alive.
        recognizer.edges = layoutDirection == .rightToLeft ? .right : .left
        context.coordinator.isEnabled = isEnabled
        context.coordinator.isRightToLeft = layoutDirection == .rightToLeft
    }

    /// How far in from the leading screen edge a touch may begin and still
    /// open the drawer. A swipe that begins further in belongs to what's under
    /// it, such as a row's leading swipe actions, whatever its speed.
    static let edgeBand: CGFloat = 10

    /// Whether a touch at `x` in a window `width` wide begins in the band.
    static func beginsInEdgeBand(x: CGFloat, width: CGFloat, rightToLeft: Bool) -> Bool {
        let fromEdge = rightToLeft ? width - x : x
        return fromEdge >= 0 && fromEdge <= edgeBand
    }

    func handleUIGestureRecognizerAction(_ recognizer: UIScreenEdgePanGestureRecognizer, context: Context) {
        // The window's space: the shell's view slides with the drawer, so its
        // own space would move under the finger.
        let space = recognizer.view?.window
        let movement = Movement(
            translation: recognizer.translation(in: space).x,
            velocity: recognizer.velocity(in: space).x
        )
        switch recognizer.state {
        case .began: onBegan(); onChanged(movement)
        case .changed: onChanged(movement)
        case .ended: onEnded(movement)
        case .cancelled, .failed: onEnded(nil)
        default: break
        }
    }

    func makeCoordinator(converter: CoordinateSpaceConverter) -> Coordinator { Coordinator() }

    @MainActor
    final class Coordinator: NSObject, UIGestureRecognizerDelegate {
        var isEnabled = false
        var isRightToLeft = false
        /// Where the touch began, in its window.
        private var start: (x: CGFloat, width: CGFloat)?

        func gestureRecognizer(_ gestureRecognizer: UIGestureRecognizer, shouldReceive touch: UITouch) -> Bool {
            if let window = touch.window {
                start = (touch.location(in: window).x, window.bounds.width)
            }
            return true
        }

        func gestureRecognizerShouldBegin(_ gestureRecognizer: UIGestureRecognizer) -> Bool {
            guard isEnabled, let start else { return false }
            return AidenDrawerEdgeSwipe.beginsInEdgeBand(x: start.x, width: start.width, rightToLeft: isRightToLeft)
        }
    }
}
