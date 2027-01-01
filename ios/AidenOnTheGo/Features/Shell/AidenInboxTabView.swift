import SwiftUI

/// What a row can be asked to do. Mirrors `AidenInboxRowOffer`, plus Delete,
/// which every row offers.
enum AidenInboxRowAction: Equatable {
    case markRead, done, snooze(AidenSnoozeOption), wake, undone, delete
}

extension AidenInboxRowActions {
    /// Done and Unsnooze act at once. Snooze goes through `chooseSnooze`, which
    /// asks until when and comes back as `.snooze`.
    init(
        offer: AidenInboxRowOffer,
        perform: @escaping (AidenInboxRowAction) -> Void,
        chooseSnooze: @escaping () -> Void
    ) {
        self.init(offer: offer, markRead: { perform(.markRead) }, triage: { _ in }, snooze: chooseSnooze)
        done = offer.undone ? { perform(.undone) } : offer.done ? { perform(.done) } : nil
        snooze = offer.wake ? { perform(.wake) } : offer.snooze ? chooseSnooze : nil
    }
}

/// Every machine's chats in one list: Needs you, Updates, Earlier. Running chats
/// aren't listed here, because the accessory owns them, unless they have to make
/// their home here (`AidenRunningHome`). Then they're the first row.
struct AidenInboxTabView: View {
    let inbox: AidenUnifiedInbox
    var state = AidenInboxListState.rows
    var runningHome = AidenRunningHome.accessory
    var refreshFailed = false
    var moreChats = AidenInboxMoreChats.none
    var roster = AidenMachineRoster()
    var filter = Binding.constant(AidenMachineFilter.all)
    var hasNoComputers = false
    var onAddComputer: (() -> Void)? = nil
    /// A chat row opens its chat, a Bot row its Bot.
    let onOpen: (AidenAppRoute) -> Void
    let onAction: (AidenInboxRowAction, AidenHostObjectID) -> Void
    var onRefresh: () async -> Void = {}
    var onRetry: () -> Void = {}
    var onShowAllEarlier: () -> Void = {}
    var onLoadMore: () -> Void = {}
    /// The shell's, so a deleted chat's screen closes. Without one, Delete is a row action.
    var onDelete: ((AidenHostObjectID) -> Void)? = nil
    var onReconnect: (String) -> Void = { _ in }
    /// Nil where the page's header has Catch up.
    var onCatchUp: (() -> Void)? = {}
    var onShowRunning: () -> Void = {}
    /// The route the detail beside the list shows, so its row reads as chosen.
    /// Nil on a stack, where the list is never beside a chat.
    var selection: AidenAppRoute? = nil
    /// All, Needs you, Done or Snoozed over the list beside a chat (iPad).
    /// Nil at compact width, which shows the Needs you page and Put away rows.
    var segment: Binding<AidenInboxSegment>? = nil
    /// Fixed segment for a pushed Put away page (Snoozed or Done).
    var lockedSegment: AidenInboxSegment? = nil
    /// Compact Inbox root leads with its own large "Needs you" title.
    var showsPageTitle = false
    /// Opens the pushed Snoozed or Done page from Put away at compact width.
    var onOpenPutAway: ((AidenInboxSegment) -> Void)? = nil
    /// For drawing a Bot row's canonical avatar photo when available.
    var coordinator: AidenRemoteCoordinator? = nil
    /// Reads and answers the prompts Needs you rows wait on, as cards in
    /// place. Nil keeps those rows plain.
    var prompts: AidenPendingPromptLoader? = nil

    @Environment(\.aidenPalette) private var palette
    @Environment(\.aidenReduceMotion) private var reduceMotion
    @Environment(\.aidenOfflineNotices) private var offlineNotices
    @State private var snoozeCandidate: AidenHostObjectID?
    @State private var deleteCandidate: AidenHostObjectID?

    /// Rows answered from their card: they stop counting as needing the
    /// person before their machine's next list catches up, and count again
    /// once it lists a newer version of them.
    private var answered: Set<AidenHostObjectID> { inbox.answeredRows(prompts?.answeredVersions ?? [:]) }

    /// Done is offered only while a listed machine takes it.
    private var shownSegment: AidenInboxSegment {
        if let lockedSegment { return lockedSegment }
        let chosen = segment?.wrappedValue ?? .all
        return inbox.segments.contains(chosen) ? chosen : .all
    }

    /// The segments show over a list that has, or may yet have, rows.
    private var showsSegments: Bool {
        switch state {
        case .rows, .loading, .caughtUp: true
        case .noChats, .offline, .failed, .allHidden: false
        }
    }

    private var showsPutAwaySection: Bool {
        lockedSegment == nil
            && segment == nil
            && inbox.supportsTriage
            && (!inbox.snoozed.isEmpty || !inbox.done.isEmpty)
    }

    private var hasNonNeedsYouContent: Bool {
        !inbox.updates.isEmpty || !inbox.earlier.isEmpty || showsPutAwaySection
            || (runningHome == .inboxRow && !inbox.running.isEmpty)
    }

    var body: some View {
        let sections = inbox.sections(for: shownSegment)
        let rowIDs = sections.flatMap { $0.rows.map(\.id) }
        List {
            if showsPageTitle, !hasNoComputers {
                pageTitleRow
            }
            machineRows
            if let segment, lockedSegment == nil, showsSegments { segmentRow(segment) }
            if refreshFailed { refreshErrorRow }
            if shownSegment == .all, runningHome == .inboxRow, !inbox.running.isEmpty { runningRow }
            if state == .loading {
                AidenChatListSkeleton(rowCount: 6, accessibilityText: "Loading Inbox")
                    .listRowInsets(EdgeInsets())
                    .listRowSeparator(.hidden)
                    .listRowBackground(palette.canvas)
            }
            ForEach(sections) { part in
                section(part, hidesHeader: showsPageTitle && part.kind == .needsYou) {
                    if part.kind == .earlier, inbox.earlierOverflow > 0 { showMoreRow }
                }
            }
            if shownSegment != .needsYou, moreChats != .none { moreChatsRow }
            if showsPutAwaySection { putAwaySection }
        }
        .listStyle(.plain)
        .listSectionSpacing(AidenSpacing.l)
        .aidenKeepsListScroll()
        .scrollContentBackground(.hidden)
        .background(palette.canvas.ignoresSafeArea())
        .aidenAnimation(.change, value: rowIDs)
        .overlay { emptyState }
        .refreshable { await onRefresh() }
        .confirmationDialog(
            "Snooze until",
            isPresented: Binding(
                get: { snoozeCandidate != nil },
                set: { if !$0 { snoozeCandidate = nil } }
            ),
            titleVisibility: .visible,
            presenting: snoozeCandidate
        ) { id in
            ForEach(AidenSnoozeOption.options(now: Date())) { option in
                Button(option.label) { onAction(.snooze(option), id) }
            }
            Button("Cancel", role: .cancel) {}
        }
        .confirmationDialog(
            "Delete this chat?",
            isPresented: Binding(
                get: { deleteCandidate != nil },
                set: { if !$0 { deleteCandidate = nil } }
            ),
            titleVisibility: .visible,
            presenting: deleteCandidate
        ) { id in
            Button("Delete chat", role: .destructive) {
                if let onDelete { onDelete(id) } else { onAction(.delete, id) }
            }
            Button("Cancel", role: .cancel) {}
        } message: { _ in
            Text("This permanently removes the chat from its computer.")
        }
    }

    @ViewBuilder
    private var pageTitleRow: some View {
        VStack(alignment: .leading, spacing: AidenSpacing.xs) {
            Text("Needs you")
                .aidenType(.pageTitle)
                .foregroundStyle(palette.foreground)
                .accessibilityAddTraits(.isHeader)
                .accessibilityIdentifier("aiden.inbox.title")
            if inbox.needsYou.isEmpty, hasNonNeedsYouContent {
                Text("Nothing needs you")
                    .aidenType(.control)
                    .foregroundStyle(palette.secondary)
            }
        }
        .frame(maxWidth: .infinity, alignment: .leading)
        .padding(.bottom, AidenSpacing.xs)
        .listRowInsets(EdgeInsets(top: 0, leading: AidenSpacing.xl, bottom: 0, trailing: AidenSpacing.xl))
        .listRowSeparator(.hidden)
        .listRowBackground(palette.canvas)
    }

    @ViewBuilder
    private var putAwaySection: some View {
        Section {
            if !inbox.snoozed.isEmpty {
                putAwayRow(
                    title: String(localized: "Snoozed"),
                    count: inbox.snoozed.count,
                    identifier: "aiden.inbox.snoozed"
                ) {
                    onOpenPutAway?(.snoozed)
                }
            }
            if !inbox.done.isEmpty {
                putAwayRow(
                    title: String(localized: "Done"),
                    count: inbox.done.count,
                    identifier: "aiden.inbox.done"
                ) {
                    onOpenPutAway?(.done)
                }
            }
        } header: {
            AidenListSectionHeader(title: String(localized: "Put away"))
                .textCase(nil)
        }
        .listSectionSeparator(.hidden)
    }

    private func putAwayRow(title: String, count: Int, identifier: String, action: @escaping () -> Void) -> some View {
        Button(action: action) {
            AidenTextRow(title: title, time: "\(count)", trailing: { AidenDisclosureMark() })
        }
        .buttonStyle(AidenTextRowButtonStyle())
        .accessibilityIdentifier(identifier)
        .aidenListRow()
    }

    @ViewBuilder
    private func section(
        _ part: AidenInboxListSection,
        hidesHeader: Bool = false,
        @ViewBuilder footer: () -> some View = { EmptyView() }
    ) -> some View {
        let rows = part.rows
        if !rows.isEmpty {
            let section = part.inboxSection ?? .earlier
            Section {
                ForEach(rows) { row in
                    if let prompts, part.kind == .needsYou, let summary = AidenPendingPromptLoader.asks(row) {
                        AidenInboxPromptRow(
                            row: row,
                            summary: summary,
                            workspaceName: row.workspaceName,
                            computerName: roster.visible.count > 1 ? roster.labels[row.id.instanceId]?.name : nil,
                            loader: prompts,
                            open: { onOpen(row.route) }
                        ) {
                            listRow(row, in: section)
                        }
                    } else {
                        listRow(row, in: section)
                    }
                }
                footer()
            } header: {
                if !hidesHeader {
                    Group {
                        if let inboxSection = part.inboxSection {
                            let handled = part.kind == .needsYou ? answered : []
                            AidenInboxSectionHeader(
                                section: inboxSection,
                                count: rows.count - rows.lazy.filter { handled.contains($0.id) }.count,
                                palette: palette
                            )
                        } else {
                            AidenListSectionHeader(title: part.title, count: rows.count)
                        }
                    }
                    .textCase(nil)
                }
            }
            .listSectionSeparator(.hidden)
        }
    }

    private func segmentRow(_ segment: Binding<AidenInboxSegment>) -> some View {
        let count = inbox.needsYouCount(excluding: answered)
        let shown = shownSegment
        return AidenPillSegmentedControl(
            selection: Binding(get: { shown }, set: { segment.wrappedValue = $0 }),
            options: inbox.segments,
            accessibilityLabel: "Show"
        ) { option in
            "\(option.title(needsYouCount: count))"
        }
        .accessibilityIdentifier("aiden.inbox-segments")
        .listRowInsets(EdgeInsets(top: AidenSpacing.xs, leading: AidenSpacing.xl, bottom: AidenSpacing.s, trailing: AidenSpacing.xl))
        .listRowSeparator(.hidden)
        .listRowBackground(palette.canvas)
    }

    @ViewBuilder
    private func listRow(_ row: AidenUnifiedInboxRow, in section: AidenInboxSection) -> some View {
        switch row.content {
        case .chat(let summary, let placement):
            let actions = AidenInboxRowActions(
                offer: row.offer,
                perform: { onAction($0, row.id) },
                chooseSnooze: { snoozeCandidate = row.id }
            )
            AidenInboxListRow(
                row: AidenInboxProjection.Row(summary: summary, placement: placement),
                section: row.isPinned ? .pinned : section,
                workspaceName: row.workspaceName,
                palette: palette,
                actions: actions,
                isPinned: row.isPinned,
                machine: roster.rowChip(for: row.id.instanceId, filter: filter.wrappedValue),
                isDimmed: roster.isOffline(row.id.instanceId),
                isSelected: selection?.screen == row.route,
                scrollRow: row.id,
                open: { onOpen(row.route) }
            )
            .contextMenu { contextMenu(for: row, actions: actions) }
            .accessibilityActions {
                if row.isOnline {
                    Button("Delete chat") { deleteCandidate = row.id }
                }
            }
        case .bot(let bot):
            // No Bot triage exists, so a Bot row has no swipes and no menu.
            Button { onOpen(row.route) } label: {
                AidenInboxBotRowView(
                    bot: bot,
                    palette: palette,
                    coordinator: coordinator,
                    instanceId: row.id.instanceId,
                    machine: roster.rowChip(for: row.id.instanceId, filter: filter.wrappedValue),
                    isDimmed: roster.isOffline(row.id.instanceId)
                )
                .aidenListScrollRow(row.id)
            }
            .buttonStyle(AidenTextRowButtonStyle())
            .accessibilityAddTraits(selection?.screen == row.route ? .isSelected : [])
            .aidenListRow(isSelected: selection?.screen == row.route)
        }
    }

    /// The same actions as the swipes, with Snooze's choices one level in.
    @ViewBuilder
    private func contextMenu(for row: AidenUnifiedInboxRow, actions: AidenInboxRowActions) -> some View {
        if let markRead = actions.markRead {
            Button("Mark read", systemImage: "envelope.open", action: markRead)
        }
        if let done = actions.done {
            Button(actions.doneLabel, systemImage: "checkmark.circle", action: done)
        }
        if row.offer.snooze {
            Menu("Snooze", systemImage: "clock") {
                ForEach(AidenSnoozeOption.options(now: Date())) { option in
                    Button(option.label) { onAction(.snooze(option), row.id) }
                }
            }
        } else if let wake = actions.snooze {
            Button(actions.snoozeLabel, systemImage: "clock", action: wake)
        }
        Button("Delete", systemImage: "trash", role: .destructive) { deleteCandidate = row.id }
            .disabled(!row.isOnline)
    }

    private var runningRow: some View {
        // Its chat, or one of them, is the one beside the list.
        let holdsSelection = inbox.running.contains { $0.route == selection }
        return AidenRunningAccessory(rows: inbox.running, onOpen: onOpen, onShowAll: onShowRunning)
            .accessibilityAddTraits(holdsSelection ? .isSelected : [])
            .aidenListRow(isSelected: holdsSelection)
    }

    /// The filter strip, then a row for each offline machine the filter shows.
    @ViewBuilder
    private var machineRows: some View {
        if roster.showsStrip {
            AidenMachineStrip(labels: roster.visible, offline: roster.offlineIDs, filter: filter)
                .listRowInsets(EdgeInsets(top: AidenSpacing.xs, leading: 0, bottom: AidenSpacing.xs, trailing: 0))
                .listRowSeparator(.hidden)
                .listRowBackground(palette.canvas)
        }
        let offline = roster.offlineRows(under: filter.wrappedValue)
        ForEach(offlineNotices?.shown(offline) ?? offline) { machine in
            AidenMachineOfflineRow(
                label: machine.label,
                lastSeen: machine.lastSeen,
                isReconnecting: machine.isReconnecting,
                onReconnect: { onReconnect(machine.id) },
                onDismiss: offlineNotices.map { notices in
                    {
                        withAidenMotion(.change, reduceMotion: reduceMotion) {
                            notices.dismiss(machine.id)
                        }
                    }
                }
            )
            .listRowInsets(EdgeInsets(top: AidenSpacing.xs, leading: AidenSpacing.xl, bottom: AidenSpacing.xs, trailing: AidenSpacing.xl))
            .listRowSeparator(.hidden)
            .listRowBackground(palette.canvas)
        }
    }

    private var showMoreRow: some View {
        Button(action: onShowAllEarlier) {
            Text("Show \(inbox.earlierOverflow) more")
                .font(.subheadline.weight(.medium))
                .foregroundStyle(palette.secondary)
                .frame(maxWidth: .infinity, minHeight: 40, alignment: .leading)
                .padding(.leading, AidenSpacing.xxl)
        }
        .buttonStyle(.plain)
        .listRowInsets(EdgeInsets(top: 0, leading: AidenSpacing.l, bottom: 0, trailing: AidenSpacing.m))
        .listRowSeparator(.hidden)
        .listRowBackground(palette.canvas)
    }

    /// A read that failed over saved rows: say so above them, keep them.
    private var refreshErrorRow: some View {
        HStack(spacing: 12) {
            Image(systemName: "exclamationmark.arrow.triangle.2.circlepath")
                .foregroundStyle(palette.warning)
                .accessibilityHidden(true)
            Text("Couldn’t refresh chats.")
                .foregroundStyle(palette.secondary)
            Spacer(minLength: 8)
            Button("Try again", action: onRetry)
                .font(.subheadline.weight(.semibold))
        }
        .font(.subheadline)
        .frame(minHeight: 44)
        .accessibilityElement(children: .contain)
        .listRowInsets(EdgeInsets(top: 0, leading: AidenSpacing.xl, bottom: 0, trailing: AidenSpacing.xl))
        .listRowSeparator(.hidden)
        .listRowBackground(palette.canvas)
    }

    @ViewBuilder
    private var moreChatsRow: some View {
        Group {
            switch moreChats {
            case .none:
                EmptyView()
            case .loading:
                AidenChatListSkeleton(rowCount: 2, accessibilityText: "Loading more chats")
            case .failed(let message):
                VStack(spacing: 8) {
                    Text("More chats couldn’t load")
                        .font(.subheadline.weight(.semibold))
                        .foregroundStyle(palette.foreground)
                    Text(message)
                        .font(.caption)
                        .foregroundStyle(palette.secondary)
                        .lineLimit(2)
                    Button("Try again", action: onLoadMore)
                        .font(.subheadline.weight(.semibold))
                }
                .frame(maxWidth: .infinity, minHeight: 44)
            case .available:
                Button("Load more chats", action: onLoadMore)
                    .font(.subheadline.weight(.semibold))
                    .foregroundStyle(palette.secondary)
                    .frame(maxWidth: .infinity, minHeight: 44)
            }
        }
        .listRowInsets(EdgeInsets(top: 8, leading: 24, bottom: 8, trailing: 24))
        .listRowSeparator(.hidden)
        .listRowBackground(palette.canvas)
    }

    /// Over the list, not in it, so it centres and pull to refresh still works.
    @ViewBuilder
    private var emptyState: some View {
        if hasNoComputers, let onAddComputer {
            AidenNoComputersEmptyView(surface: .inbox, onAddComputer: onAddComputer)
        } else {
            switch state {
            case .rows where shownSegment == .needsYou, .caughtUp where shownSegment == .needsYou:
                if inbox.needsYou.isEmpty {
                    AidenPlainNotice(
                        "Nothing needs you",
                        message: String(localized: "Approvals and questions show up here.")
                    )
                }
            case .rows where shownSegment == .done, .caughtUp where shownSegment == .done:
                if inbox.done.isEmpty {
                    AidenPlainNotice(
                        "Nothing marked Done",
                        message: String(localized: "Chats you mark Done stay here for a while.")
                    )
                }
            case .rows where shownSegment == .snoozed, .caughtUp where shownSegment == .snoozed:
                if inbox.snoozed.isEmpty {
                    AidenPlainNotice(
                        "Nothing snoozed",
                        message: String(localized: "Chats you snooze stay here until they wake.")
                    )
                }
            case .rows where runningHome.leavesListEmpty(inbox) && !showsPutAwaySection:
                AidenPlainNotice(
                    "Nothing needs you yet",
                    message: String(localized: "Running chats are above the tab bar until they finish or need you.")
                )
            case .rows, .loading:
                EmptyView()
            case .caughtUp:
                if !showsPutAwaySection {
                    AidenPlainNotice(
                        "All caught up",
                        message: String(localized: "Chats that need you or have news show up here.")
                    )
                }
            case .noChats:
                AidenPlainNotice(
                    "No chats yet",
                    message: String(localized: "Start a new chat to begin.")
                )
            case .offline(let machines):
                unavailable(
                    machines == 1 ? "Can’t reach your computer" : "Can’t reach your computers",
                    description: String(localized: "Saved chats appear here after this phone has connected once.")
                )
            case .failed(let message):
                unavailable("Chats unavailable", description: message)
            case .allHidden:
                AidenPlainNotice(
                    "Every computer is hidden",
                    message: String(localized: "Turn off Hide from Inbox on a computer to see its chats here.")
                )
            }
        }
    }

    private func unavailable(_ title: LocalizedStringKey, description: String) -> some View {
        AidenPlainNotice(title, message: description) {
            Button("Try again", action: onRetry)
                .buttonStyle(AidenCapsuleButtonStyle(kind: .soft))
        }
    }
}

/// Catch up, in the Inbox's header while a chat waits on the person. It reads
/// the counts itself, so they redraw it and not the header's page.
struct AidenCatchUpButton: View {
    let store: AidenUnifiedInboxStore
    let action: () -> Void

    @Environment(\.aidenReduceMotion) private var reduceMotion

    private var count: Int {
        let answered = store.inbox.answeredRows(store.answeredPrompts)
        return AidenCatchUpQueue(rows: store.inbox.needsYou.filter { !answered.contains($0.id) }).count
    }

    var body: some View {
        let count = count
        ZStack {
            if count > 0 {
                Button("Catch up", action: action)
                    .buttonStyle(AidenChromeTextButtonStyle())
                    .accessibilityLabel("Catch up, \(AidenAppTab.chats.accessibilityCount(needsYou: count) ?? "")")
                    .accessibilityInputLabels(["Catch up"])
                    .accessibilityIdentifier("aiden.catch-up")
                    .transition(.opacity)
            }
        }
        .animation(AidenMotion.fade.animation(reduceMotion: reduceMotion), value: count > 0)
    }
}

/// The Inbox tab's root: the list, fed by the store, and the banner over it.
struct AidenInboxTabRootView: View {
    private struct NoticeTiming: Hashable {
        let id: UUID
        let voiceOver: Bool
    }

    let store: AidenUnifiedInboxStore
    var coordinator: AidenRemoteCoordinator? = nil
    var runningHome = AidenRunningHome.accessory
    var hasNoComputers = false
    var onAddComputer: (() -> Void)? = nil
    let onOpen: (AidenAppRoute) -> Void
    var onDelete: ((AidenHostObjectID) -> Void)? = nil
    var onOpenMachines: () -> Void = {}
    var onCatchUp: (() -> Void)? = {}
    var onShowRunning: () -> Void = {}
    var onOpenPutAway: ((AidenInboxSegment) -> Void)? = nil
    /// Shell's active haptic scope for prompt answers and rollbacks.
    var hapticScope: UUID? = nil
    var selection: AidenAppRoute? = nil
    /// The machine count in the toolbar.
    var showsMachineStatus = true
    /// Beside the list (iPad) shows the All / Needs you / Done segment filter;
    /// compact width leads with the "Needs you" page title and Put away rows.
    var showsSegments = true
    /// Fixed segment when pushed as a Put away page (Snoozed or Done).
    var lockedSegment: AidenInboxSegment? = nil

    @Environment(\.accessibilityVoiceOverEnabled) private var voiceOverEnabled
    @Environment(\.aidenPalette) private var palette
    @Environment(\.aidenReduceMotion) private var reduceMotion
    /// The banner VoiceOver last heard, so one shown again isn't announced twice.
    @State private var announcedNoticeID: UUID?
    @State private var segment = AidenInboxSegment.all
    /// Made when the list first shows, so a tab never shown reads nothing.
    @State private var prompts: AidenPendingPromptLoader?

    var body: some View {
        AidenInboxTabView(
            inbox: store.inbox,
            state: store.listState,
            runningHome: runningHome,
            refreshFailed: store.refreshFailed,
            moreChats: store.moreChats,
            roster: store.roster,
            filter: Binding(get: { store.inboxFilter }, set: { store.filter = $0 }),
            hasNoComputers: hasNoComputers,
            onAddComputer: onAddComputer,
            onOpen: onOpen,
            onAction: { action, id in
                Task { await store.perform(action, on: id) }
            },
            onRefresh: { await store.refreshAll() },
            onRetry: { Task { await store.retry() } },
            onShowAllEarlier: { store.showsAllEarlier = true },
            onLoadMore: { Task { await store.loadMoreChats() } },
            onDelete: onDelete,
            onReconnect: { store.reconnect($0) },
            onCatchUp: onCatchUp,
            onShowRunning: onShowRunning,
            selection: selection,
            segment: showsSegments && lockedSegment == nil ? $segment : nil,
            lockedSegment: lockedSegment,
            showsPageTitle: !showsSegments && lockedSegment == nil,
            onOpenPutAway: onOpenPutAway,
            coordinator: coordinator,
            prompts: lockedSegment == nil ? prompts : nil
        )
        .onAppear {
            if lockedSegment == nil, prompts == nil {
                let loader = AidenPendingPromptLoader(source: .live(store))
                loader.onHaptic = { [coordinator, hapticScope] event, key in
                    guard let coordinator, let hapticScope else { return }
                    coordinator.haptics.play(event, scope: hapticScope, dedupeKey: key)
                }
                prompts = loader
            }
        }
        .onDisappear { prompts?.stopReading() }
        .onChange(of: store.inbox.needsYou.map(\.id)) { _, ids in prompts?.retain(Set(ids)) }
        // Initially too: a list made again starts with its own answers, not
        // the ones an earlier list left in the store.
        .onChange(of: prompts?.answeredVersions ?? [:], initial: true) { _, versions in
            store.setAnsweredPrompts(versions)
        }
        .navigationTitle(navigationTitle)
        .toolbar {
            if showsMachineStatus {
                ToolbarItem(placement: .topBarLeading) {
                    AidenHostStatusItem(online: store.roster.online, total: store.roster.total, onOpen: onOpenMachines)
                }
            }
        }
        .overlay(alignment: .top) { noticeBanner }
        .aidenAnimation(.change, value: store.notice)
        .aidenTabTask(id: 0) {
            // Snoozes wake and Earlier ages out on this phone's clock.
            while !Task.isCancelled {
                store.refreshClock()
                try? await Task.sleep(for: .seconds(30))
            }
        }
    }

    private var navigationTitle: String {
        switch lockedSegment {
        case .snoozed: String(localized: "Snoozed")
        case .done: String(localized: "Done")
        default: String(localized: "Inbox")
        }
    }

    @ViewBuilder
    private var noticeBanner: some View {
        if let machineNotice = store.notice {
            let notice = machineNotice.notice
            AidenInboxNoticeBanner(
                notice: notice,
                palette: palette,
                onUndo: notice.undo == nil || notice.revision == nil ? nil : {
                    Task { await store.undo(machineNotice) }
                },
                onDismiss: { store.dismissNotice() }
            )
            .padding(.horizontal, 16)
            .padding(.top, 8)
            .transition(reduceMotion ? .opacity : .move(edge: .top).combined(with: .opacity))
            .task(id: NoticeTiming(id: notice.id, voiceOver: voiceOverEnabled)) {
                // The banner can't take focus, so VoiceOver hears it here, once.
                // Marked only while VoiceOver is on, so turning it on mid-banner
                // still reads the banner out.
                if voiceOverEnabled, announcedNoticeID != notice.id {
                    announcedNoticeID = notice.id
                    AccessibilityNotification.Announcement(notice.message).post()
                }
                // Only what is left of the window since it was posted.
                guard let delay = notice.remainingDelay(voiceOverRunning: voiceOverEnabled) else { return }
                try? await Task.sleep(for: delay)
                guard !Task.isCancelled else { return }
                if store.notice?.notice.id == notice.id { store.dismissNotice() }
            }
        }
    }
}

/// Where a Catch Up run ends, so the last Next lands on an answer and not on a
/// chat or an empty screen.
struct AidenCatchUpFinishedView: View {
    let ending: AidenCatchUpEnding
    var returnsToChats = false
    let onDone: () -> Void

    @Environment(\.aidenPalette) private var palette
    @Environment(\.aidenReduceMotion) private var reduceMotion
    @State private var appeared = false

    private var buttonTitle: LocalizedStringKey {
        returnsToChats ? "Back to Chats" : "Back to Inbox"
    }

    var body: some View {
        VStack(spacing: AidenSpacing.l) {
            if ending.walked {
                Image(systemName: "checkmark")
                    .font(.system(size: 32, weight: .medium))
                    .foregroundStyle(palette.foreground)
                    .symbolEffect(.bounce, options: .nonRepeating, value: appeared && !reduceMotion)
                    .opacity(appeared || reduceMotion ? 1 : 0)
                    .aidenAnimation(.fade, value: appeared)
                    .accessibilityHidden(true)
            }
            VStack(spacing: AidenSpacing.s) {
                Text(ending.title)
                    .aidenType(.pageTitle)
                    .foregroundStyle(palette.foreground)
                    .accessibilityAddTraits(.isHeader)
                Text(ending.message)
                    .aidenType(.control)
                    .foregroundStyle(palette.secondary)
            }
            .multilineTextAlignment(.center)
        }
        .padding(.horizontal, AidenSpacing.xxxl)
        .frame(maxWidth: .infinity, maxHeight: .infinity)
        .background(palette.canvas.ignoresSafeArea())
        .aidenBottomActionBar {
            Button(buttonTitle, action: onDone)
                .buttonStyle(AidenCapsuleButtonStyle(kind: .primary, fullWidth: true))
        }
        .navigationBarTitleDisplayMode(.inline)
        .onAppear { appeared = true }
    }
}

/// A Bot that needs the person, or is running: its real face, name and why.
/// Tapping opens the Bot, the one thing a Bot row offers.
struct AidenInboxBotRowView: View {
    let bot: AidenBotSummary
    let palette: AidenPalette
    var coordinator: AidenRemoteCoordinator? = nil
    var instanceId: String? = nil
    /// Says which machine the Bot is on. Nil when only one is listed.
    var machine: AidenMachineLabel? = nil
    /// The Bot's machine is offline: the row stays, in secondary colours.
    var isDimmed = false

    /// The avatar grows with the text up to the size Bots home and Computers
    /// stop at, and stays clipped to its column so it never covers the name.
    @ScaledMetric(relativeTo: .body) private var scaledAvatarSize: CGFloat = 24
    private var avatarSize: CGFloat { min(scaledAvatarSize, 40) }

    private var reason: String? { AidenBotAttention.reason(bot) }

    private var detail: String? {
        let parts = [machine?.name, isDimmed ? String(localized: "Offline") : nil].compactMap { $0 }
        return parts.isEmpty ? nil : parts.joined(separator: " · ")
    }

    private var status: AidenRowStatus? {
        guard let reason else { return nil }
        let tone: AidenStatusTone = AidenBotAttention.needsYou(bot) ? .warning : .working
        return AidenRowStatus(reason, tone: tone)
    }

    /// "Bot Scout, On Laptop, Offline, 1 thing needs you", like a chat row.
    var accessibilityName: String {
        [
            String(localized: "Bot \(bot.name)"),
            machine?.accessibilityLabel,
            isDimmed ? String(localized: "Offline") : nil,
            reason,
        ]
            .compactMap { $0 }
            .joined(separator: ", ")
    }

    var body: some View {
        AidenTextRow(
            title: bot.name,
            status: status,
            detail: detail,
            isDimmed: isDimmed,
            leading: {
                avatar
                    .frame(width: avatarSize, height: avatarSize)
                    .clipped()
                    .opacity(isDimmed ? 0.6 : 1)
                    .accessibilityHidden(true)
            }
        )
        .accessibilityLabel(accessibilityName)
        .accessibilityHint("Opens the Bot")
    }

    @ViewBuilder
    private var avatar: some View {
        if let coordinator, let instanceId {
            AidenBotCanonicalAvatarView(
                coordinator: coordinator,
                machine: instanceId,
                botID: bot.id,
                avatar: bot.avatar,
                name: bot.name,
                size: avatarSize
            )
        } else {
            AidenBotSemanticAvatarView(avatar: bot.avatar.semantic, name: bot.name, size: avatarSize)
        }
    }
}

/// Shaped placeholder rows for a first read of a chat list.
struct AidenChatListSkeleton: View {
    @Environment(\.aidenReduceMotion) private var reduceMotion
    let rowCount: Int
    var accessibilityText: LocalizedStringKey = "Loading chats"
    var inset: CGFloat = 12

    private static let titleWidths: [CGFloat] = [212, 168, 236, 148, 196, 180]

    var body: some View {
        VStack(alignment: .leading, spacing: 0) {
            ForEach(0..<rowCount, id: \.self) { index in
                HStack(spacing: 12) {
                    AidenBotSkeletonBlock(
                        width: Self.titleWidths[index % Self.titleWidths.count],
                        height: 14,
                        radius: 7,
                        reduceMotion: reduceMotion
                    )
                    Spacer(minLength: 16)
                    AidenBotSkeletonBlock(width: 44, height: 10, radius: 5, reduceMotion: reduceMotion)
                }
                .padding(.horizontal, inset)
                .frame(minHeight: 52)
            }
        }
        .accessibilityElement(children: .ignore)
        .accessibilityLabel(Text(accessibilityText))
    }
}
