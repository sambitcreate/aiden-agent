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
    @ViewBuilder let compose: () -> Compose

    @State private var now = Date.now
    /// The page's own title has gone under the bar, so the bar says it.
    @State private var titleIsInBar = false
    @Environment(\.aidenPalette) private var palette
    @Environment(\.aidenReduceMotion) private var reduceMotion

    var body: some View {
        AidenSteadyRows(page, hasRows: { !$0.chats.days.isEmpty }) { page in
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
                        Button { open(chat.row.route) } label: {
                            AidenTextRow(
                                chat.row, now: now, time: { AidenRowTime.underDay($0, now: now) }, trailing: { EmptyView() }
                            )
                            .aidenListScrollRow(chat.id)
                        }
                        .buttonStyle(AidenTextRowButtonStyle())
                        .aidenListRow()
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
            .onScrollGeometryChange(for: Bool.self) { $0.contentOffset.y + $0.contentInsets.top > AidenSpacing.xxxl } action: {
                titleIsInBar = $1
            }
            .refreshable { await store.refreshAll() }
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
        .aidenTabTask(id: 0) {
            while !Task.isCancelled {
                now = .now
                store.refreshClock()
                try? await Task.sleep(for: .seconds(30))
            }
        }
    }

    private var page: Page {
        let filter = store.inboxFilter
        let entries = AidenChatsList.entries(
            snapshots: Array(store.snapshots.values), hiddenMachines: store.hiddenMachines
        ).filter { filter == .all || filter == .machine($0.id.instanceId) }
        let computers = filter == .all && store.roster.visible.count > 1
            ? Dictionary(store.roster.visible.map { ($0.instanceId, $0.name) }, uniquingKeysWith: { first, _ in first })
            : [:]
        return Page(
            chats: .make(entries: entries, computers: computers, now: now),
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
