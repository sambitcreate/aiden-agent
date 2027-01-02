import SwiftUI

/// What a search found, by title: loaded chats, matched on the phone,
/// and Bots, matched by name on the phone or by what was said in their chat
/// on each connected machine. The search page (`AidenSearchPage`) shows it
/// under its field and scope bar; the field and the search's `.task` are
/// the page's.
struct AidenSearchResultsView: View {
    /// The shell's, so the query and what it found outlive a fold, which
    /// builds this view again.
    let model: AidenSearchModel
    let inboxStore: AidenUnifiedInboxStore
    /// Draws a Bot's avatar as the Bots list does, photo included.
    let coordinator: AidenRemoteCoordinator
    /// The page's search field. Dragging the results lets go of it.
    var searchIsFocused: FocusState<Bool>.Binding
    let onOpen: (AidenAppRoute) -> Void

    @Environment(\.aidenPalette) private var palette

    var body: some View {
        let chats = model.chats
        let bots = model.botResults
        let unsearched = unsearchedNote(model.unsearchedMachines)
        if chats.isEmpty && bots.isEmpty {
            emptyResults(note: unsearched)
        } else {
            results(chats: chats, bots: bots, note: unsearched)
        }
    }

    /// A state with no list scrolls like one, so all of it can be read at the
    /// largest text, and it leaves the keyboard the same way.
    private func scrolling<Content: View>(@ViewBuilder _ content: () -> Content) -> some View {
        ScrollView {
            content()
                .frame(maxWidth: .infinity)
                .padding(.top, AidenSpacing.xl)
        }
        .scrollBounceBehavior(.basedOnSize)
        .putsKeyboardAwayOnDrag(searchIsFocused: searchIsFocused)
    }

    // MARK: Results

    private func results(chats: [AidenUnifiedInboxRow], bots: [AidenSearchBotResult], note: String?) -> some View {
        let details = model.chatDetails()
        let roster = inboxStore.roster
        // With one computer a row is its title; with more, each says where it is.
        let namesMachines = roster.visible.count > 1
        let now = Date()
        return List {
            if !chats.isEmpty {
                let positions = AidenListCardPosition.positions(chats.map(\.id))
                Section {
                    ForEach(chats) { row in
                        let machine =
                            roster.searchMachineName(for: row.id.instanceId, else: details.machineName(for: row))
                            ?? String(localized: "Unknown computer")
                        Button {
                            open(row.route)
                        } label: {
                            AidenSearchTitleRow(
                                title: row.chatTitle,
                                detail: AidenSearchRowDetail.text(
                                    machine: namesMachines ? machine : nil,
                                    isOnline: row.isOnline
                                ),
                                time: row.chatUpdatedAt.map { AidenSearchTime.text(for: $0, now: now) },
                                hasSeparator: positions[row.id]?.roundsBottom == false
                            )
                        }
                        .buttonStyle(.plain)
                        .accessibilityLabel(
                            row.isOnline
                                ? String(localized: "\(row.chatTitle), chat on \(machine)")
                                : String(localized: "\(row.chatTitle), chat on \(machine), offline")
                        )
                        .aidenListCardRow(positions[row.id])
                    }
                } header: {
                    AidenListSectionHeader(title: String(localized: "Chats"))
                }
            }
            if !bots.isEmpty {
                let positions = AidenListCardPosition.positions(bots.map(\.id))
                Section {
                    ForEach(bots) { bot in
                        let machine = roster.searchMachineName(for: bot.id.instanceId, else: bot.machineName)
                        let botIsOnline = !roster.isOffline(bot.id.instanceId)
                        Button {
                            open(bot.route)
                        } label: {
                            AidenSearchTitleRow(
                                title: bot.name,
                                detail: AidenSearchRowDetail.text(
                                    machine: namesMachines ? machine : nil,
                                    isOnline: botIsOnline
                                ),
                                time: AidenSearchTime.text(for: bot.updatedAt, now: now),
                                hasSeparator: positions[bot.id]?.roundsBottom == false,
                                markWidth: 28
                            ) {
                                if let avatar = bot.avatar {
                                    AidenBotCanonicalAvatarView(
                                        coordinator: coordinator,
                                        machine: bot.id.instanceId,
                                        botID: bot.id.objectId,
                                        avatar: avatar,
                                        name: bot.name,
                                        size: 28
                                    )
                                } else {
                                    Image(AidenChromeSymbols.botsFill)
                                        .foregroundStyle(palette.secondary)
                                }
                            }
                        }
                        .buttonStyle(.plain)
                        .accessibilityLabel(
                            AidenSearchRowDetail.botLabel(
                                name: bot.name,
                                machine: machine,
                                matchedConversation: bot.matchedConversation,
                                isOnline: botIsOnline
                            )
                        )
                        .accessibilityValue(bot.preview ?? "")
                        .aidenListCardRow(positions[bot.id])
                    }
                } header: {
                    AidenListSectionHeader(title: String(localized: "Bots"))
                }
            }
            if model.isSearchingBots || note != nil {
                Section {
                    if model.isSearchingBots {
                        AidenChatListSkeleton(rowCount: 2, accessibilityText: "Searching Bots")
                            .listRowInsets(EdgeInsets())
                    }
                    if let note {
                        Text(note)
                            .font(.footnote)
                            .foregroundStyle(palette.secondary)
                    }
                }
                .listRowSeparator(.hidden)
                .listRowBackground(Color.clear)
            }
        }
        .listStyle(.plain)
        .listSectionSpacing(AidenSpacing.l)
        .scrollContentBackground(.hidden)
        .putsKeyboardAwayOnDrag(searchIsFocused: searchIsFocused)
        .foregroundStyle(palette.foreground)
    }

    private func emptyResults(note: String?) -> some View {
        scrolling {
            VStack(spacing: AidenSpacing.l) {
                if model.isSearchingBots {
                    // Results to come, not a spinner.
                    AidenChatListSkeleton(rowCount: 4, accessibilityText: "Searching Bots")
                        .padding(.horizontal, AidenSpacing.l)
                } else {
                    ContentUnavailableView(
                        "No results",
                        systemImage: "magnifyingglass",
                        description: Text(emptyDescription)
                    )
                }
                if let note {
                    Text(note)
                        .font(.footnote)
                        .foregroundStyle(palette.secondary)
                        .multilineTextAlignment(.center)
                        .padding(.horizontal, AidenSpacing.xxl)
                }
            }
        }
    }

    /// What the chosen scope covers, so "No results" isn't read as "nothing anywhere".
    private var emptyDescription: String {
        switch model.scope {
        case .chats:
            String(
                localized:
                    "Chats searches the titles of the chats Aiden has loaded. A chat that hasn’t loaded yet won’t appear here."
            )
        case .bots:
            String(localized: "Bots searches Bot names and Bot conversations on connected computers.")
        case .all, .files:
            String(
                localized:
                    "Search covers the chats Aiden has loaded and Bot conversations on connected computers. A chat that hasn’t loaded yet won’t appear here."
            )
        }
    }

    /// Says which machines' Bots weren't searched, so a missing result isn't read as "none".
    private func unsearchedNote(_ names: [String]) -> String? {
        guard !names.isEmpty else { return nil }
        let list = names.formatted(.list(type: .and))
        return String(localized: "Couldn’t search Bot conversations on \(list).")
    }

    private func open(_ route: AidenAppRoute) {
        if case .chat(let id) = route {
            inboxStore.homeModel(for: id.instanceId)?.markViewed(chatID: id.objectId)
        }
        onOpen(route)
    }
}

/// When a result last changed, as the concept writes it: "2h" today, the
/// weekday this week, then the date ("Oct 30").
enum AidenSearchTime {
    static func text(for date: Date, now: Date, calendar: Calendar = .current) -> String {
        let seconds = now.timeIntervalSince(date)
        if seconds < 24 * 60 * 60 {
            return AidenInboxDuration.text(since: date, now: now)
        }
        let days =
            calendar.dateComponents([.day], from: calendar.startOfDay(for: date), to: calendar.startOfDay(for: now)).day
            ?? 0
        var style: Date.FormatStyle
        if days < 7 {
            style = Date.FormatStyle().weekday(.abbreviated)
        } else if calendar.component(.year, from: date) == calendar.component(.year, from: now) {
            style = Date.FormatStyle().month(.abbreviated).day()
        } else {
            style = Date.FormatStyle().month(.abbreviated).day().year()
        }
        style.calendar = calendar
        style.timeZone = calendar.timeZone
        if let locale = calendar.locale { style.locale = locale }
        return date.formatted(style)
    }
}

/// The line under a result's title: its computer, when more than one is
/// shown, and "offline" when the result can't be reached. Nil for a result on
/// the only computer while it's up, which reads as the concept's bare title.
enum AidenSearchRowDetail {
    static func text(machine: String?, isOnline: Bool) -> String? {
        switch (machine, isOnline) {
        case (nil, true): nil
        case (nil, false): String(localized: "Offline")
        case (let machine?, true): machine
        case (let machine?, false): String(localized: "\(machine) · offline")
        }
    }

    /// What VoiceOver reads for a Bot result: the same machine and offline
    /// state the row shows, always naming the machine.
    static func botLabel(name: String, machine: String, matchedConversation: Bool, isOnline: Bool) -> String {
        switch (matchedConversation, isOnline) {
        case (true, true): String(localized: "\(name), Bot conversation on \(machine)")
        case (true, false): String(localized: "\(name), Bot conversation on \(machine), offline")
        case (false, true): String(localized: "\(name), Bot on \(machine)")
        case (false, false): String(localized: "\(name), Bot on \(machine), offline")
        }
    }
}

/// One search result: an optional mark, the title with where it lives under
/// it when that tells two apart, and when it last changed.
private struct AidenSearchTitleRow<Mark: View>: View {
    let title: String
    var detail: String?
    let time: String?
    /// An inset line under the row, between it and the next in its card.
    var hasSeparator = false
    /// How wide the leading mark is, so the line starts under the title.
    var markWidth: CGFloat = 0
    @ViewBuilder var mark: () -> Mark

    @Environment(\.aidenPalette) private var palette
    @ScaledMetric(relativeTo: .body) private var verticalPadding: CGFloat = 13

    var body: some View {
        HStack(spacing: AidenSpacing.m) {
            mark()
            VStack(alignment: .leading, spacing: 2) {
                Text(title)
                    .font(.body)
                    .foregroundStyle(palette.foreground)
                    .multilineTextAlignment(.leading)
                if let detail {
                    Text(detail)
                        .font(.footnote)
                        .foregroundStyle(palette.secondary)
                        .lineLimit(1)
                }
            }
            .frame(maxWidth: .infinity, alignment: .leading)
            if let time {
                Text(time)
                    .font(.subheadline)
                    .monospacedDigit()
                    .foregroundStyle(palette.secondary)
                    .lineLimit(1)
                    .fixedSize()
            }
        }
        .padding(.vertical, min(verticalPadding, 18))
        .padding(.horizontal, AidenSpacing.l)
        .frame(minHeight: 44)
        .overlay(alignment: .bottom) {
            if hasSeparator {
                Divider()
                    .padding(.leading, AidenSpacing.l + (markWidth > 0 ? markWidth + AidenSpacing.m : 0))
                    .padding(.trailing, AidenSpacing.l)
            }
        }
        .contentShape(Rectangle())
        .accessibilityElement(children: .ignore)
        .accessibilityAddTraits(.isButton)
    }
}

extension AidenSearchTitleRow where Mark == EmptyView {
    fileprivate init(title: String, detail: String?, time: String?, hasSeparator: Bool) {
        self.init(title: title, detail: detail, time: time, hasSeparator: hasSeparator) { EmptyView() }
    }
}

/// A chat on some machine: its title, then where it lives. Search results
/// and the Chats tab list chats with it.
struct AidenChatListRowView: View {
    let title: String
    let isOnline: Bool
    let machineName: String?
    let workspaceName: String?
    let chip: AidenMachineLabel?

    @Environment(\.aidenPalette) private var palette

    private var machine: String { machineName ?? String(localized: "Unknown computer") }

    private var subtitle: String {
        [workspaceName, machine, isOnline ? nil : String(localized: "offline")]
            .compactMap { $0 }
            .joined(separator: " · ")
    }

    var body: some View {
        AidenListRowLayout(isStacked: false, hasSummary: true) {
            AidenListRowGlyph(systemName: "bubble.left")
        } title: {
            Text(title)
                .font(.body)
                .foregroundStyle(palette.foreground)
                .multilineTextAlignment(.leading)
        } summary: {
            HStack(spacing: AidenSpacing.xs) {
                if let chip { AidenMachineChip(label: chip) }
                Text(subtitle)
                    .font(.subheadline)
                    .foregroundStyle(palette.secondary)
                    .lineLimit(1)
            }
        } trailing: {
            EmptyView()
        }
        .accessibilityElement(children: .ignore)
        .accessibilityAddTraits(.isButton)
        .accessibilityLabel(
            isOnline
                ? String(localized: "\(title), chat on \(machine)")
                : String(localized: "\(title), chat on \(machine), offline")
        )
    }
}

extension AidenUnifiedInboxRow {
    fileprivate var chatTitle: String {
        guard case .chat(let summary, _) = content else { return "" }
        return summary.title
    }

    fileprivate var chatUpdatedAt: Date? {
        guard case .chat(let summary, _) = content else { return nil }
        return summary.updatedAt
    }
}

extension View {
    /// Dragging the results lets go of the search field's focus, which puts the
    /// keyboard away and keeps the query.
    fileprivate func putsKeyboardAwayOnDrag(searchIsFocused: FocusState<Bool>.Binding) -> some View {
        scrollDismissesKeyboard(.immediately)
            .onScrollPhaseChange { _, phase in
                if phase == .interacting { searchIsFocused.wrappedValue = false }
            }
    }
}
