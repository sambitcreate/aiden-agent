import SwiftUI

/// Every chat on every computer, by day: the page behind Home's Recent and the
/// drawer's Show all chats at compact width.
struct AidenAllChatsView<Compose: View>: View {
    private struct Page: Equatable {
        var chats = AidenAllChats()
        var status: AidenHomeStatusLine?
    }

    let store: AidenUnifiedInboxStore
    let onOpen: (AidenAppRoute) -> Void
    /// The shell's, so a deleted chat's screen closes. Without one, Delete runs through the store.
    var onDelete: ((AidenHostObjectID) -> Void)? = nil
    @ViewBuilder let compose: () -> Compose

    @State private var now = Date.now
    /// The page's own title has gone under the bar, so the bar says it.
    @State private var titleIsInBar = false
    @State private var snoozeCandidate: AidenHostObjectID?
    @State private var deleteCandidate: AidenPendingChatDelete?
    @Environment(\.aidenPalette) private var palette
    @Environment(\.aidenReduceMotion) private var reduceMotion

    var body: some View {
        let lookup = chatLookup
        AidenSteadyRows(page, hasRows: { !$0.chats.days.isEmpty }) { page in
            list(page: page, lookup: lookup)
        }
        .background(palette.canvas.ignoresSafeArea())
        .navigationTitle("Chats")
        .navigationBarTitleDisplayMode(.inline)
        .toolbar {
            ToolbarItem(placement: .principal) {
                Text("Chats")
                    .aidenType(.rowTitle)
                    .fontWeight(.semibold)
                    .foregroundStyle(palette.foreground)
                    .opacity(titleIsInBar ? 1 : 0)
                    .aidenAnimation(.fade, value: titleIsInBar)
                    .accessibilityHidden(!titleIsInBar)
            }
            ToolbarItem(placement: .primaryAction) { compose() }
        }
        .confirmationDialog(
            "Snooze until",
            isPresented: Binding(
                get: { snoozeCandidate != nil },
                set: { if !$0 { snoozeCandidate = nil } }
            ),
            titleVisibility: .visible,
            presenting: snoozeCandidate
        ) { id in
            ForEach(AidenSnoozeOption.options(now: now)) { option in
                Button(option.label) { perform(.snooze(option), on: id) }
            }
            Button("Cancel", role: .cancel) {}
        }
        .aidenDeleteChatConfirm(pending: $deleteCandidate) { target in
            if let onDelete { onDelete(target.id) } else { perform(.delete, on: target.id) }
        }
        .onChange(of: deleteCandidateValidity(in: lookup)) { _, isValid in
            if !isValid, deleteCandidate != nil { deleteCandidate = nil }
        }
        .aidenTabTask(id: 0) {
            while !Task.isCancelled {
                now = .now
                store.refreshClock()
                try? await Task.sleep(for: .seconds(30))
            }
        }
    }

    private func list(page: Page, lookup: [AidenHostObjectID: RowMetadata]) -> some View {
        List {
            Text("Chats")
                .aidenType(.pageTitle)
                .foregroundStyle(palette.foreground)
                .frame(maxWidth: .infinity, alignment: .leading)
                .accessibilityAddTraits(.isHeader)
                .accessibilityIdentifier("aiden.all-chats.title")
                .padding(.bottom, AidenSpacing.s)
                .homeRow()
            if store.roster.showsStrip { computerChoices }
            if let status = page.status {
                AidenComputerStatusLine(status: status, onRetry: retry).homeRow()
            }
            if page.chats.days.isEmpty, store.listState == .loading {
                AidenChatListSkeleton(rowCount: 8, accessibilityText: "Loading chats", inset: 0).homeRow()
            }
            ForEach(page.chats.days) { day in
                AidenListSectionHeader(title: day.title)
                ForEach(day.rows) { chat in
                    chatRow(chat, metadata: lookup[chat.id])
                }
            }
            if !page.chats.days.isEmpty { older.homeRow() }
        }
        .listStyle(.plain)
        .environment(\.defaultMinListRowHeight, AidenSettingsTokens.minimumHitSize)
        .aidenKeepsListScroll()
        .scrollContentBackground(.hidden)
        .overlay {
            if page.chats.days.isEmpty, page.status == nil, store.listState != .loading {
                AidenPlainNotice("No chats yet", message: String(localized: "Start one and it shows up here."))
            }
        }
        .overlay(alignment: .bottom) {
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
                .padding(.horizontal, AidenSpacing.l)
                .padding(.bottom, AidenSpacing.l)
                .transition(.aidenArrive(reduceMotion: reduceMotion))
            }
        }
        .aidenAnimation(.change, value: store.notice?.notice.id)
        .onScrollGeometryChange(for: Bool.self) { $0.contentOffset.y + $0.contentInsets.top > AidenSpacing.xxxl } action: {
            titleIsInBar = $1
        }
        .refreshable { await store.refreshAll() }
    }

    private struct RowMetadata {
        let offer: AidenInboxRowOffer
        let isOnline: Bool
        let title: String
        let computerName: String
    }

    private var chatLookup: [AidenHostObjectID: RowMetadata] {
        var result: [AidenHostObjectID: RowMetadata] = [:]
        for snapshot in store.snapshots.values where !snapshot.isBlocked && !store.hiddenMachines.contains(snapshot.instanceId) {
            let online = snapshot.isOnline && !store.roster.isOffline(snapshot.instanceId)
            let computerName = store.roster.labels[snapshot.instanceId]?.name ?? String(localized: "this computer")
            for summary in snapshot.chats {
                let id = AidenHostObjectID(instanceId: snapshot.instanceId, deviceId: snapshot.deviceId, objectId: summary.id)
                let offer = AidenInbox.rowOffer(
                    for: summary,
                    isOpen: false,
                    now: now,
                    supportsReadState: snapshot.supportsReadState && online,
                    supportsTriage: snapshot.supportsTriage && online
                )
                result[id] = RowMetadata(offer: offer, isOnline: online, title: summary.title, computerName: computerName)
            }
        }
        return result
    }

    private func deleteCandidateValidity(in lookup: [AidenHostObjectID: RowMetadata]) -> Bool {
        guard let candidate = deleteCandidate else { return true }
        return lookup[candidate.id]?.isOnline == true
    }

    private func chatRow(_ chat: AidenAllChats.Row, metadata: RowMetadata?) -> some View {
        let offer = metadata?.offer ?? AidenInboxRowOffer(markRead: false, done: false, snooze: false, alsoMarkRead: false)
        let isOnline = metadata?.isOnline ?? false
        let actions = AidenInboxRowActions(
            offer: offer,
            perform: { perform($0, on: chat.id) },
            chooseSnooze: { snoozeCandidate = chat.id }
        )
        let pendingDelete = AidenPendingChatDelete(
            id: chat.id,
            title: metadata?.title ?? chat.row.title,
            computerName: metadata?.computerName ?? String(localized: "this computer")
        )
        return Button { open(chat.row.route) } label: {
            AidenTextRow(
                chat.row, now: now, time: { AidenRowTime.underDay($0, now: now) }, trailing: { EmptyView() }
            )
            .aidenListScrollRow(chat.id)
        }
        .buttonStyle(AidenTextRowButtonStyle())
        .aidenInboxSwipeActions(actions, palette: palette)
        .contextMenu {
            AidenChatRowMenu(
                offer: offer,
                isOnline: isOnline,
                now: now,
                onMarkRead: { perform(.markRead, on: chat.id) },
                onDone: { perform($0 ? .done : .undone, on: chat.id) },
                onSnooze: { option in
                    if let option { perform(.snooze(option), on: chat.id) } else { perform(.wake, on: chat.id) }
                },
                onDelete: { deleteCandidate = pendingDelete }
            )
        }
        .accessibilityActions {
            if isOnline {
                Button("Delete chat") { deleteCandidate = pendingDelete }
            }
        }
        .aidenListRow()
    }

    private func perform(_ action: AidenInboxRowAction, on id: AidenHostObjectID) {
        Task { await store.perform(action, on: id) }
    }

    private var page: Page {
        let filter = store.inboxFilter
        let entries = AidenChatsList.entries(
            snapshots: Array(store.snapshots.values), hiddenMachines: store.hiddenMachines
        ).filter { filter == .all || filter == .machine($0.id.instanceId) }
        return Page(
            chats: .make(entries: entries, computers: filter == .all ? store.roster.rowNames : [:], now: now),
            status: .resolve(
                machines: store.roster.statusMachines(under: filter),
                hasChats: !entries.isEmpty,
                listState: store.listState,
                chatsFailed: store.refreshFailed,
                botNewsFailed: false
            )
        )
    }

    private var computerChoices: some View {
        ScrollView(.horizontal, showsIndicators: false) {
            HStack(spacing: AidenSpacing.xs) {
                AidenChoicePill("All", isSelected: store.inboxFilter == .all) { store.filter = .all }
                ForEach(store.roster.visible, id: \.instanceId) { machine in
                    AidenChoicePill(
                        "\(machine.name)",
                        isSelected: store.inboxFilter == .machine(machine.instanceId)
                    ) { store.filter = .machine(machine.instanceId) }
                }
            }
            .padding(.horizontal, AidenSpacing.s)
        }
        .accessibilityElement(children: .contain)
        .accessibilityLabel("Show chats from")
        .listRowInsets(EdgeInsets(top: 0, leading: 0, bottom: AidenSpacing.s, trailing: 0))
        .listRowSeparator(.hidden)
        .listRowBackground(Color.clear)
    }

    @ViewBuilder
    private var older: some View {
        switch store.moreChats {
        case .none:
            EmptyView()
        case .loading:
            AidenQuietLine(String(localized: "Loading older chats…"))
        case .failed:
            AidenQuietLine(String(localized: "Couldn’t load older chats. Try again"), action: loadOlder)
        case .available:
            AidenQuietLine(String(localized: "Load older chats"), action: loadOlder)
                .accessibilityIdentifier("aiden.all-chats.older")
        }
    }

    private func loadOlder() { Task { await store.loadMoreChats() } }

    private func open(_ route: AidenAppRoute) {
        if let id = route.chatID { store.homeModel(for: id.instanceId)?.markViewed(chatID: id.objectId) }
        onOpen(route)
    }

    private func retry() {
        for machine in store.roster.offline { store.reconnect(machine.id) }
        Task { await store.retry() }
    }
}
