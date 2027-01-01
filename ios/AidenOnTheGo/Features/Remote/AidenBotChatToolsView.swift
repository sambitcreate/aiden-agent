import SwiftUI

enum AidenBotChatSheet: Identifiable {
    case profile(AidenBotSummary)
    case files(AidenBotConversationFileGrant)

    var id: String {
        switch self {
        case .profile(let bot): "profile-\(bot.id)"
        case .files: "files"
        }
    }
}

private struct AidenBotFilePresentation: Identifiable {
    let id: String
}

struct AidenBotConversationFilesView: View {
    @Environment(\.aidenPalette) private var palette
    @Bindable var coordinator: AidenRemoteCoordinator
    let grant: AidenBotConversationFileGrant
    @State private var model: AidenBotConversationFilesModel
    @State private var search = ""
    @State private var selectedFile: AidenBotFilePresentation?

    init(coordinator: AidenRemoteCoordinator, grant: AidenBotConversationFileGrant) {
        self.coordinator = coordinator
        self.grant = grant
        _model = State(initialValue: AidenBotConversationFilesModel(grant: grant))
    }

    private var entries: [AidenWorkspaceFileEntry] {
        let values = model.index?.entries ?? []
        guard !search.isEmpty else { return values }
        return values.filter { $0.displayPath.localizedCaseInsensitiveContains(search) }
    }

    private var showsFileError: Binding<Bool> {
        Binding(
            get: { model.errorMessage != nil && selectedFile == nil },
            set: { if !$0 { model.dismissNotice() } }
        )
    }

    var body: some View {
        fileList
            .overlay { fileOverlay }
            .navigationTitle("Files")
            .searchable(text: $search, prompt: "Find a file")
            .refreshable { await model.load(coordinator: coordinator) }
            .task { await model.load(coordinator: coordinator) }
            .sheet(item: $selectedFile) { _ in
                AidenBotConversationFileEditorView(coordinator: coordinator, model: model)
            }
            .alert("Files", isPresented: showsFileError) {
                Button("OK", role: .cancel) { model.dismissNotice() }
            } message: {
                Text(model.errorMessage ?? "The file operation failed.")
            }
    }

    private var fileList: some View {
        List {
            if coordinator.botConnectionState(on: model.machine) != .connected {
                Section {
                    Label("Offline — reconnect to view files.", systemImage: "wifi.slash")
                        .foregroundStyle(palette.secondary)
                }
            }
            if let index = model.index, index.truncated {
                Section {
                    Label("This bounded file list may be incomplete.", systemImage: "exclamationmark.triangle")
                }
            }
            Section("Files") {
                if model.isLoading && model.index == nil {
                    AidenBotFilesLoadingRows()
                } else {
                    ForEach(entries) { entry in
                        fileRow(entry)
                        .disabled(entry.kind != .file || coordinator.botConnectionState(on: model.machine) != .connected)
                    }
                }
            }
        }
    }

    private func fileRow(_ entry: AidenWorkspaceFileEntry) -> some View {
        Button {
            Task {
                if await model.open(entry, coordinator: coordinator) {
                    selectedFile = AidenBotFilePresentation(id: entry.id)
                }
            }
        } label: {
            Label {
                VStack(alignment: .leading, spacing: 2) {
                    Text(entry.name).foregroundStyle(.primary)
                    Text(entry.displayPath)
                        .font(.caption)
                        .foregroundStyle(palette.secondary)
                        .lineLimit(1)
                }
            } icon: {
                Image(systemName: fileSymbol(entry.kind))
            }
        }
    }

    private func fileSymbol(_ kind: AidenWorkspaceFileKind) -> String {
        switch kind {
        case .directory: "folder"
        case .symlink: "link"
        case .file: "doc.text"
        }
    }

    @ViewBuilder
    private var fileOverlay: some View {
            if !model.isLoading, model.index?.entries.isEmpty == true {
                ContentUnavailableView(
                    "No Files Yet",
                    systemImage: "folder",
                    description: Text("Files this Bot creates for your chats appear here.")
                )
            }
    }
}

/// The Files list while its first read is on the way: skeleton rows shaped like
/// files, never a spinner (R15). VoiceOver hears one "Loading files".
struct AidenBotFilesLoadingRows: View {
    @Environment(\.aidenReduceMotion) private var reduceMotion

    private static let widths: [(name: CGFloat, path: CGFloat)] = [(140, 200), (110, 170), (160, 220), (96, 150), (128, 190)]

    var body: some View {
        ForEach(Self.widths.indices, id: \.self) { index in
            HStack(spacing: 12) {
                AidenBotSkeletonBlock(width: 22, height: 22, radius: 6, reduceMotion: reduceMotion)
                VStack(alignment: .leading, spacing: 6) {
                    AidenBotSkeletonBlock(width: Self.widths[index].name, height: 14, radius: 7, reduceMotion: reduceMotion)
                    AidenBotSkeletonBlock(width: Self.widths[index].path, height: 10, radius: 5, reduceMotion: reduceMotion)
                }
            }
            .padding(.vertical, 4)
            .accessibilityElement(children: .ignore)
            .accessibilityLabel("Loading files")
            .accessibilityHidden(index > 0)
        }
    }
}

private struct AidenBotConversationFileEditorView: View {
    @Environment(\.dismiss) private var dismiss
    @Bindable var coordinator: AidenRemoteCoordinator
    @Bindable var model: AidenBotConversationFilesModel
    @State private var isConfirmingDiscard = false

    private var isDirty: Bool { model.document.map { $0.content != model.draft } ?? false }

    var body: some View {
        NavigationStack {
            Group {
                if model.grant.allowsWrites {
                    TextEditor(text: $model.draft)
                } else {
                    ScrollView {
                        Text(model.draft)
                            .textSelection(.enabled)
                            .frame(maxWidth: .infinity, alignment: .leading)
                            .padding(.vertical, 8)
                    }
                    .accessibilityLabel("Read only file")
                }
            }
                .font(.system(.body, design: .monospaced))
                .padding(.horizontal, 8)
                .navigationTitle(model.document?.displayPath ?? "File")
                .navigationBarTitleDisplayMode(.inline)
                .safeAreaInset(edge: .bottom) {
                    if !model.grant.allowsWrites {
                        Label("Read Only", systemImage: "lock.fill")
                            .font(.footnote)
                            .foregroundStyle(.secondary)
                            .padding()
                            .frame(maxWidth: .infinity)
                            .background(.regularMaterial)
                    } else if coordinator.botConnectionState(on: model.machine) != .connected {
                        Label("Offline — reconnect to save changes.", systemImage: "wifi.slash")
                            .font(.footnote)
                            .foregroundStyle(.secondary)
                            .padding()
                            .frame(maxWidth: .infinity)
                            .background(.regularMaterial)
                    } else if let message = model.errorMessage {
                        VStack(spacing: 8) {
                            Text(message).font(.footnote).foregroundStyle(.secondary)
                            if model.offersReload {
                                Button("Reload from your computer") {
                                    Task { await model.reloadDocument(coordinator: coordinator) }
                                }
                            }
                        }
                        .padding()
                        .frame(maxWidth: .infinity)
                        .background(.regularMaterial)
                    }
                }
                .toolbar {
                    ToolbarItem(placement: .cancellationAction) {
                        Button("Done") {
                            if isDirty && model.grant.allowsWrites { isConfirmingDiscard = true }
                            else { dismiss() }
                        }
                    }
                    ToolbarItem(placement: .confirmationAction) {
                        Button(model.isSaving ? "Saving…" : "Save") {
                            Task { _ = await model.save(coordinator: coordinator) }
                        }
                        .disabled(!isDirty || model.isSaving || !model.grant.allowsWrites
                            || coordinator.botConnectionState(on: model.machine) != .connected)
                    }
                }
        }
        .interactiveDismissDisabled(isDirty && model.grant.allowsWrites)
        .confirmationDialog("Discard unsaved changes?", isPresented: $isConfirmingDiscard) {
            Button("Discard Changes", role: .destructive) { dismiss() }
            Button("Keep Editing", role: .cancel) {}
        }
    }
}
