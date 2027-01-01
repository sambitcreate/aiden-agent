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
        // With one computer a row names its workspace; with more, it also names the computer.
        let namesMachines = roster.visible.count > 1
        let now = Date()
        return List {
            if !chats.isEmpty {
                Section {
                    ForEach(chats) { row in
                        let machine = roster.searchMachineName(for: row.id.instanceId, else: details.machineName(for: row))
                            ?? String(localized: "Unknown computer")
                        Button { open(row.route) } label: {
                            AidenTextRow(
                                title: row.chatTitle,
                                detail: AidenSearchRowDetail.text(
                                    workspace: details.workspaceName(for: row),
                                    machine: namesMachines ? machine : nil,
                                    isOnline: row.isOnline
                                ),
                                time: row.chatUpdatedAt.map { AidenSearchTime.text(for: $0, now: now) },
                                isDimmed: !row.isOnline,
                                leading: { EmptyView() },
                                trailing: { EmptyView() }
                            )
                        }
                        .buttonStyle(AidenTextRowButtonStyle())
                        .accessibilityLabel(
                            row.isOnline
                                ? String(localized: "\(row.chatTitle), chat on \(machine)")
                                : String(localized: "\(row.chatTitle), chat on \(machine), offline")
                        )
                        .aidenListRow()
                    }
                } header: {
                    AidenListSectionHeader(title: String(localized: "Chats"))
                }
            }
            if !bots.isEmpty {
                Section {
                    ForEach(bots) { bot in
                        let machine = roster.searchMachineName(for: bot.id.instanceId, else: bot.machineName)
                        let botIsOnline = !roster.isOffline(bot.id.instanceId)
                        let place = AidenSearchRowDetail.text(
                            machine: namesMachines ? machine : nil,
                            isOnline: botIsOnline
                        )
                        let detail = [place, bot.preview].compactMap { $0 }.joined(separator: " · ")
                        Button { open(bot.route) } label: {
                            AidenTextRow(
                                title: bot.name,
                                detail: detail.isEmpty ? nil : detail,
                                time: AidenSearchTime.text(for: bot.updatedAt, now: now),
                                isDimmed: !botIsOnline,
                                leading: {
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
                                            .frame(width: 28, height: 28)
                                    }
                                },
                                trailing: { EmptyView() }
                            )
                        }
                        .buttonStyle(AidenTextRowButtonStyle())
                        .accessibilityLabel(AidenSearchRowDetail.botLabel(
                            name: bot.name,
                            machine: machine,
                            matchedConversation: bot.matchedConversation,
                            isOnline: botIsOnline
                        ))
                        .accessibilityValue(bot.preview ?? "")
                        .aidenListRow()
                    }
                } header: {
                    AidenListSectionHeader(title: String(localized: "Bots"))
                }
            }
            Section {
                if model.isSearchingBots {
                    AidenChatListSkeleton(rowCount: 2, accessibilityText: "Searching Bots")
                        .listRowInsets(EdgeInsets())
                }
                if let note {
                    Text(note)
                        .aidenType(.footnote)
                        .foregroundStyle(palette.secondary)
                        .listRowInsets(EdgeInsets(
                            top: AidenSpacing.s,
                            leading: AidenSpacing.xl,
                            bottom: AidenSpacing.xs,
                            trailing: AidenSpacing.xl
                        ))
                }
                Text(emptyDescription)
                    .aidenType(.footnote)
                    .foregroundStyle(palette.secondary)
                    .listRowInsets(EdgeInsets(
                        top: AidenSpacing.s,
                        leading: AidenSpacing.xl,
                        bottom: AidenSpacing.l,
                        trailing: AidenSpacing.xl
                    ))
            }
            .listRowSeparator(.hidden)
            .listRowBackground(Color.clear)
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
                    AidenPlainNotice("No results", message: emptyDescription)
                }
                if let note {
                    Text(note)
                        .aidenType(.footnote)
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
            String(localized: "Chats searches the titles of the chats Aiden has loaded. A chat that hasn’t loaded yet won’t appear here.")
        case .bots:
            String(localized: "Bots searches Bot names and Bot conversations on connected computers.")
        case .all, .files:
            String(localized: "Search covers the chats Aiden has loaded and Bot conversations on connected computers. A chat that hasn’t loaded yet won’t appear here.")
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
        let days = calendar.dateComponents([.day], from: calendar.startOfDay(for: date), to: calendar.startOfDay(for: now)).day ?? 0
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

/// The line under a result's title: its workspace, its computer when more than
/// one is shown, and "offline" when the result can't be reached. Nil for a
/// result with no workspace on the only computer while it's up.
enum AidenSearchRowDetail {
    static func text(workspace: String? = nil, machine: String?, isOnline: Bool) -> String? {
        let trimmedWorkspace = workspace?.trimmingCharacters(in: .whitespacesAndNewlines)
        let parts = [
            trimmedWorkspace?.isEmpty == false ? trimmedWorkspace : nil,
            machine,
        ].compactMap { $0 }
        switch (parts.isEmpty, isOnline) {
        case (true, true): return nil
        case (true, false): return String(localized: "Offline")
        case (false, true): return parts.joined(separator: " · ")
        case (false, false):
            let place = parts.joined(separator: " · ")
            return String(localized: "\(place) · offline")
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

private extension AidenUnifiedInboxRow {
    var chatTitle: String {
        guard case .chat(let summary, _) = content else { return "" }
        return summary.title
    }

    var chatUpdatedAt: Date? {
        guard case .chat(let summary, _) = content else { return nil }
        return summary.updatedAt
    }
}

private extension View {
    /// Dragging the results lets go of the search field's focus, which puts the
    /// keyboard away interactively and keeps the query.
    func putsKeyboardAwayOnDrag(searchIsFocused: FocusState<Bool>.Binding) -> some View {
        scrollDismissesKeyboard(.interactively)
            .onScrollPhaseChange { _, phase in
                if phase == .interacting { searchIsFocused.wrappedValue = false }
            }
    }
}
