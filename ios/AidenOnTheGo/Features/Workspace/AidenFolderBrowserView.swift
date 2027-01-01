import SwiftUI

/// A folder on the computer, named by the token the computer gave for it.
struct AidenFolderLocation: Hashable {
    let label: String
    let location: String
    let context: AidenRemoteRequestContext
}

/// One approved folder: what is in it, and adding it as a workspace.
struct AidenFolderPageView: View {
    @Bindable var coordinator: AidenRemoteCoordinator
    let location: AidenFolderLocation
    let onOpen: (AidenFolderLocation) -> Void
    let onCreated: (AidenWorkspace) -> Void

    @Environment(\.aidenPalette) private var palette
    @State private var model: AidenFolderPageModel
    @State private var isAdding = false
    @State private var hapticScope = UUID()

    init(
        coordinator: AidenRemoteCoordinator,
        location: AidenFolderLocation,
        onOpen: @escaping (AidenFolderLocation) -> Void,
        onCreated: @escaping (AidenWorkspace) -> Void
    ) {
        self.coordinator = coordinator
        self.location = location
        self.onOpen = onOpen
        self.onCreated = onCreated
        _model = State(initialValue: AidenFolderPageModel(context: location.context, location: location.location))
    }

    private var trail: LocalizedStringKey? {
        guard case .shown(let page, _) = model.state, page.breadcrumbs.count > 1 else { return nil }
        return "\(page.breadcrumbs.map(\.label).joined(separator: " › "))"
    }

    var body: some View {
        AidenLargeTitlePage("\(location.label)", subtitle: trail) {
            content
        }
        .aidenAnimation(.fade, value: model.state)
        .aidenBottomActionBar {
            VStack(spacing: AidenSpacing.s) {
                if let failure = model.addFailure { AidenRefusalText(failure) }
                AidenBusyButton("Add This Folder", isBusy: isAdding) { Task { await add() } }
                    .disabled(isAdding || coordinator.isMutating || !coordinator.isCurrent(location.context))
            }
            .aidenAnimation(.change, value: model.addFailure)
        }
        .onAppear { coordinator.haptics.activate(scope: hapticScope) }
        .onDisappear { coordinator.haptics.deactivate(scope: hapticScope) }
        .task(id: location.location) { await model.load(coordinator: coordinator) }
    }

    @ViewBuilder private var content: some View {
        switch model.state {
        case .unread, .reading:
            AidenGroupedCard {
                ForEach(0..<3, id: \.self) { index in
                    AidenSkeletonRow(titleWidth: [0.5, 0.35, 0.45][index], showsSubtitle: false)
                        .accessibilityHidden(index > 0)
                }
            }
        case .failed(let message):
            AidenLoadFailureLine("Couldn't open this folder.", reason: message) { await model.load(coordinator: coordinator) }
        case .shown(let page, let more):
            if page.entries.isEmpty, page.nextCursor == nil {
                Text("No folders inside this one.")
                    .aidenType(.control)
                    .foregroundStyle(palette.secondary)
                    .padding(.horizontal, AidenSettingsTokens.captionHPadding)
            } else {
                AidenGroupedCard {
                    ForEach(page.entries) { entry in
                        AidenSettingsRow(icon: "folder", title: "\(entry.name)", accessory: .chevron) {
                            onOpen(AidenFolderLocation(label: entry.name, location: entry.location, context: location.context))
                        }
                    }
                    if page.nextCursor != nil { moreRow(more) }
                }
            }
        }
    }

    private func moreRow(_ more: AidenFolderPageMachine.More) -> some View {
        var failure: LocalizedStringKey?
        if case .failed(let message) = more { failure = "\(message)" }
        let isReading = if case .reading = more { true } else { false }
        return AidenSettingsRow(
            title: failure == nil ? "Load more" : "Try again",
            subtitle: failure,
            action: { Task { await model.loadMore(coordinator: coordinator) } }
        ) {
            if isReading { ProgressView().controlSize(.small) }
        }
        .disabled(isReading)
    }

    private func add() async {
        isAdding = true
        defer { isAdding = false }
        if let workspace = await model.add(coordinator: coordinator) {
            onCreated(workspace)
        } else if model.addFailure != nil {
            coordinator.haptics.play(.error, scope: hapticScope)
        }
    }
}
