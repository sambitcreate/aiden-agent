import SwiftUI

/// How one machine is named and drawn around its rows.
struct AidenMachineLabel: Equatable {
    let instanceId: String
    /// The person's name for it, else the machine's own, with the last four
    /// characters of `instanceId` when another machine reads the same.
    let name: String
    let kind: AidenMachineKind
    let finish: AidenMachineFinish

    /// What VoiceOver says for the chip, so colour is never the only signal.
    var accessibilityLabel: String { String(localized: "On \(name)") }

    /// Reads and assigns nothing, so a view can build these from `body`. A machine
    /// nobody has registered yet draws as a silver iMac until the Inbox store settles it.
    @MainActor
    static func labels(
        connections: [AidenHostConnection],
        preferences: AidenMachinePreferencesStore
    ) -> [String: Self] {
        let names = connections.map {
            preferences.saved(for: $0.instanceId)?.nameOverride ?? $0.installation.name
        }
        var labels: [String: Self] = [:]
        for (index, connection) in connections.enumerated() {
            let saved = preferences.saved(for: connection.instanceId)
            let isShared = names.enumerated().contains {
                $0.offset != index && $0.element.localizedCaseInsensitiveCompare(names[index]) == .orderedSame
            }
            labels[connection.instanceId] = Self(
                instanceId: connection.instanceId,
                name: isShared ? "\(names[index]) (\(connection.instanceId.suffix(4).lowercased()))" : names[index],
                kind: saved?.kind ?? .imac,
                finish: saved?.finish ?? .silver
            )
        }
        return labels
    }
}

/// The machines the Inbox draws around its rows, as `AidenUnifiedInboxStore`
/// last read them.
struct AidenMachineRoster: Equatable {
    struct OfflineMachine: Identifiable, Equatable {
        let label: AidenMachineLabel
        let lastSeen: Date?
        let isReconnecting: Bool

        var id: String { label.instanceId }
    }

    /// Every paired machine's label.
    var labels: [String: AidenMachineLabel] = [:]
    /// What the Inbox lists: neither hidden nor blocked, in pairing order.
    var visible: [AidenMachineLabel] = []
    /// Machines known to be offline, in `visible`'s order. A machine still making
    /// its first connection isn't one of these.
    var offline: [OfflineMachine] = []
    var online = 0
    /// Every paired machine, which is what the Machines page lists.
    var total = 0
    /// Paired and not blocked, hidden or not.
    var usable = 0
    /// What the Bots and Workspaces tabs list: paired and not blocked, hidden
    /// from the Inbox or not, in pairing order. Hiding only covers the Inbox.
    var tabMachines: [AidenMachineLabel] = []

    var showsStrip: Bool { AidenMachineStrip.isShown(for: visible) }
    /// The Bots and Workspaces tabs' strip, over `tabMachines`.
    var showsTabStrip: Bool { AidenMachineStrip.isShown(for: tabMachines) }

    /// Nil unless the list holds rows from more than one machine.
    func rowChip(for instanceId: String, filter: AidenMachineFilter) -> AidenMachineLabel? {
        filter == .all ? searchChip(for: instanceId) : nil
    }

    /// Search leaves out what the Inbox hides, whatever the Inbox is filtered to.
    func searchChip(for instanceId: String) -> AidenMachineLabel? {
        visible.count > 1 ? labels[instanceId] : nil
    }

    /// The name Search shows beside a row: the label's, so a rename shows there
    /// too, else the name the row came with.
    func searchMachineName(for instanceId: String, else fallback: String) -> String {
        labels[instanceId]?.name ?? fallback
    }

    /// A chat row may have no machine name of its own.
    func searchMachineName(for instanceId: String, else fallback: String?) -> String? {
        labels[instanceId]?.name ?? fallback
    }

    /// What a list of chats calls each computer. Empty when there's only one to
    /// come from, so its name isn't said on every row.
    var rowNames: [String: String] {
        guard visible.count > 1 else { return [:] }
        return Dictionary(visible.map { ($0.instanceId, $0.name) }, uniquingKeysWith: { first, _ in first })
    }

    /// A chat on a hidden machine can still open, from a notification, so this
    /// counts more than `visible`.
    func chatSubtitle(for instanceId: String) -> String? {
        usable > 1 ? labels[instanceId]?.name : nil
    }

    var offlineIDs: Set<String> { Set(offline.map(\.id)) }

    func isOffline(_ instanceId: String) -> Bool {
        offline.contains { $0.id == instanceId }
    }

    func offlineRows(under filter: AidenMachineFilter) -> [OfflineMachine] {
        offline.filter { filter == .all || filter == .machine($0.id) }
    }

    /// What the machine page calls open: everything not marked done.
    static func openChatCount(in chats: [AidenChatSummary]) -> Int {
        chats.filter { $0.inbox.doneAt == nil }.count
    }
}

/// A machine's pixel art on its finish, small enough to sit in a row. Its wash
/// and art are the same in every theme, so the contrast holds in all of them.
struct AidenMachineChip: View {
    private let label: AidenMachineLabel
    private let namesItselfWithoutColor: Bool

    @ScaledMetric(relativeTo: .caption) private var scaledSize: CGFloat = 18
    @Environment(\.accessibilityDifferentiateWithoutColor) private var differentiateWithoutColor
    @Environment(\.aidenPalette) private var palette
    /// Past this it would outgrow the words beside it for no gain in telling
    /// machines apart.
    private var size: CGFloat { min(scaledSize, 28) }

    /// `namesItselfWithoutColor` is for a chip with no name beside it. Machines
    /// share a device until someone picks another, so with Differentiate Without
    /// Colour on, colour can't be what tells them apart: the chip shows the name.
    init(label: AidenMachineLabel, namesItselfWithoutColor: Bool = false) {
        self.label = label
        self.namesItselfWithoutColor = namesItselfWithoutColor
    }

    var showsName: Bool { namesItselfWithoutColor && differentiateWithoutColor }

    var body: some View {
        HStack(spacing: AidenSpacing.xs) {
            AidenMachineChipImage(
                kind: label.kind,
                finish: label.finish,
                size: size
            )
            if showsName {
                Text(label.name)
                    .font(.caption.weight(.medium))
                    .foregroundStyle(palette.secondary)
                    .lineLimit(1)
            }
        }
        .accessibilityElement(children: .ignore)
        .accessibilityLabel(label.accessibilityLabel)
    }
}

/// All, then a chip for each machine. Drawn only when there's a choice to make.
/// Each machine's chip carries a small status dot: filled success green when
/// it answers, an open secondary ring when it's offline. The row scrolls edge
/// to edge and fades out at whichever edge has more chips past it, so a chip
/// is never chopped at the column's edge.
struct AidenMachineStrip: View {
    private let labels: [AidenMachineLabel]
    private let offline: Set<String>
    @Binding private var filter: AidenMachineFilter
    @State private var fades = Fades()

    @Environment(\.aidenPalette) private var palette
    @Environment(AidenHapticCenter.self) private var haptics: AidenHapticCenter?
    /// Past this a long name truncates, however large the text is.
    @ScaledMetric(relativeTo: .subheadline) private var scaledNameWidth: CGFloat = 160
    private var nameWidth: CGFloat { min(scaledNameWidth, 240) }

    /// The width of the fade at an edge with more chips past it.
    static let fadeWidth: CGFloat = 28

    /// Which edges have chips scrolled past them.
    struct Fades: Equatable {
        var leading = false
        var trailing = false

        /// `offset` is the scroll view's content offset, which starts at minus
        /// the leading inset; the insets are the content margins.
        init(offset: CGFloat = 0, contentWidth: CGFloat = 0, containerWidth: CGFloat = 0,
             leadingInset: CGFloat = 0, trailingInset: CGFloat = 0) {
            let start = -leadingInset
            let end = contentWidth + trailingInset - containerWidth
            leading = offset > start + 1
            trailing = offset < end - 1
        }
    }

    init(labels: [AidenMachineLabel], offline: Set<String> = [], filter: Binding<AidenMachineFilter>) {
        self.labels = labels
        self.offline = offline
        _filter = filter
    }

    static func isShown(for labels: [AidenMachineLabel]) -> Bool { labels.count >= 2 }

    var body: some View {
        if Self.isShown(for: labels) {
            ScrollView(.horizontal) {
                HStack(spacing: AidenSpacing.xs) {
                    button(for: .all, spokenAs: String(localized: "All computers")) {
                        Text("All")
                    }
                    ForEach(labels, id: \.instanceId) { label in
                        let isOffline = offline.contains(label.instanceId)
                        button(for: .machine(label.instanceId), spokenAs: label.name, isOffline: isOffline) {
                            Text(label.name)
                                .frame(maxWidth: nameWidth, alignment: .leading)
                                .fixedSize(horizontal: true, vertical: false)
                        }
                    }
                }
            }
            .contentMargins(.horizontal, AidenSpacing.l, for: .scrollContent)
            .scrollIndicators(.hidden)
            .onScrollGeometryChange(for: Fades.self) { geometry in
                Fades(
                    offset: geometry.contentOffset.x,
                    contentWidth: geometry.contentSize.width,
                    containerWidth: geometry.containerSize.width,
                    leadingInset: geometry.contentInsets.leading,
                    trailingInset: geometry.contentInsets.trailing
                )
            } action: { _, new in
                fades = new
            }
            // An alpha mask, so the canvas shows through in every theme.
            .mask { fadeMask }
            .accessibilityElement(children: .contain)
            .accessibilityLabel("Filter by computer")
        }
    }

    private var fadeMask: some View {
        HStack(spacing: 0) {
            LinearGradient(colors: [.clear, .black], startPoint: .leading, endPoint: .trailing)
                .frame(width: fades.leading ? Self.fadeWidth : 0)
            Rectangle()
            LinearGradient(colors: [.black, .clear], startPoint: .leading, endPoint: .trailing)
                .frame(width: fades.trailing ? Self.fadeWidth : 0)
        }
    }

    private func button(
        for choice: AidenMachineFilter,
        spokenAs name: String,
        isOffline: Bool = false,
        @ViewBuilder content: () -> some View
    ) -> some View {
        let isSelected = filter == choice
        let label = content()
        return Button {
            guard !isSelected else { return }
            haptics?.play(.selection)
            filter = choice
        } label: {
            AidenMachineFilterChoiceLabel(isSelected: isSelected) {
                HStack(spacing: AidenSpacing.xs) {
                    label
                    if isOffline {
                        Text(verbatim: "· offline")
                            .foregroundStyle(palette.secondary)
                            .accessibilityHidden(true)
                    }
                }
            }
        }
        .buttonStyle(AidenPressStyle())
        .accessibilityLabel(name)
        .accessibilityValue(isOffline ? String(localized: "Offline") : "")
        .accessibilityAddTraits(isSelected ? .isSelected : [])
    }
}

/// One choice in the strip. The soft pill (or high-contrast solid thumb under
/// Increase Contrast) says which is picked, and with Differentiate Without
/// Colour on, a checkmark says it too.
struct AidenMachineFilterChoiceLabel<Content: View>: View {
    let isSelected: Bool
    @ViewBuilder let content: () -> Content

    @Environment(\.aidenPalette) private var palette
    @Environment(\.accessibilityDifferentiateWithoutColor) private var differentiateWithoutColor
    @Environment(\.colorSchemeContrast) private var contrast

    var body: some View {
        let highContrast = contrast == .increased
        let colors = AidenSegmentColors(palette, increasedContrast: highContrast)
        let fill: Color = if isSelected {
            highContrast ? Color(aidenHex: colors.thumbHex) : palette.softFill
        } else {
            .clear
        }
        let ink: Color = if isSelected {
            highContrast ? Color(aidenHex: colors.selectedLabelHex) : palette.foreground
        } else {
            palette.secondary
        }
        HStack(spacing: AidenSpacing.s) {
            if isSelected && differentiateWithoutColor {
                Image(systemName: "checkmark")
                    .font(.caption.weight(.bold))
                    .accessibilityHidden(true)
            }
            content()
        }
        .aidenType(.control)
        .fontWeight(isSelected ? .semibold : .regular)
        .lineLimit(1)
        .truncationMode(.tail)
        .foregroundStyle(ink)
        .padding(.horizontal, AidenSpacing.l)
        .frame(minHeight: AidenSettingsTokens.minimumHitSize)
        .background(fill, in: Capsule())
        .contentShape(Capsule())
        .aidenAnimation(.choose, value: isSelected)
    }
}

/// Says a machine is offline, when it last answered, and offers to try it again.
struct AidenMachineOfflineRow: View {
    private let label: AidenMachineLabel
    private let lastSeen: Date?
    private let isReconnecting: Bool
    private let onReconnect: () -> Void
    private let onDismiss: (() -> Void)?

    @Environment(\.aidenPalette) private var palette
    @Environment(\.dynamicTypeSize) private var dynamicTypeSize

    /// With `onDismiss`, the row has a close button beside its title.
    init(
        label: AidenMachineLabel,
        lastSeen: Date?,
        isReconnecting: Bool = false,
        onReconnect: @escaping () -> Void,
        onDismiss: (() -> Void)? = nil
    ) {
        self.label = label
        self.lastSeen = lastSeen
        self.isReconnecting = isReconnecting
        self.onReconnect = onReconnect
        self.onDismiss = onDismiss
    }

    private var title: String { String(localized: "\(label.name) is offline") }
    private var detail: String { AidenInstallationPresentation.lastConnection(lastSeen) }

    var body: some View {
        // At the largest text sizes the button goes under the words, so they keep the width.
        let layout = dynamicTypeSize.isAccessibilitySize
            ? AnyLayout(VStackLayout(alignment: .leading, spacing: AidenSpacing.xs))
            : AnyLayout(HStackLayout(spacing: AidenSpacing.m))
        layout {
            VStack(alignment: .leading, spacing: 2) {
                Text(title)
                    .aidenType(.control)
                    .fontWeight(.medium)
                    .foregroundStyle(palette.foreground)
                Text(detail)
                    .aidenType(.footnote)
                    .foregroundStyle(palette.secondary)
            }
            // A long name wraps rather than cutting off what the row says.
            .lineLimit(dynamicTypeSize.isAccessibilitySize ? 3 : 2)
            .accessibilityElement(children: .ignore)
            .accessibilityLabel("\(title), \(detail)")
            if !dynamicTypeSize.isAccessibilitySize { Spacer(minLength: 0) }
            HStack(spacing: 0) {
                reconnect
                if let onDismiss { dismissButton(onDismiss) }
            }
        }
        .padding(.vertical, AidenSpacing.xs)
        .frame(maxWidth: .infinity, minHeight: AidenSettingsTokens.minimumHitSize, alignment: .leading)
        .accessibilityElement(children: .contain)
    }

    private var reconnect: some View {
        Button(action: onReconnect) {
            HStack(spacing: AidenSpacing.xs) {
                if isReconnecting {
                    ProgressView()
                        .controlSize(.small)
                }
                Text("Reconnect")
            }
            .font(.subheadline.weight(.semibold))
            .foregroundStyle(palette.foreground)
            .padding(.horizontal, AidenSpacing.s)
            .frame(minHeight: 44)
            .contentShape(Rectangle())
        }
        .buttonStyle(.plain)
        // Several rows can be offline at once, so each button says which machine it tries.
        .accessibilityLabel(String(localized: "Reconnect \(label.name)"))
        .disabled(isReconnecting)
    }

    private func dismissButton(_ onDismiss: @escaping () -> Void) -> some View {
        Button(action: onDismiss) {
            Image(systemName: "xmark")
                .font(.footnote.weight(.semibold))
                .foregroundStyle(palette.secondary)
                .frame(width: 44, height: 44)
                .contentShape(Rectangle())
        }
        .buttonStyle(.plain)
        .accessibilityLabel(String(localized: "Hide \(label.name) offline notice"))
        .accessibilityHint("Hides it until Aiden On The Go is opened again")
        .accessibilityIdentifier("aiden.machine-offline.dismiss")
    }
}

/// Offline notices the person closed. In memory only, for as long as the app
/// runs: a relaunch shows them again. Keyed by machine, so closing one
/// machine's notice leaves another's, and a machine that comes back and drops
/// off again stays closed. The shell owns it, so every tab and both sides of
/// a fold share it.
@MainActor @Observable
final class AidenOfflineNoticeDismissals {
    private var dismissed: Set<String> = []

    func dismiss(_ instanceId: String) {
        dismissed.insert(instanceId)
    }

    /// The rows still to show.
    func shown(_ rows: [AidenMachineRoster.OfflineMachine]) -> [AidenMachineRoster.OfflineMachine] {
        rows.filter { !dismissed.contains($0.id) }
    }
}

extension EnvironmentValues {
    /// The shell's, set above every tab. Without one, notices can't be closed.
    @Entry var aidenOfflineNotices: AidenOfflineNoticeDismissals?
}

/// "3 of 4": how many machines are online, in the Inbox's toolbar. It opens Machines.
struct AidenHostStatusItem: View {
    @ScaledMetric(relativeTo: .body) private var textSize: CGFloat = 17

    private let online: Int
    private let total: Int
    private let onOpen: () -> Void

    init(online: Int, total: Int, onOpen: @escaping () -> Void) {
        self.online = online
        self.total = total
        self.onOpen = onOpen
    }

    static func title(online: Int, total: Int) -> String {
        String(localized: "\(online) of \(total)")
    }

    /// What VoiceOver says for the item.
    static func spokenTitle(online: Int, total: Int) -> String {
        total == 1
            ? String(localized: "\(online) of 1 computer online")
            : String(localized: "\(online) of \(total) computers online")
    }

    var body: some View {
        Button(action: onOpen) {
            // Not a `Label`: a toolbar draws one as its icon alone, and the count is the point.
            HStack(spacing: AidenSpacing.xs) {
                Image(systemName: "desktopcomputer")
                    .accessibilityHidden(true)
                Text(Self.title(online: online, total: total))
                    .monospacedDigit()
            }
            // A bar's height doesn't grow, so past this size the item would spill out of
            // it and push the title aside. A held press shows the large version. The size
            // is set here because a toolbar ignores a `dynamicTypeSize` limit on its items.
            .font(.system(size: min(textSize, 22)))
            .lineLimit(1)
            .fixedSize()
        }
        .accessibilityShowsLargeContentViewer()
        .accessibilityLabel(Self.spokenTitle(online: online, total: total))
        .accessibilityHint("Opens Computers")
        .accessibilityIdentifier("aiden.machine-status")
    }
}

extension EnvironmentValues {
    /// The name a conversation's toolbar shows under its title. Nil says nothing.
    @Entry var aidenConversationMachine: String?
    /// The system tab bar while a conversation is on screen beside its list,
    /// which keeps it, since the list stays up and the tabs must stay reachable
    /// from it. On a stack Aiden's dock stands in (`aidenUsesDock`) and the
    /// system bar stays hidden whatever this says.
    @Entry var aidenConversationTabBar: Visibility = .hidden
    /// Whether the system puts its bars in a rail at the side, as on a closed
    /// iPhone Duo. Set once by the shell, above every tab's stack.
    @Entry var aidenTabsInSideRail = false
    /// Whether Aiden's own dock stands in for the system tab bar, as at compact
    /// width. Set once by the shell, above every tab's stack.
    @Entry var aidenUsesDock = false
}

extension View {
    /// Shows or hides the tab bar for a conversation, as
    /// `aidenConversationTabBar` says. Where the bars sit in a side rail the
    /// tabs stay: they cover nothing there, and with them hidden the rail
    /// turns opaque white or black instead of showing the canvas under it.
    /// Where the dock stands in for the tab bar the system's stays hidden.
    func aidenConversationTabBar() -> some View {
        modifier(AidenConversationTabBarModifier())
    }
}

private struct AidenConversationTabBarModifier: ViewModifier {
    @Environment(\.aidenConversationTabBar) private var tabBar
    @Environment(\.aidenTabsInSideRail) private var tabsInSideRail
    @Environment(\.aidenUsesDock) private var usesDock

    func body(content: Content) -> some View {
        content.toolbar(usesDock ? .hidden : tabsInSideRail ? .automatic : tabBar, for: .tabBar)
    }
}

/// Tiles in rows: as many columns at least `minimumWidth` wide as fit, sharing the
/// width, as `GridItem(.adaptive(minimum:))` lays them out. It measures every tile
/// up front instead of lazily. On iOS 26.5 an adaptive `LazyVGrid` in a Form row on
/// an iPad sized itself again on each pass when the text size changed, until UIKit
/// stopped the app.
struct AidenTileGrid: Layout {
    var minimumWidth: CGFloat
    var spacing: CGFloat

    /// How many columns fit in `width`.
    static func columnCount(width: CGFloat, minimumWidth: CGFloat, spacing: CGFloat) -> Int {
        guard width.isFinite, width > 0, minimumWidth > 0 else { return 1 }
        return max(1, Int(((width + spacing) / (minimumWidth + spacing)).rounded(.down)))
    }

    func sizeThatFits(proposal: ProposedViewSize, subviews: Subviews, cache: inout ()) -> CGSize {
        let grid = columns(in: proposal.width, count: subviews.count)
        let heights = rowHeights(of: subviews, grid: grid)
        let naturalWidth = CGFloat(grid.count) * grid.width + CGFloat(grid.count - 1) * spacing
        let width = proposal.width.flatMap { $0.isFinite ? $0 : nil } ?? naturalWidth
        return CGSize(width: width, height: heights.reduce(0, +) + CGFloat(max(heights.count - 1, 0)) * spacing)
    }

    func placeSubviews(in bounds: CGRect, proposal: ProposedViewSize, subviews: Subviews, cache: inout ()) {
        let grid = columns(in: bounds.width, count: subviews.count)
        var y = bounds.minY
        for (row, height) in rowHeights(of: subviews, grid: grid).enumerated() {
            for column in 0..<grid.count {
                let index = row * grid.count + column
                guard index < subviews.count else { break }
                subviews[index].place(
                    at: CGPoint(x: bounds.minX + CGFloat(column) * (grid.width + spacing), y: y),
                    anchor: .topLeading,
                    proposal: ProposedViewSize(width: grid.width, height: height)
                )
            }
            y += height + spacing
        }
    }

    /// One row of every tile at its smallest when no width is offered.
    private func columns(in width: CGFloat?, count: Int) -> (count: Int, width: CGFloat) {
        guard let width, width.isFinite, width > 0 else { return (max(count, 1), minimumWidth) }
        let columns = Self.columnCount(width: width, minimumWidth: minimumWidth, spacing: spacing)
        return (columns, max((width - CGFloat(columns - 1) * spacing) / CGFloat(columns), 0))
    }

    private func rowHeights(of subviews: Subviews, grid: (count: Int, width: CGFloat)) -> [CGFloat] {
        stride(from: 0, to: subviews.count, by: grid.count).map { start in
            subviews[start..<min(start + grid.count, subviews.count)]
                .map { $0.sizeThatFits(ProposedViewSize(width: grid.width, height: nil)).height }
                .max() ?? 0
        }
    }
}
