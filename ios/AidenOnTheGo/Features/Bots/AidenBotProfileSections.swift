import SwiftUI

/// A Bot profile's Memory section: a few of the things it remembers as soft
/// chips, and a row that opens the whole memory. Shimmers until the first
/// read lands.
struct AidenBotMemorySummaryCard: View {
    let model: AidenBotMemoryModel
    let onManage: () -> Void

    @Environment(\.aidenPalette) private var palette

    var body: some View {
        let glance = AidenBotProfileGlance.memoryChips(model.memory)
        let status = AidenBotProfileGlance.memoryStatus(model.memory)
        VStack(alignment: .leading, spacing: AidenSpacing.s) {
            // The memory card's own symbol leads its caption.
            HStack(spacing: AidenSpacing.xs) {
                Image(systemName: AidenBotMemorySymbol.name)
                    .accessibilityHidden(true)
                Text("Memory")
                    .accessibilityAddTraits(.isHeader)
            }
            .aidenType(.sectionCaption)
            .foregroundStyle(palette.secondary)
            .padding(.horizontal, AidenSettingsTokens.rowHPadding)
            AidenGroupedCard {
                if model.memory == nil, model.isLoading {
                    AidenSkeletonRow(showsIcon: false, titleWidth: 0.7, showsSubtitle: false)
                } else if !glance.chips.isEmpty {
                    AidenBotChipFlow(spacing: AidenSpacing.s) {
                        ForEach(glance.chips) { entry in
                            Text(verbatim: entry.text)
                                .aidenType(.footnote)
                                .foregroundStyle(palette.foreground)
                                .lineLimit(1)
                                .truncationMode(.tail)
                                .padding(.horizontal, AidenSpacing.m)
                                .padding(.vertical, AidenSpacing.s)
                                .frame(minHeight: 32)
                                .background(palette.foreground.opacity(0.06), in: Capsule())
                        }
                    }
                    .padding(.horizontal, AidenSettingsTokens.rowHPadding)
                    .padding(.vertical, AidenSpacing.m)
                    .frame(maxWidth: .infinity, alignment: .leading)
                    .accessibilityElement(children: .combine)
                    .accessibilityLabel(Text("Remembers"))
                    .accessibilityValue(Text(verbatim: glance.chips.map(\.text).joined(separator: ", ")))
                }
                AidenSettingsRow(
                    icon: AidenBotMemorySymbol.name,
                    title: status == .empty ? "Nothing remembered yet" : "Manage memory",
                    accessory: rowAccessory(status),
                    action: onManage
                )
            }
        }
    }

    private func rowAccessory(_ status: AidenBotProfileGlance.MemoryStatus) -> AidenSettingsAccessory {
        switch status {
        case .unreadable: .valueChevron(LocalizedStringKey(AidenBotMemoryCopy.unreadableCount))
        case .remembers(let more) where more > 0: .valueChevron("\(more) more")
        case .unknown, .empty, .remembers: .chevron
        }
    }
}

/// Chips laid out left to right, wrapping onto the next line; a chip wider
/// than the line is narrowed to fit, and its text truncates.
struct AidenBotChipFlow: Layout {
    var spacing: CGFloat = 8

    func sizeThatFits(proposal: ProposedViewSize, subviews: Subviews, cache: inout ()) -> CGSize {
        let width = proposal.width ?? .infinity
        let rows = arrange(subviews, width: width)
        let height = rows.reduce(0) { $0 + $1.height } + spacing * CGFloat(max(rows.count - 1, 0))
        let used = rows.map(\.width).max() ?? 0
        return CGSize(width: proposal.width ?? used, height: height)
    }

    func placeSubviews(in bounds: CGRect, proposal: ProposedViewSize, subviews: Subviews, cache: inout ()) {
        var y = bounds.minY
        for row in arrange(subviews, width: bounds.width) {
            var x = bounds.minX
            for item in row.items {
                subviews[item.index].place(
                    at: CGPoint(x: x, y: y + (row.height - item.size.height) / 2),
                    proposal: ProposedViewSize(item.size)
                )
                x += item.size.width + spacing
            }
            y += row.height + spacing
        }
    }

    private struct Row {
        var items: [(index: Int, size: CGSize)] = []
        var width: CGFloat = 0
        var height: CGFloat = 0
    }

    private func arrange(_ subviews: Subviews, width: CGFloat) -> [Row] {
        var rows: [Row] = []
        var row = Row()
        for index in subviews.indices {
            var size = subviews[index].sizeThatFits(.unspecified)
            if size.width > width {
                size = subviews[index].sizeThatFits(ProposedViewSize(width: width, height: nil))
                size.width = min(size.width, width)
            }
            let needed = row.items.isEmpty ? size.width : row.width + spacing + size.width
            if needed > width, !row.items.isEmpty {
                rows.append(row)
                row = Row()
            }
            row.width = row.items.isEmpty ? size.width : row.width + spacing + size.width
            row.height = max(row.height, size.height)
            row.items.append((index, size))
        }
        if !row.items.isEmpty { rows.append(row) }
        return rows
    }
}

/// A Bot profile's "More" card: the pages a Mac serves for this Bot beyond
/// the glance, each one row that pushes it.
struct AidenBotProfileMoreCard: View {
    @Bindable var coordinator: AidenRemoteCoordinator
    let machine: String?
    let detail: AidenBotDetail
    /// "Allowed without asking", when this Mac serves it.
    let allowedSummary: String?
    let onAllowed: (() -> Void)?

    @Environment(\.aidenUIFontSize) private var uiFontSize
    @ScaledMetric(relativeTo: .body) private var iconPercent: CGFloat = 100

    private var server: AidenServer? { coordinator.botServer(on: machine) }

    var body: some View {
        if onAllowed != nil || server?.supportsBotOpenWork == true || server?.supportsBotPeers == true
            || server?.supportsBotRoutineModels == true || server?.supportsBotWatches == true
        {
            AidenSettingsSection("More") {
                if let onAllowed {
                    AidenSettingsRow(
                        icon: "checkmark.shield",
                        title: "Allowed without asking",
                        accessory: allowedSummary.map { .valueChevron("\($0)") } ?? .chevron,
                        action: onAllowed
                    )
                }
                if server?.supportsBotOpenWork == true {
                    link("Open work", icon: "checklist") {
                        AidenBotOpenWorkView(coordinator: coordinator, machine: machine, botID: detail.id)
                    }
                }
                if server?.supportsBotPeers == true {
                    link("Bot peers", icon: "bubble.left.and.bubble.right") {
                        AidenBotPeersView(
                            coordinator: coordinator, machine: machine, botID: detail.id, botName: detail.name)
                    }
                }
                if server?.supportsBotRoutineModels == true {
                    link("Routine models", icon: "slider.horizontal.3") {
                        AidenBotRoutineModelDirectoryView(coordinator: coordinator, machine: machine, botID: detail.id)
                    }
                }
                if server?.supportsBotWatches == true {
                    link("Watches", icon: "bell.badge") {
                        AidenBotWatchesView(coordinator: coordinator, machine: machine, botID: detail.id)
                    }
                }
            }
        }
    }

    private func link<Destination: View>(
        _ title: LocalizedStringKey,
        icon: String,
        @ViewBuilder destination: @escaping () -> Destination
    ) -> some View {
        NavigationLink(destination: destination) {
            AidenSettingsRow(icon: icon, title: title, accessory: .chevron)
        }
        .buttonStyle(AidenSettingsRowButtonStyle())
        // The link, not the row inside it, is the card's row.
        .aidenSeparatorInset(
            AidenSettingsTokens.separatorInset(
                iconColumn: AidenSettingsTokens.iconColumnWidth(uiFontSize: uiFontSize, percent: iconPercent)
            ))
    }
}

/// The Edit Bot field being typed in.
enum AidenBotProfileField: Hashable {
    case name
    case subtitle
}

/// Edit Bot's name and subtitle. Focus lives here, on the pushed page, so
/// leaving a field (for the other one, with Done, or with Back) saves it.
struct AidenBotIdentityFields: View {
    @Binding var name: String
    @Binding var subtitle: String
    /// The field being typed in, so a read of the Bot leaves its text alone.
    @Binding var editing: AidenBotProfileField?
    let isEnabled: Bool
    let onCommit: (AidenBotProfileField) -> Void

    @Environment(\.aidenPalette) private var palette
    @FocusState private var focused: AidenBotProfileField?

    var body: some View {
        VStack(spacing: 0) {
            TextField("Name", text: $name)
                .font(.title2.weight(.semibold))
                .multilineTextAlignment(.center)
                .focused($focused, equals: .name)
                .submitLabel(.done)
                .onSubmit { focused = nil }
                .padding(.vertical, 16)
                .padding(.horizontal, 16)
                .accessibilityLabel("Name")
            Divider().padding(.leading, 16)
            TextField("What it helps with", text: $subtitle)
                .multilineTextAlignment(.center)
                .foregroundStyle(palette.secondary)
                .focused($focused, equals: .subtitle)
                .submitLabel(.done)
                .onSubmit { focused = nil }
                .padding(.vertical, 14)
                .padding(.horizontal, 16)
                .accessibilityLabel("Subtitle")
        }
        .background(palette.raised, in: RoundedRectangle(cornerRadius: 20, style: .continuous))
        .disabled(!isEnabled)
        .onChange(of: focused) { oldValue, newValue in
            editing = newValue
            if let oldValue { onCommit(oldValue) }
        }
        // Leaving the page may end the edit without a focus change.
        .onDisappear {
            guard let field = editing else { return }
            editing = nil
            onCommit(field)
        }
    }
}

/// The Bot profile while its first read is on its way, in the page's own
/// shape: the face and name, the row of tiles, and card shells.
struct AidenBotProfileSkeletonView: View {
    let reduceMotion: Bool

    @Environment(\.aidenPalette) private var palette

    var body: some View {
        VStack(spacing: 0) {
            VStack(spacing: AidenSpacing.m) {
                block(width: 96, height: 96, radius: 48)
                VStack(spacing: AidenSpacing.s) {
                    block(width: 140, height: 22, radius: 11)
                    block(width: 190, height: 12, radius: 6)
                }
            }
            .padding(.top, AidenSpacing.xxl)
            .padding(.bottom, AidenSpacing.xl)
            VStack(alignment: .leading, spacing: AidenSpacing.xxl) {
                HStack(spacing: AidenSpacing.s) {
                    ForEach(0..<3, id: \.self) { _ in
                        block(width: nil, height: 72, radius: AidenRadius.control + 4)
                            .frame(maxWidth: .infinity)
                    }
                }
                shell(rows: 2)
                shell(rows: 1)
                shell(rows: 3)
            }
            .padding(.horizontal, AidenSpacing.l)
            .frame(maxWidth: AidenSettingsTokens.readableWidth)
        }
        .frame(maxWidth: .infinity, maxHeight: .infinity, alignment: .top)
        .background(AidenSettingsTokens.pageBackground(palette).ignoresSafeArea())
        .accessibilityElement(children: .ignore)
        .accessibilityLabel("Loading Bot")
    }

    private func block(width: CGFloat?, height: CGFloat, radius: CGFloat) -> some View {
        AidenBotSkeletonBlock(width: width, height: height, radius: radius, reduceMotion: reduceMotion)
    }

    /// A card with a caption bar above it, like the page's sections.
    private func shell(rows: Int) -> some View {
        VStack(alignment: .leading, spacing: AidenSpacing.s) {
            block(width: 72, height: 10, radius: 5)
                .padding(.horizontal, AidenSettingsTokens.rowHPadding)
            AidenGroupedCard {
                ForEach(0..<rows, id: \.self) { index in
                    AidenSkeletonRow(titleWidth: index.isMultiple(of: 2) ? 0.55 : 0.4, showsSubtitle: false)
                }
            }
        }
    }
}
