import SwiftUI

private struct AidenFolderLocation: Hashable {
    let label: String
    let location: String
    let context: AidenRemoteRequestContext
}

struct AidenFolderBrowserView: View {
    @Environment(\.dismiss) private var dismiss
    @Bindable var coordinator: AidenRemoteCoordinator
    let onCreated: (AidenWorkspace) -> Void

    @State private var model = AidenFolderRootsModel()
    @State private var path: [AidenFolderLocation] = []

    var body: some View {
        NavigationStack(path: $path) {
            Group {
                if let failure = model.failure, model.loaded == nil {
                    unavailable("Couldn’t Browse Folders", failure) { await model.load(coordinator: coordinator) }
                } else if model.loaded == nil {
                    ProgressView("Loading approved folders…")
                } else if let loaded = model.loaded, loaded.roots.isEmpty {
                    ContentUnavailableView(
                        "No Approved Folders",
                        systemImage: "folder.badge.questionmark",
                        description: Text("Add an approved root in Aiden Agent → Settings → Connections, then try again.")
                    )
                } else if let loaded = model.loaded {
                    List(loaded.roots) { root in
                        NavigationLink(value: AidenFolderLocation(
                            label: root.label,
                            location: root.location,
                            context: loaded.context
                        )) {
                            Label(root.label, systemImage: "folder.fill")
                        }
                    }
                }
            }
            .navigationTitle("Add Folder")
            .navigationBarTitleDisplayMode(.inline)
            .toolbar {
                ToolbarItem(placement: .cancellationAction) {
                    Button("Cancel") { dismiss() }
                }
            }
            .navigationDestination(for: AidenFolderLocation.self) { location in
                AidenFolderPageView(
                    coordinator: coordinator,
                    location: location,
                    onCreated: onCreated
                )
            }
            .task { await model.load(coordinator: coordinator) }
        }
    }
}

@MainActor
private func unavailable(_ title: LocalizedStringKey, _ message: String, retry: @escaping @MainActor () async -> Void) -> some View {
    ContentUnavailableView {
        Label(title, systemImage: "exclamationmark.folder")
    } description: {
        Text(message)
    } actions: {
        Button("Try Again") { Task { await retry() } }
    }
}

private struct AidenFolderPageView: View {
    @Bindable var coordinator: AidenRemoteCoordinator
    let location: AidenFolderLocation
    let onCreated: (AidenWorkspace) -> Void

    @State private var model: AidenFolderPageModel
    @State private var isShowingAddFailure = false
    @State private var hapticScope = UUID()

    init(coordinator: AidenRemoteCoordinator, location: AidenFolderLocation, onCreated: @escaping (AidenWorkspace) -> Void) {
        self.coordinator = coordinator
        self.location = location
        self.onCreated = onCreated
        _model = State(initialValue: AidenFolderPageModel(context: location.context, location: location.location))
    }

    var body: some View {
        Group {
            switch model.state {
            case .unread, .reading:
                ProgressView("Loading folders…")
            case .failed(let message):
                unavailable("Folder Unavailable", message) { await model.load(coordinator: coordinator) }
            case .shown(let page, let more):
                List {
                    if !page.breadcrumbs.isEmpty {
                        Section {
                            Text(page.breadcrumbs.map(\.label).joined(separator: " › "))
                                .font(.caption)
                                .foregroundStyle(.secondary)
                        }
                    }
                    Section("Folders") {
                        ForEach(page.entries) { entry in
                            NavigationLink(value: AidenFolderLocation(
                                label: entry.name,
                                location: entry.location,
                                context: location.context
                            )) {
                                Label(entry.name, systemImage: "folder")
                            }
                        }
                        if page.nextCursor != nil {
                            if case .failed(let message) = more { Text(message).font(.footnote) }
                            Button {
                                Task { await model.loadMore(coordinator: coordinator) }
                            } label: {
                                if case .reading = more { ProgressView() } else { Text("Load More") }
                            }
                        }
                    }
                }
            }
        }
        .navigationTitle(location.label)
        .navigationBarTitleDisplayMode(.inline)
        .toolbar {
            ToolbarItem(placement: .confirmationAction) {
                Button("Add This Folder") {
                    Task { await add() }
                }
                .disabled(coordinator.isMutating || !coordinator.isCurrent(location.context))
            }
        }
        .onAppear { coordinator.haptics.activate(scope: hapticScope) }
        .onDisappear { coordinator.haptics.deactivate(scope: hapticScope) }
        .task(id: location.location) { await model.load(coordinator: coordinator) }
        .alert("Couldn’t Add Folder", isPresented: $isShowingAddFailure) {
            Button("Retry") { Task { await add() } }
            Button("Cancel", role: .cancel) {}
        } message: {
            Text(model.addFailure ?? "")
        }
    }

    private func add() async {
        if let workspace = await model.add(coordinator: coordinator) {
            onCreated(workspace)
        } else if model.addFailure != nil {
            isShowingAddFailure = true
            coordinator.haptics.play(.error, scope: hapticScope)
        }
    }
}
