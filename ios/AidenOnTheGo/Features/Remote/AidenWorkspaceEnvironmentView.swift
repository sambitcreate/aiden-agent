import Foundation
import Observation
import SwiftUI

actor AidenWorkspaceEnvironmentCache {
    struct Snapshot: Codable, Equatable, Sendable {
        var index: AidenWorkspaceFileIndex
        var documents: [String: AidenWorkspaceFileDocument]
        var updatedAt: Date
    }

    private struct CacheKey: Hashable {
        let instanceId: String
        let workspaceId: String
    }

    static let shared = AidenWorkspaceEnvironmentCache()
    private static let maxMemoryEntries = 8
    private static let maxMemoryBytes = 12 * 1_048_576
    private let directory: URL
    private let maximumBytes = 8 * 1_048_576
    private var memorySnapshots: [CacheKey: (snapshot: Snapshot, byteCount: Int)] = [:]
    private var memoryAccessOrder: [CacheKey] = []
    private var memoryTotalBytes = 0

    init(directory: URL? = nil) {
        self.directory = directory ?? FileManager.default.urls(
            for: .cachesDirectory,
            in: .userDomainMask
        )[0].appending(path: "AidenWorkspaceEnvironment", directoryHint: .isDirectory)
    }

    func load(instanceId: String, workspaceId: String) -> Snapshot? {
        let key = CacheKey(instanceId: instanceId, workspaceId: workspaceId)
        if let cached = memorySnapshots[key] {
            touchMemoryEntry(key)
            return cached.snapshot
        }
        if let currentData = try? Data(contentsOf: file(instanceId: instanceId, workspaceId: workspaceId)),
           let current = try? JSONDecoder().decode(Snapshot.self, from: currentData) {
            rememberInMemory(current, byteCount: currentData.count, key: key)
            return current
        }
        let legacyURL = legacyFile(instanceId: instanceId, workspaceId: workspaceId)
        guard let legacyData = try? Data(contentsOf: legacyURL),
              let legacy = try? JSONDecoder().decode(Snapshot.self, from: legacyData) else { return nil }
        try? persist(legacy, instanceId: instanceId, workspaceId: workspaceId)
        try? FileManager.default.removeItem(at: legacyURL)
        if memorySnapshots[key] == nil {
            rememberInMemory(legacy, byteCount: legacyData.count, key: key)
        }
        return legacy
    }

    func store(
        index: AidenWorkspaceFileIndex,
        instanceId: String,
        workspaceId: String
    ) throws {
        let retained = load(instanceId: instanceId, workspaceId: workspaceId)?.documents ?? [:]
        let documents: [String: AidenWorkspaceFileDocument]
        if index.directoryPath != nil {
            documents = retained
        } else {
            let idByPath = Dictionary(
                uniqueKeysWithValues: index.entries.lazy.filter { $0.kind == .file }.map { ($0.displayPath, $0.id) }
            )
            var remapped: [String: AidenWorkspaceFileDocument] = [:]
            for (id, document) in retained {
                guard let currentID = idByPath[document.displayPath] else { continue }
                remapped[currentID] = currentID == id ? document : AidenWorkspaceFileDocument(
                    id: currentID,
                    displayPath: document.displayPath,
                    content: document.content,
                    version: document.version,
                    truncated: document.truncated,
                    warning: document.warning
                )
            }
            documents = remapped
        }
        try persist(
            Snapshot(
                index: index,
                documents: documents,
                updatedAt: Date()
            ),
            instanceId: instanceId,
            workspaceId: workspaceId
        )
    }

    func remove(instanceId: String, workspaceId: String) {
        invalidateMemoryEntry(CacheKey(instanceId: instanceId, workspaceId: workspaceId))
        try? FileManager.default.removeItem(at: file(instanceId: instanceId, workspaceId: workspaceId))
        try? FileManager.default.removeItem(at: legacyFile(instanceId: instanceId, workspaceId: workspaceId))
    }

    func purge(instanceId: String, knownWorkspaceIds: Set<String> = []) {
        memorySnapshots = memorySnapshots.filter { $0.key.instanceId != instanceId }
        memoryAccessOrder.removeAll { $0.instanceId == instanceId }
        memoryTotalBytes = memorySnapshots.values.reduce(0) { $0 + $1.byteCount }
        let instanceDirectory = directory.appending(
            path: aidenSHA256Hex(instanceId),
            directoryHint: .isDirectory
        )
        try? FileManager.default.removeItem(at: instanceDirectory)
        // The legacy flat format encoded instance + workspace identity in its
        // filename but not its payload. Delete only names attributable from a
        // known workspace snapshot; never erase another desktop's unknown cache.
        for workspaceId in knownWorkspaceIds {
            try? FileManager.default.removeItem(
                at: legacyFile(instanceId: instanceId, workspaceId: workspaceId)
            )
        }
    }

    func store(
        document: AidenWorkspaceFileDocument,
        instanceId: String,
        workspaceId: String
    ) throws {
        var snapshot = load(instanceId: instanceId, workspaceId: workspaceId) ?? Snapshot(
            index: AidenWorkspaceFileIndex(snapshotId: "cached-files", entries: [], truncated: false, maxEntries: 4_000, maxDepth: 20, directoryPath: ""),
            documents: [:], updatedAt: Date())
        snapshot.documents = snapshot.documents.filter { $0.value.displayPath != document.displayPath }
        snapshot.documents[document.id] = document
        snapshot.updatedAt = Date()
        try persist(snapshot, instanceId: instanceId, workspaceId: workspaceId)
    }

    func document(reference: String, instanceId: String, workspaceId: String) -> AidenWorkspaceFileDocument? {
        guard let path = AidenWorkspaceFileLink.path(reference) else { return nil }
        return load(instanceId: instanceId, workspaceId: workspaceId)?.documents.values.first { $0.displayPath == path }
    }

    private func persist(_ snapshot: Snapshot, instanceId: String, workspaceId: String) throws {
        let destination = file(instanceId: instanceId, workspaceId: workspaceId)
        let parent = destination.deletingLastPathComponent()
        try FileManager.default.createDirectory(
            at: parent,
            withIntermediateDirectories: true,
            attributes: [.protectionKey: FileProtectionType.completeUntilFirstUserAuthentication]
        )
        var protectedParent = parent
        var dirValues = URLResourceValues()
        dirValues.isExcludedFromBackup = true
        try? protectedParent.setResourceValues(dirValues)
        var value = snapshot
        var data = try JSONEncoder().encode(value)
        if data.count > maximumBytes {
            value.documents = [:]
            data = try JSONEncoder().encode(value)
        }
        guard data.count <= maximumBytes else { return }
        try data.write(to: destination, options: [.atomic, .completeFileProtectionUntilFirstUserAuthentication])
        var protectedFile = destination
        var fileValues = URLResourceValues()
        fileValues.isExcludedFromBackup = true
        try? protectedFile.setResourceValues(fileValues)
        rememberInMemory(value, byteCount: data.count, key: CacheKey(instanceId: instanceId, workspaceId: workspaceId))
    }

    private func touchMemoryEntry(_ key: CacheKey) {
        if let existingIndex = memoryAccessOrder.firstIndex(of: key) {
            memoryAccessOrder.remove(at: existingIndex)
        }
        memoryAccessOrder.append(key)
    }

    private func rememberInMemory(_ snapshot: Snapshot, byteCount: Int, key: CacheKey) {
        if let previous = memorySnapshots.removeValue(forKey: key) {
            memoryTotalBytes = max(0, memoryTotalBytes - previous.byteCount)
        }
        guard byteCount <= Self.maxMemoryBytes else {
            memoryAccessOrder.removeAll { $0 == key }
            return
        }
        memorySnapshots[key] = (snapshot, byteCount)
        memoryTotalBytes += byteCount
        touchMemoryEntry(key)
        while memoryAccessOrder.count > Self.maxMemoryEntries || memoryTotalBytes > Self.maxMemoryBytes {
            let evicted = memoryAccessOrder.removeFirst()
            if let removed = memorySnapshots.removeValue(forKey: evicted) {
                memoryTotalBytes = max(0, memoryTotalBytes - removed.byteCount)
            }
        }
    }

    private func invalidateMemoryEntry(_ key: CacheKey) {
        if let removed = memorySnapshots.removeValue(forKey: key) {
            memoryTotalBytes = max(0, memoryTotalBytes - removed.byteCount)
        }
        memoryAccessOrder.removeAll { $0 == key }
    }

    private func file(instanceId: String, workspaceId: String) -> URL {
        directory
            .appending(path: aidenSHA256Hex(instanceId), directoryHint: .isDirectory)
            .appending(path: "\(aidenSHA256Hex(workspaceId)).json")
    }

    private func legacyFile(instanceId: String, workspaceId: String) -> URL {
        directory.appending(path: "\(aidenSHA256Hex("\(instanceId)\u{0}\(workspaceId)")).json")
    }
}

struct AidenWorkspaceFilesView: View {
    @Bindable var coordinator: AidenRemoteCoordinator
    let workspace: AidenWorkspace
    @State private var model: AidenWorkspaceFilesModel
    @State private var search = ""
    @State private var isShowingDocument = false
    let initialReference: String?

    init(
        coordinator: AidenRemoteCoordinator,
        workspace: AidenWorkspace,
        owner: AidenRemoteRequestContext,
        initialReference: String? = nil
    ) {
        self.initialReference = initialReference
        self.coordinator = coordinator
        self.workspace = workspace
        _model = State(initialValue: AidenWorkspaceFilesModel(workspace: workspace, owner: owner))
    }

    private var entries: [AidenWorkspaceFileEntry] {
        AidenWorkspaceFileTree.visible(model.index?.entries ?? [], expanded: model.expanded, search: search)
    }

    var body: some View {
        List {
            if model.isOfflineIndex {
                Section {
                    Label("Showing the last downloaded snapshot. Editing is disabled.", systemImage: "wifi.slash")
                        .foregroundStyle(.secondary)
                }
            }
            if let index = model.index, index.truncated {
                Section {
                    Label("This bounded index contains up to 4,000 entries and may be incomplete.", systemImage: "exclamationmark.triangle")
                }
            }
            Section("Files") {
                ForEach(entries) { entry in
                    Button {
                        Task {
                            if entry.kind == .directory {
                                await model.toggle(entry, coordinator: coordinator)
                            } else if await model.open(entry, coordinator: coordinator) {
                                isShowingDocument = true
                            }
                        }
                    } label: {
                        Label {
                            VStack(alignment: .leading, spacing: 2) {
                                Text(entry.name)
                                    .foregroundStyle(.primary)
                                Text(entry.displayPath)
                                    .font(.caption)
                                    .foregroundStyle(.secondary)
                                    .lineLimit(1)
                            }
                        } icon: {
                            Image(systemName: entry.kind == .directory ? (model.expanded.contains(entry.displayPath) ? "folder.fill" : "folder") : entry.kind == .symlink ? "link" : "doc.text")
                        }
                    }
                    .padding(.leading, CGFloat(min(12, entry.displayPath.split(separator: "/").count - 1)) * 12)
                    .disabled(entry.kind == .symlink || model.folders[entry.displayPath]?.isLoading == true)
                    .accessibilityValue(entry.kind == .directory ? (model.expanded.contains(entry.displayPath) ? "Expanded" : "Collapsed") : "")
                    if model.expanded.contains(entry.displayPath), model.folders[entry.displayPath]?.cursor != nil {
                        Button("Load more in \(entry.name)") { Task { await model.loadPage(directory: entry, coordinator: coordinator) } }
                            .disabled(model.folders[entry.displayPath]?.isLoading == true)
                    }
                }
                if model.folders[""]?.cursor != nil {
                    Button("Load more files") { Task { await model.loadPage(directory: nil, coordinator: coordinator) } }
                        .disabled(model.folders[""]?.isLoading == true)
                }
            }
        }
        .overlay {
            if model.isLoading && model.index == nil { ProgressView("Loading files…") }
        }
        .navigationTitle("Files")
        .searchable(text: $search, prompt: "Search loaded files")
        .refreshable { await model.load(coordinator: coordinator) }
        .task {
            await model.load(coordinator: coordinator)
            if let initialReference {
                if await model.openLink(initialReference, coordinator: coordinator) { isShowingDocument = true }
            }
        }
        .onAppear { model.setHapticsActive(true, coordinator: coordinator) }
        .onDisappear { model.setHapticsActive(false, coordinator: coordinator) }
        .sheet(isPresented: $isShowingDocument) {
            AidenWorkspaceFileEditorView(coordinator: coordinator, model: model)
        }
        .alert("Files", isPresented: Binding(
            get: { model.errorMessage != nil && !isShowingDocument },
            set: { if !$0 { model.errorMessage = nil } }
        )) {
            Button("OK", role: .cancel) { model.errorMessage = nil }
        } message: {
            Text(model.errorMessage ?? "The file operation failed.")
        }
    }
}

/// One workspace file. An `.html`/`.htm` file opens on Preview (a sandboxed,
/// themed page of the draft, so unsaved edits show) with a Source toggle.
private struct AidenWorkspaceFileEditorView: View {
    @Environment(\.dismiss) private var dismiss
    @Environment(\.aidenPalette) private var palette
    @Bindable var coordinator: AidenRemoteCoordinator
    @Bindable var model: AidenWorkspaceFilesModel
    @State private var isConfirmingDiscard = false
    @State private var isEditing = false
    @State private var mode: AidenWorkspaceHTMLPreview.Mode

    init(coordinator: AidenRemoteCoordinator, model: AidenWorkspaceFilesModel) {
        self.coordinator = coordinator
        self.model = model
        _mode = State(initialValue: model.document.map(AidenWorkspaceHTMLPreview.initialMode(for:)) ?? .source)
    }

    private var isDirty: Bool { model.isEdited }
    private var isHTML: Bool { model.document.map { AidenWorkspaceHTMLPreview.isHTML($0.displayPath) } ?? false }
    private var canPreview: Bool { model.document.map(AidenWorkspaceHTMLPreview.canPreview) ?? false }
    private var showsPreview: Bool { canPreview && mode == .preview }

    var body: some View {
        NavigationStack {
            Group {
                if showsPreview {
                    AidenWorkspaceHTMLPreviewPane(html: model.draft)
                } else if isEditing {
                    TextEditor(text: $model.draft)
                        .disabled(!model.canEditDocument || !model.isConnected(coordinator))
                        .scrollContentBackground(.hidden)
                        .font(.system(.body, design: .monospaced))
                        .padding(.horizontal, 8)
                } else {
                    ScrollView([.vertical, .horizontal]) {
                        LazyVStack(alignment: .leading, spacing: 4) {
                            ForEach(Array(AidenWorkspaceSourcePreview.lines(model.draft).enumerated()), id: \.offset) { line in
                                HStack(alignment: .top, spacing: 12) {
                                    Text(String(line.offset + 1)).foregroundStyle(.secondary).frame(minWidth: 40, alignment: .trailing)
                                    Text(line.element).textSelection(.enabled)
                                }
                            }
                        }.padding()
                    }
                    // Short files start at the top, where the page did.
                    .defaultScrollAnchor(.topLeading)
                    .font(.system(.body, design: .monospaced))
                    .padding(.horizontal, 8)
                }
            }
                .frame(maxWidth: .infinity, maxHeight: .infinity)
                .background(palette.canvas.ignoresSafeArea())
                .navigationTitle(model.document?.displayPath ?? "File")
                // The Preview/Source switch takes the title's place, and a
                // workspace often has several `index.html` files.
                .navigationSubtitle(isHTML ? (model.document?.displayPath ?? "") : "")
                .navigationBarTitleDisplayMode(.inline)
                .safeAreaInset(edge: .top, spacing: 0) {
                    if isHTML && !canPreview {
                        Text("This file is too large to preview.")
                            .font(.footnote)
                            .foregroundStyle(palette.secondary)
                            .frame(maxWidth: .infinity)
                            .padding(.horizontal, 16)
                            .padding(.vertical, 8)
                    }
                }
                .safeAreaInset(edge: .bottom) {
                    if let message = model.errorMessage {
                        VStack(spacing: 8) {
                            Text(message).font(.footnote).foregroundStyle(.secondary)
                            if model.isConflicted {
                                Button("Reload from computer") {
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
                            if isDirty && model.canEditDocument {
                                isConfirmingDiscard = true
                            } else {
                                dismiss()
                            }
                        }
                    }
                    if isHTML {
                        ToolbarItem(placement: .principal) {
                            Picker("View", selection: modeSelection) {
                                Text("Preview").tag(AidenWorkspaceHTMLPreview.Mode.preview)
                                Text("Source").tag(AidenWorkspaceHTMLPreview.Mode.source)
                            }
                            .pickerStyle(.segmented)
                            .fixedSize()
                            .disabled(!canPreview)
                        }
                    }
                    ToolbarItem(placement: .confirmationAction) {
                        if !isEditing {
                            Button("Edit") {
                                mode = .source
                                isEditing = true
                            }
                                .disabled(!model.canEditDocument || !model.isConnected(coordinator))
                        } else {
                        Button("Save") { Task { _ = await model.save(coordinator: coordinator) } }
                            .disabled(
                                !isDirty || model.isSaving || !model.canEditDocument ||
                                !model.isConnected(coordinator) || model.document?.truncated == true
                            )
                        }
                    }
                }
        }
        .interactiveDismissDisabled(isDirty && model.canEditDocument)
        .confirmationDialog("Discard unsaved changes?", isPresented: $isConfirmingDiscard) {
            Button("Discard Changes", role: .destructive) { dismiss() }
            Button("Keep Editing", role: .cancel) {}
        }
        .onChange(of: model.document?.id) {
            // A save can give the file a new handle. Words typed since it went
            // out keep the editor open.
            guard !isDirty else { return }
            isEditing = false
            mode = model.document.map(AidenWorkspaceHTMLPreview.initialMode(for:)) ?? .source
        }
    }

    /// Edit shows Source. Preview while editing shows the draft as a page and
    /// keeps editing on, so Save stays one tap away.
    private var modeSelection: Binding<AidenWorkspaceHTMLPreview.Mode> {
        Binding(
            get: { canPreview ? mode : .source },
            set: { mode = $0 }
        )
    }
}

#if DEBUG
/// The editor for the DEBUG workspace fixture; the editor itself stays private.
struct AidenWorkspaceFileEditorFixtureHost: View {
    let coordinator: AidenRemoteCoordinator
    let model: AidenWorkspaceFilesModel

    var body: some View {
        AidenWorkspaceFileEditorView(coordinator: coordinator, model: model)
    }
}
#endif

/// A workspace page in the sandboxed preview: scripts on, no network, Aiden's
/// theme underneath the page's own styles. It has no base URL, so relative
/// resources (`style.css`, `img/a.png`) don't load.
private struct AidenWorkspaceHTMLPreviewPane: View {
    let html: String

    @Environment(AidenAppearanceStore.self) private var appearance
    @Environment(\.aidenPalette) private var palette
    @Environment(\.aidenCodeTypography) private var codeTypography
    @Environment(\.colorScheme) private var colorScheme
    @Environment(\.dynamicTypeSize) private var dynamicTypeSize
    @State private var pendingLink: URL?
    @State private var failed = false
    @State private var reloadKey = 0

    /// The sandboxed view loads once, so a new theme, draft or Retry gets a
    /// new view.
    private struct LoadKey: Hashable {
        let themeCSS: String
        let htmlHash: Int
        let reload: Int
    }

    private var themeCSS: String {
        AidenHTMLPreviewTheme.css(
            palette: palette,
            colorScheme: colorScheme,
            uiFont: appearance.uiFont(for: colorScheme),
            codeFont: codeTypography.font,
            bodySize: AidenMarkdownMetrics.bodySize(for: dynamicTypeSize)
        )
    }

    var body: some View {
        content
            .frame(maxWidth: .infinity, maxHeight: .infinity)
            .background(palette.canvas.ignoresSafeArea())
            .aidenOpenLinkConfirmation($pendingLink)
    }

    @ViewBuilder
    private var content: some View {
        if failed {
            VStack(spacing: 14) {
                Image(systemName: "exclamationmark.triangle")
                    .font(.title2)
                    .foregroundStyle(palette.warning)
                    .accessibilityHidden(true)
                Text("Couldn't display this page.")
                    .font(.callout)
                    .foregroundStyle(palette.foreground)
                    .multilineTextAlignment(.center)
                Button("Retry") {
                    failed = false
                    reloadKey += 1
                }
                .frame(minHeight: 44)
            }
            .padding(24)
        } else {
            let css = themeCSS
            AidenSandboxedHTMLView(
                html: html,
                allowsScripts: true,
                themeCSS: css,
                scrolls: true,
                onLinkOffer: { pendingLink = $0 },
                onFailure: { failed = true }
            )
            .id(LoadKey(themeCSS: css, htmlHash: html.hashValue, reload: reloadKey))
        }
    }
}
