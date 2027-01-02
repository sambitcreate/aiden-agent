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

/// The files of one folder, under the folder's path. The top folder has none.
struct AidenBotFileGroup: Identifiable, Equatable {
    let folder: String
    var files: [AidenWorkspaceFileEntry]
    var id: String { folder }

    /// In the computer's order, the top folder's files first. A search matches
    /// a file's path, so a folder's name finds what is in it.
    static func groups(of entries: [AidenWorkspaceFileEntry], matching query: String) -> [AidenBotFileGroup] {
        let needle = query.trimmingCharacters(in: .whitespacesAndNewlines)
        var groups = [AidenBotFileGroup(folder: "", files: [])]
        for entry in entries where entry.kind != .directory {
            guard needle.isEmpty || entry.displayPath.localizedCaseInsensitiveContains(needle) else { continue }
            let folder = entry.displayPath.split(separator: "/").dropLast().joined(separator: "/")
            if let index = groups.firstIndex(where: { $0.folder == folder }) {
                groups[index].files.append(entry)
            } else {
                groups.append(AidenBotFileGroup(folder: folder, files: [entry]))
            }
        }
        return groups.filter { !$0.files.isEmpty }
    }
}

/// The files of a Bot's chat, by folder. A file opens over the list once the
/// computer has sent it.
struct AidenBotConversationFilesView: View {
    @Environment(\.aidenPalette) private var palette
    @Environment(AidenHapticCenter.self) private var haptics: AidenHapticCenter?
    @Bindable var coordinator: AidenRemoteCoordinator
    @State private var model: AidenBotConversationFilesModel
    @State private var search = ""
    @State private var isEditing = false

    init(coordinator: AidenRemoteCoordinator, grant: AidenBotConversationFileGrant) {
        self.coordinator = coordinator
        _model = State(initialValue: AidenBotConversationFilesModel(grant: grant))
    }

    private var isConnected: Bool { coordinator.botConnectionState(on: model.machine) == .connected }

    /// A file that wouldn't open. A list that wouldn't load says so in its place.
    private var showsProblem: Binding<Bool> {
        Binding(
            get: { model.errorMessage != nil && model.index != nil && !isEditing },
            set: { if !$0 { model.dismissNotice() } }
        )
    }

    var body: some View {
        content
            .background(AidenSettingsTokens.pageBackground(palette).ignoresSafeArea())
            .navigationTitle("Files")
            .navigationBarTitleDisplayMode(.inline)
            .searchable(text: $search, prompt: "Find a file")
            .task { await model.load(coordinator: coordinator) }
            .navigationDestination(isPresented: $isEditing) {
                AidenBotConversationFileEditorView(coordinator: coordinator, model: model)
            }
            .alert("Files", isPresented: showsProblem) {
                Button("OK", role: .cancel) { model.dismissNotice() }
            } message: {
                Text(model.errorMessage ?? "The file operation failed.")
            }
    }

    @ViewBuilder
    private var content: some View {
        if let index = model.index {
            let groups = AidenBotFileGroup.groups(of: index.entries, matching: search)
            List {
                if !isConnected {
                    note("Offline — reconnect to view files.")
                }
                ForEach(groups) { group in
                    Section {
                        ForEach(group.files) { row($0, isLast: $0.id == group.files.last?.id) }
                    } header: {
                        if !group.folder.isEmpty {
                            AidenBotListCaption(verbatim: group.folder)
                        }
                    }
                }
                if index.truncated {
                    note("This bounded file list may be incomplete.")
                }
            }
            .scrollContentBackground(.hidden)
            .refreshable { await model.load(coordinator: coordinator) }
            .overlay {
                if groups.isEmpty {
                    if search.isEmpty {
                        AidenPlainNotice("No files yet", message: "Files this Bot creates for your chats appear here.")
                    } else {
                        AidenPlainNotice("No files match")
                    }
                }
            }
        } else {
            ScrollView {
                Group {
                    if let problem = model.errorMessage {
                        AidenBotPageTrouble(text: problem, isAlone: true) {
                            Task { await model.load(coordinator: coordinator) }
                        }
                    } else {
                        AidenBotRowsSkeleton(label: "Loading files")
                    }
                }
                .padding(AidenSpacing.l)
            }
        }
    }

    private func note(_ text: String) -> some View {
        Section {
            AidenBotPageNote(text)
                .listRowBackground(Color.clear)
                .listRowSeparator(.hidden)
                .listRowInsets(EdgeInsets())
        }
    }

    private func row(_ entry: AidenWorkspaceFileEntry, isLast: Bool) -> some View {
        let isOpening = model.openingFileID == entry.id
        return Button {
            Task { await open(entry) }
        } label: {
            HStack(spacing: AidenSpacing.m) {
                Text(verbatim: entry.name)
                    .aidenType(.rowTitle)
                    .foregroundStyle(palette.foreground)
                    .multilineTextAlignment(.leading)
                Spacer(minLength: AidenSpacing.s)
                ZStack {
                    Image(systemName: "chevron.right")
                        .font(.footnote.weight(.semibold))
                        .foregroundStyle(palette.secondary)
                        .opacity(isOpening ? 0 : 1)
                        .accessibilityHidden(true)
                    if isOpening { ProgressView().controlSize(.small).accessibilityHidden(true) }
                }
            }
            .contentShape(Rectangle())
        }
        .disabled(entry.kind != .file || !isConnected)
        .accessibilityValue(isOpening ? "Opening" : "")
        .accessibilityHint("Opens the file")
        .aidenBotListCardRow(isLast: isLast)
    }

    private func open(_ entry: AidenWorkspaceFileEntry) async {
        if await model.open(entry, coordinator: coordinator) {
            isEditing = true
        } else if model.errorMessage != nil {
            haptics?.play(.error)
        }
    }
}

/// One file's words. Leaving with changes asks first.
private struct AidenBotConversationFileEditorView: View {
    @Environment(\.dismiss) private var dismiss
    @Environment(\.aidenPalette) private var palette
    @Environment(AidenHapticCenter.self) private var haptics: AidenHapticCenter?
    @Bindable var coordinator: AidenRemoteCoordinator
    @Bindable var model: AidenBotConversationFilesModel
    @State private var isConfirmingDiscard = false
    @FocusState private var isWriting: Bool

    private var isConnected: Bool { coordinator.botConnectionState(on: model.machine) == .connected }
    private var canWrite: Bool { model.grant.allowsWrites }
    private var hasChanges: Bool { canWrite && model.isDirty }

    private var name: String {
        model.document?.displayPath.split(separator: "/").last.map(String.init) ?? "File"
    }

    var body: some View {
        words
            .font(.system(.body, design: .monospaced))
            .foregroundStyle(palette.foreground)
            .background(AidenSettingsTokens.pageBackground(palette).ignoresSafeArea())
            .aidenBottomActionBar { footer }
            .navigationTitle(name)
            .navigationBarTitleDisplayMode(.inline)
            .navigationBarBackButtonHidden(hasChanges)
            .interactiveDismissDisabled(hasChanges)
            .toolbar { bar }
            .confirmationDialog("Discard unsaved changes?", isPresented: $isConfirmingDiscard, titleVisibility: .visible) {
                Button("Discard Changes", role: .destructive) { dismiss() }
                Button("Keep Editing", role: .cancel) {}
            }
            .onDisappear { model.close() }
    }

    @ViewBuilder
    private var words: some View {
        if canWrite {
            TextEditor(text: $model.draft)
                .focused($isWriting)
                .scrollContentBackground(.hidden)
                .scrollDismissesKeyboard(.interactively)
                .padding(.horizontal, AidenSpacing.m)
                .accessibilityLabel("Contents of \(name)")
        } else {
            ScrollView {
                Text(verbatim: model.draft)
                    .textSelection(.enabled)
                    .frame(maxWidth: .infinity, alignment: .leading)
                    .padding(AidenSpacing.l)
            }
            .accessibilityLabel("Read only file")
        }
    }

    @ViewBuilder
    private var footer: some View {
        if !canWrite {
            AidenBotPageNote("Read only")
        } else if !isConnected {
            AidenBotPageNote("Offline — reconnect to save changes.")
        } else if let message = model.errorMessage {
            VStack(alignment: .leading, spacing: AidenSpacing.s) {
                AidenBotPageNote(message, tone: .danger)
                if model.offersReload {
                    Button("Reload from your computer") {
                        Task { await model.reloadDocument(coordinator: coordinator) }
                    }
                    .buttonStyle(AidenCapsuleButtonStyle(kind: .soft, fullWidth: true))
                }
            }
        }
    }

    @ToolbarContentBuilder
    private var bar: some ToolbarContent {
        if hasChanges {
            ToolbarItem(placement: .cancellationAction) {
                Button("Cancel") { isConfirmingDiscard = true }
                    .aidenBotBarButton()
            }
        }
        if canWrite {
            ToolbarItem(placement: .confirmationAction) {
                if model.isSaving {
                    ProgressView().accessibilityLabel("Saving")
                } else {
                    Button("Save") { Task { await save() } }
                        .aidenBotBarButton()
                        .disabled(!hasChanges || !isConnected)
                }
            }
        }
    }

    private func save() async {
        if await model.save(coordinator: coordinator) {
            haptics?.play(.success)
            AccessibilityNotification.Announcement("File saved.").post()
        } else if model.errorMessage != nil {
            haptics?.play(.error)
        }
    }
}
