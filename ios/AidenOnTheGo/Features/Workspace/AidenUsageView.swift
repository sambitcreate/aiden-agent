import SwiftUI

/// Usage: one figure for this month (or the last 30 days on older computers),
/// its days as a heatmap, spend by Bot, and the most used models, for All
/// computers or one of them. All computers adds up each computer's own usage
/// on the phone; a computer that can't answer shows its last figures, marked,
/// and one with none is left out rather than counted as zero.
struct AidenUsagePage: View {
    @State private var model: AidenUsageOverviewModel
    @Environment(\.aidenPalette) private var palette
    @Environment(\.aidenReduceMotion) private var reduceMotion

    init(coordinator: AidenRemoteCoordinator) {
        _model = State(initialValue: AidenUsageOverviewModel(coordinator: coordinator))
    }

    /// The page's top, where picking a computer from the list goes back to.
    private static let topID = "usage-top"

    var body: some View {
        let readings = model.readings
        let overview = AidenUsageOverview.make(readings, window: model.window)
        let botSection = model.botSection
        ScrollViewReader { scroller in
            page(overview, readings: readings, botSection: botSection, scroller: scroller)
        }
        .animation(reduceMotion ? nil : .spring(duration: 0.3), value: overview)
        .animation(reduceMotion ? nil : .spring(duration: 0.3), value: botSection)
        .refreshable { await model.load(refresh: true) }
        .task(id: model.loadKey) { await model.load() }
    }

    private func page(
        _ overview: AidenUsageOverview,
        readings: [AidenUsageHostReading],
        botSection: AidenUsageBotSection,
        scroller: ScrollViewProxy
    ) -> some View {
        AidenLargeTitlePage("Usage") {
            if model.showsScopePicker {
                scopeMenu
                    .id(Self.topID)
            }
            if model.nothingShared {
                unavailable(
                    title: "Usage isn’t shared",
                    message: model.pickedMachine == nil
                        ? "None of your computers share usage with this phone."
                        : "This computer doesn’t share usage with this phone."
                )
            } else if !overview.hasFigures, !overview.isPlaceholder {
                emptyState(readings)
            } else {
                heroCard(overview, readings: readings)
                modelsSection(overview)
                AidenUsageByBotSection(section: botSection)
                if model.pickedMachine == nil, readings.count > 1 {
                    computersSection(readings, scroller: scroller)
                }
            }
        }
    }

    // MARK: Scope

    private func isSelected(_ scope: AidenMachineFilter) -> Binding<Bool> {
        Binding(
            get: { model.scope == scope || (scope == .all && model.pickedMachine == nil) },
            set: { if $0 { model.select(scope) } }
        )
    }

    private var scopeMenu: some View {
        Menu {
            Toggle(isOn: isSelected(.all)) {
                Text("All computers")
                Image(systemName: "square.stack.3d.up")
            }
            Divider()
            ForEach(model.machines) { machine in
                Toggle(isOn: isSelected(.machine(machine.id))) {
                    Text(verbatim: machine.name)
                    if let detail = machine.detail {
                        Text(detail)
                    }
                    Image(uiImage: machine.label.menuImage)
                        .renderingMode(.original)
                }
            }
        } label: {
            HStack(spacing: AidenSpacing.xs) {
                Group {
                    if let picked = model.pickedMachine {
                        Text(verbatim: picked.name)
                    } else {
                        Text("All computers")
                    }
                }
                .lineLimit(1)
                Image(systemName: "chevron.down")
                    .font(.caption.weight(.semibold))
                    .foregroundStyle(palette.secondary)
                    .accessibilityHidden(true)
            }
        }
        .menuStyle(.button)
        .buttonStyle(AidenCapsuleButtonStyle(kind: .soft))
        .accessibilityLabel("Computer")
        .accessibilityValue(model.pickedMachine?.name ?? String(localized: "All computers"))
        .accessibilityHint("Chooses whose usage this shows.")
    }

    // MARK: Hero

    /// This month's hosted cost leads when there is one; tokens then follow
    /// as a row. Otherwise tokens lead, as they always do over 30 days.
    private func heroCard(_ overview: AidenUsageOverview, readings: [AidenUsageHostReading]) -> some View {
        AidenGroupedCard(footer: heroFooter(readings, overview: overview)) {
            VStack(alignment: .leading, spacing: AidenSpacing.l) {
                if overview.leadsWithCost {
                    AidenStatHero(value: overview.formattedCost(), caption: "Hosted cost · this month")
                        .accessibilityLabel(Text("\(overview.formattedCost()) hosted cost, this month"))
                        .contentTransition(reduceMotion ? .identity : .numericText())
                        .accessibilityIdentifier("usage-hero-cost")
                } else {
                    AidenStatHero(
                        value: AidenUsagePresentation.compactTokenCount(overview.totalTokens),
                        caption: "Tokens · \(overview.windowPhrase)",
                        isPlaceholder: overview.isPlaceholder
                    )
                    .accessibilityLabel(
                        overview.isPlaceholder
                            ? Text("Tokens, \(overview.windowPhrase)")
                            : Text("\(overview.totalTokens.formatted()) tokens, \(overview.windowPhrase)")
                    )
                    .contentTransition(reduceMotion ? .identity : .numericText())
                    .accessibilityIdentifier("usage-hero-tokens")
                }
                AidenHeatmap(
                    days: overview.isPlaceholder ? Self.placeholderDays : overview.days,
                    columns: 10,
                    isPlaceholder: overview.isPlaceholder,
                    value: { Double($0.tokens) },
                    accessibilitySummary: overview.isPlaceholder
                        ? "Loading token activity"
                        : Self.verbatim(overview.heatmapSummary)
                )
            }
            .padding(.horizontal, AidenSettingsTokens.rowHPadding)
            .padding(.vertical, AidenSpacing.l)
            if overview.leadsWithCost {
                AidenSettingsRow(
                    title: "Tokens",
                    accessory: .value(Self.verbatim(AidenUsagePresentation.compactTokenCount(overview.totalTokens)))
                )
                .accessibilityIdentifier("usage-tokens-row")
            }
        }
    }

    /// Text that is already worded, passed where the kit takes a key.
    private static func verbatim(_ text: String) -> LocalizedStringKey { "\(text)" }

    private static let placeholderDays = (0..<AidenUsageOverview.dayCount).map {
        AidenUsageHeatmapDay(date: "placeholder-\($0)", tokens: 0)
    }

    /// Says when the figure leans on saved figures, or leaves a computer out.
    private func heroFooter(_ readings: [AidenUsageHostReading], overview: AidenUsageOverview) -> LocalizedStringKey? {
        let saved = readings.filter(\.showsSavedFigures).map(\.label.name)
        let left = readings.filter { !$0.isCounted && $0.phase != .loading && $0.phase != .notShared }.map(\.label.name)
        let savedText = saved.formatted(.list(type: .and))
        let leftText = left.formatted(.list(type: .and))
        var lines: [String] = []
        if !saved.isEmpty { lines.append(String(localized: "Last saved figures from \(savedText).")) }
        if !left.isEmpty { lines.append(String(localized: "\(leftText) not counted yet.")) }
        if overview.leadsWithCost, overview.unpricedHostedRequests > 0 {
            let count = overview.unpricedHostedRequests
            lines.append(count == 1
                ? String(localized: "1 hosted run has no listed price and isn’t in the cost.")
                : String(localized: "\(count.formatted()) hosted runs have no listed price and aren’t in the cost."))
        }
        return lines.isEmpty ? nil : Self.verbatim(lines.joined(separator: " "))
    }

    // MARK: Models

    @ViewBuilder
    private func modelsSection(_ overview: AidenUsageOverview) -> some View {
        AidenSettingsSection("Most used models") {
            if overview.isPlaceholder {
                ForEach(0..<AidenUsageOverview.topModelCount, id: \.self) { index in
                    AidenSkeletonRow(showsIcon: false, titleWidth: [0.5, 0.4, 0.3][index], showsSubtitle: false)
                }
            } else if overview.models.isEmpty {
                AidenSettingsRow(title: overview.window == .month ? "No runs this month" : "No runs in the last 30 days")
            } else {
                ForEach(overview.models) { row in
                    AidenSettingsRow(
                        title: "\(row.label)",
                        subtitle: row.detail.map(Self.verbatim),
                        accessory: .value(row.requests == 1 ? "1 run" : "\(row.requests.formatted()) runs")
                    )
                }
            }
        }
    }

    // MARK: Computers

    /// Each row narrows the page to that computer, as the dropdown does, and
    /// goes back to the top where the dropdown returns to All computers. It
    /// opens no page, so it draws no chevron.
    private func computersSection(_ readings: [AidenUsageHostReading], scroller: ScrollViewProxy) -> some View {
        AidenSettingsSection("Computers", footer: "Each computer reports only its own usage. This phone adds them up.") {
            ForEach(readings) { reading in
                AidenSettingsRow(
                    title: "\(reading.label.name)",
                    subtitle: reading.statusText.map(Self.verbatim),
                    accessory: reading.isCounted
                        ? .value(Self.verbatim(AidenUsagePresentation.compactTokenCount(reading.summary?.totals.tokens.total ?? 0)))
                        : .none,
                    action: {
                        model.select(.machine(reading.id))
                        withAnimation(reduceMotion ? nil : .spring(duration: 0.3)) {
                            scroller.scrollTo(Self.topID, anchor: .top)
                        }
                    }
                )
                .accessibilityHint("Shows only this computer’s usage.")
            }
        }
    }

    // MARK: Empty

    @ViewBuilder
    private func emptyState(_ readings: [AidenUsageHostReading]) -> some View {
        if readings.contains(where: { $0.phase == .failed }) {
            unavailable(
                title: "Usage couldn’t load",
                message: model.pickedMachine == nil
                    ? "Your computers didn’t return usage this time."
                    : "This computer didn’t return usage this time.",
                retry: true
            )
        } else {
            unavailable(
                title: "Usage unavailable",
                message: model.pickedMachine == nil
                    ? "Usage appears once one of your computers is reachable."
                    : "Usage appears once this computer is reachable."
            )
        }
    }

    private func unavailable(title: LocalizedStringKey, message: LocalizedStringKey, retry: Bool = false) -> some View {
        ContentUnavailableView {
            Label(title, systemImage: "chart.bar.xaxis")
        } description: {
            Text(message)
        } actions: {
            if retry {
                Button("Try again") { model.retry() }
                    .buttonStyle(AidenCapsuleButtonStyle(kind: .soft))
            }
        }
        .frame(maxWidth: .infinity)
        .padding(.top, AidenSpacing.xxl)
    }
}

extension AidenUsageHostReading {
    /// The line under a computer's name in the Computers list.
    var statusText: String? {
        switch (phase, summary != nil) {
        case (.answered, _): nil
        case (.loading, true): String(localized: "Updating")
        case (.loading, false): String(localized: "Loading")
        case (.offline, true): String(localized: "Offline · Last saved figures")
        case (.offline, false): String(localized: "Offline · Not counted")
        case (.failed, true): String(localized: "Didn’t answer · Last saved figures")
        case (.failed, false): String(localized: "Didn’t answer · Not counted")
        case (.notShared, _): String(localized: "Doesn’t share usage")
        }
    }
}

struct AidenUsageHeatmapDay: Identifiable, Equatable {
    let date: String
    let tokens: Int

    var id: String { date }
}

enum AidenUsagePresentation {
    static let dayFormatter: DateFormatter = {
        let formatter = DateFormatter()
        formatter.calendar = Calendar(identifier: .gregorian)
        formatter.locale = Locale(identifier: "en_US_POSIX")
        formatter.timeZone = TimeZone(secondsFromGMT: 0)
        formatter.dateFormat = "yyyy-MM-dd"
        return formatter
    }()

    static func ratio(_ value: Int, of total: Int) -> Double {
        guard total > 0 else { return 0 }
        return min(max(Double(value) / Double(total), 0), 1)
    }

    static func tokenCount(_ value: Int, locale: Locale = .current) -> String {
        value.formatted(.number.locale(locale).grouping(.automatic))
    }

    static func heatmapDays(for usage: AidenUsageSummary) -> [AidenUsageHeatmapDay] {
        let totalsByDate = Dictionary(uniqueKeysWithValues: usage.days.map { ($0.date, $0.tokens.total) })
        guard let start = dayFormatter.date(from: usage.startDate),
              let end = dayFormatter.date(from: usage.endDate),
              start <= end else {
            return usage.days.map { AidenUsageHeatmapDay(date: $0.date, tokens: $0.tokens.total) }
        }

        var calendar = Calendar(identifier: .gregorian)
        calendar.timeZone = TimeZone(secondsFromGMT: 0)!
        var date = start
        var result: [AidenUsageHeatmapDay] = []
        while date <= end, result.count < 366 {
            let key = dayFormatter.string(from: date)
            result.append(AidenUsageHeatmapDay(date: key, tokens: totalsByDate[key] ?? 0))
            guard let next = calendar.date(byAdding: .day, value: 1, to: date) else { break }
            date = next
        }
        return result
    }
}

