import SwiftUI

/// Search (concept 14), opened from the drawer's search entry: a back button
/// and a filled field, the scope bar, then what matched by title. It lies over
/// the whole drawer cover; Back returns to the drawer with the query kept.
struct AidenSearchPage: View {
    /// The shell's, so the query, scope and what was found outlive the page.
    let model: AidenSearchModel
    let inboxStore: AidenUnifiedInboxStore
    let coordinator: AidenRemoteCoordinator
    /// Opens a result. The shell closes the page and the drawer.
    let onOpen: (AidenAppRoute) -> Void
    let onBack: () -> Void

    /// All, Chats and Bots. Files waits on a file index on the computers.
    static let scopes: [AidenSearchScope] = [.all, .chats, .bots]
    private static let recentLimit = 8

    @Environment(\.aidenPalette) private var palette
    @Environment(\.dynamicTypeSize) private var dynamicTypeSize
    @ScaledMetric(relativeTo: .body) private var scaledIconSize: CGFloat = 17
    @FocusState private var fieldIsFocused: Bool

    private var fieldIconSize: CGFloat { min(scaledIconSize, 24) }

    var body: some View {
        @Bindable var model = model
        VStack(alignment: .leading, spacing: AidenSpacing.m) {
            HStack(spacing: AidenSpacing.s) {
                Button(action: onBack) {
                    Label("Back", systemImage: "chevron.backward")
                }
                .buttonStyle(AidenChromeIconButtonStyle())
                .accessibilityIdentifier("aiden.search.back")
                field(query: $model.query)
            }
            .padding(.horizontal, AidenSpacing.l)
            AidenSearchScopeBar(selection: $model.scope, scopes: Self.scopes)
                .padding(.horizontal, AidenSpacing.l)
            Group {
                if model.hasQuery {
                    AidenSearchResultsView(
                        model: model,
                        inboxStore: inboxStore,
                        coordinator: coordinator,
                        searchIsFocused: $fieldIsFocused,
                        onOpen: onOpen
                    )
                    .transition(.opacity)
                } else {
                    recentList
                        .transition(.opacity)
                }
            }
            .frame(maxWidth: .infinity, maxHeight: .infinity)
            .aidenAnimation(.change, value: model.hasQuery)
            .aidenAnimation(.change, value: model.scope)
        }
        .padding(.top, AidenSpacing.s)
        .frame(maxWidth: 640)
        .frame(maxWidth: .infinity, maxHeight: .infinity)
        // The canvas, as the list's headings and rows are, so the
        // headings sit on the page rather than on a band of their own.
        .background(palette.canvas.ignoresSafeArea())
        .foregroundStyle(palette.foreground)
        // A new query or scope asks again; the model drops an older answer.
        .task(id: RunKey(query: model.trimmedQuery, scope: model.scope)) { await model.run() }
        .task {
            // After the first frame, so the keyboard comes up with the page.
            await Task.yield()
            fieldIsFocused = true
        }
        .accessibilityElement(children: .contain)
        .accessibilityAddTraits(.isModal)
        .accessibilityAction(.escape, onBack)
    }

    private struct RunKey: Equatable {
        let query: String
        let scope: AidenSearchScope
    }

    @ViewBuilder
    private var recentList: some View {
        let now = Date()
        if model.scope == .bots {
            let bots = recentBots
            if bots.isEmpty, inboxStore.listState == .loading {
                recentSkeleton
            } else if bots.isEmpty {
                emptyRecentArea
            } else {
                List {
                    Section {
                        ForEach(bots) { row in
                            Button { onOpen(.bot(row.id)) } label: {
                                AidenTextRow(
                                    title: row.bot.name,
                                    time: AidenSearchTime.text(for: row.bot.updatedAt, now: now),
                                    leading: {
                                        AidenBotCanonicalAvatarView(
                                            coordinator: coordinator,
                                            machine: row.id.instanceId,
                                            botID: row.id.objectId,
                                            avatar: row.bot.avatar,
                                            name: row.bot.name,
                                            size: 28
                                        )
                                    },
                                    trailing: { EmptyView() }
                                )
                            }
                            .buttonStyle(AidenTextRowButtonStyle())
                            .aidenListRow()
                        }
                    } header: {
                        AidenListSectionHeader(title: String(localized: "Recent"))
                    }
                }
                .listStyle(.plain)
                .scrollContentBackground(.hidden)
                .scrollDismissesKeyboard(.interactively)
                .onScrollPhaseChange { _, phase in
                    if phase == .interacting { fieldIsFocused = false }
                }
            }
        } else {
            let recents = AidenChatsList.entries(
                snapshots: Array(inboxStore.snapshots.values),
                hiddenMachines: inboxStore.hiddenMachines,
                limit: Self.recentLimit
            )
            if recents.isEmpty, inboxStore.listState == .loading {
                recentSkeleton
            } else if recents.isEmpty {
                emptyRecentArea
            } else {
                List {
                    Section {
                        ForEach(recents) { entry in
                            Button { openRecentChat(entry) } label: {
                                AidenTextRow(
                                    title: entry.title,
                                    time: AidenSearchTime.text(for: entry.updatedAt, now: now),
                                    leading: { EmptyView() },
                                    trailing: { EmptyView() }
                                )
                            }
                            .buttonStyle(AidenTextRowButtonStyle())
                            .aidenListRow()
                        }
                    } header: {
                        AidenListSectionHeader(title: String(localized: "Recent"))
                    }
                }
                .listStyle(.plain)
                .scrollContentBackground(.hidden)
                .scrollDismissesKeyboard(.interactively)
                .onScrollPhaseChange { _, phase in
                    if phase == .interacting { fieldIsFocused = false }
                }
            }
        }
    }

    private var recentBots: [AidenMachineBotRow] {
        Array(
            inboxStore.botSections().flatMap(\.rows)
                .sorted { lhs, rhs in
                    if lhs.bot.updatedAt != rhs.bot.updatedAt { return lhs.bot.updatedAt > rhs.bot.updatedAt }
                    return (lhs.id.instanceId, lhs.id.deviceId, lhs.id.objectId)
                        < (rhs.id.instanceId, rhs.id.deviceId, rhs.id.objectId)
                }
                .prefix(Self.recentLimit)
        )
    }

    private var recentSkeleton: some View {
        ScrollView {
            AidenChatListSkeleton(rowCount: 4, accessibilityText: "Loading chats")
                .padding(.horizontal, AidenSpacing.l)
                .padding(.top, AidenSpacing.s)
        }
        .scrollDismissesKeyboard(.interactively)
    }

    private var emptyRecentArea: some View {
        Color.clear
            .contentShape(Rectangle())
            .onTapGesture { fieldIsFocused = false }
            .accessibilityHidden(true)
    }

    private func openRecentChat(_ entry: AidenChatListEntry) {
        inboxStore.homeModel(for: entry.id.instanceId)?.markViewed(chatID: entry.id.objectId)
        onOpen(entry.route)
    }

    /// A raised capsule field at 44pt. Focus shows in its caret, not a ring.
    private func field(query: Binding<String>) -> some View {
        HStack(spacing: AidenSpacing.s) {
            Image(systemName: "magnifyingglass")
                .font(.system(size: fieldIconSize, weight: .regular))
                .foregroundStyle(palette.secondary)
                .accessibilityHidden(true)
            TextField(text: query, prompt: Text("Search").foregroundStyle(palette.secondary)) {
                Text("Search chats and Bots")
            }
            .accessibilityLabel("Search chats and Bots")
            .textFieldStyle(.plain)
            .focused($fieldIsFocused)
            .submitLabel(.search)
            .autocorrectionDisabled()
            .frame(maxWidth: .infinity, minHeight: AidenSettingsTokens.minimumHitSize)
            if !query.wrappedValue.isEmpty {
                Button {
                    query.wrappedValue = ""
                    fieldIsFocused = true
                } label: {
                    Label("Clear search", systemImage: "xmark")
                        .labelStyle(.iconOnly)
                        .font(.system(size: min(fieldIconSize, 20), weight: .semibold))
                        .foregroundStyle(palette.secondary)
                        .frame(width: AidenSettingsTokens.minimumHitSize, height: AidenSettingsTokens.minimumHitSize)
                        .contentShape(Rectangle())
                }
                .buttonStyle(.plain)
                .padding(.trailing, dynamicTypeSize.isAccessibilitySize ? 0 : -AidenSpacing.m)
            }
        }
        .padding(.horizontal, AidenSpacing.l)
        .frame(minHeight: AidenSettingsTokens.minimumHitSize)
        .background(Capsule().fill(AidenSettingsTokens.cardFill(palette)))
        .contentShape(Capsule())
        .onTapGesture { fieldIsFocused = true }
    }
}
