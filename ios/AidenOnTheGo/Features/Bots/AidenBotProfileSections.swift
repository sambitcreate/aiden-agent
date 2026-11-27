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
        AidenSettingsSection("Memory") {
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
                title: glance.chips.isEmpty && model.memory != nil ? "Nothing remembered yet" : "Manage memory",
                accessory: glance.more > 0 ? .valueChevron("\(glance.more) more") : .chevron,
                action: onManage
            )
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
            || server?.supportsBotRoutineModels == true || server?.supportsBotWatches == true {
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
                        AidenBotPeersView(coordinator: coordinator, machine: machine, botID: detail.id, botName: detail.name)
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
        .aidenSeparatorInset(AidenSettingsTokens.separatorInset(
            iconColumn: AidenSettingsTokens.iconColumnWidth(uiFontSize: uiFontSize, percent: iconPercent)
        ))
    }
}
