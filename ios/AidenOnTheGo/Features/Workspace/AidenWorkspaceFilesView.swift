import SwiftUI

/// A workspace's files as a tree of names. A folder opens in place and a file
/// opens over it.
struct AidenWorkspaceFilesView: View {
    @Bindable var coordinator: AidenRemoteCoordinator
    let workspace: AidenWorkspace
    let initialReference: String?
    let initialLine: Int?
    @Environment(\.aidenPalette) private var palette
    @State private var model: AidenWorkspaceFilesModel
    @State private var search = ""
    @State private var isShowingDocument = false
    /// Line to jump to when opening from a `file:line` reference; cleared when
    /// another file is opened manually from the tree.
    @State private var activeTargetLine: Int?
    /// The file on its way, for the mark on its row.
    @State private var opening: String?

    init(
        coordinator: AidenRemoteCoordinator,
        workspace: AidenWorkspace,
        owner: AidenRemoteRequestContext,
        initialReference: String? = nil,
        initialLine: Int? = nil
    ) {
        let parsed = initialReference.flatMap(AidenWorkspaceFileLink.parse)
        self.initialReference = parsed?.reference ?? initialReference
        self.initialLine = initialLine ?? parsed?.line
        self.coordinator = coordinator
        self.workspace = workspace
        _model = State(initialValue: AidenWorkspaceFilesModel(workspace: workspace, owner: owner))
    }

    private var hasFailed: Bool { model.index == nil && !model.isLoading && model.errorMessage != nil }

    /// What the tree can't show, said once over it.
    private var facts: [LocalizedStringKey] {
        var facts: [LocalizedStringKey] = []
        if model.isOfflineIndex { facts.append("Showing the last downloaded snapshot. Editing is disabled.") }
        if model.index?.truncated == true {
            facts.append("Only the first 4,000 files and folders are listed, so some may be missing.")
        }
        return facts
    }

    var body: some View {
        let entries = AidenWorkspaceFileTree.visible(model.index?.entries ?? [], expanded: model.expanded, search: search)
        List {
            ForEach(Array(facts.enumerated()), id: \.offset) { _, fact in
                AidenFileListNote(text: fact)
            }
            if hasFailed {
                AidenLoadFailureLine("Couldn't load the files.", reason: model.errorMessage) {
                    await model.load(coordinator: coordinator)
                }
                .listRowInsets(EdgeInsets(top: 0, leading: AidenSpacing.l, bottom: 0, trailing: AidenSpacing.l))
                .listRowSeparator(.hidden)
                .listRowBackground(Color.clear)
            } else if model.index == nil {
                ForEach(0..<6, id: \.self) { index in
                    AidenSkeletonRow(showsIcon: false, titleWidth: [0.3, 0.42, 0.26, 0.5, 0.36, 0.44][index], showsSubtitle: false)
                        .padding(.horizontal, AidenSpacing.s - AidenSettingsTokens.rowHPadding)
                        .accessibilityHidden(index > 0)
                        .aidenListRow()
                }
            } else if entries.isEmpty {
                AidenFileListNote(text: search.isEmpty ? "No files in this folder." : "No loaded file matches. Open a folder to look further in.")
            }
            ForEach(entries) { entry in
                row(entry)
                if model.expanded.contains(entry.displayPath), model.folders[entry.displayPath]?.cursor != nil {
                    moreRow("Load more in \(entry.name)", depth: Self.depth(of: entry) + 1, folder: entry)
                }
            }
            if model.folders[""]?.cursor != nil {
                moreRow("Load more files", depth: 0, folder: nil)
            }
        }
        .listStyle(.plain)
        .environment(\.defaultMinListRowHeight, AidenSettingsTokens.minimumHitSize)
        .scrollContentBackground(.hidden)
        .background(palette.canvas.ignoresSafeArea())
        .aidenAnimation(.change, value: model.expanded)
        .aidenAnimation(.fade, value: model.index?.entries.count)
        .navigationTitle("Files")
        .navigationBarTitleDisplayMode(.inline)
        .searchable(text: $search, prompt: "Search loaded files")
        .refreshable { await model.load(coordinator: coordinator) }
        .task {
            await model.load(coordinator: coordinator)
            if let initialReference {
                if await model.openLink(initialReference, coordinator: coordinator) {
                    activeTargetLine = initialLine
                    isShowingDocument = true
                }
            }
        }
        .onAppear { model.setHapticsActive(true, coordinator: coordinator) }
        .onDisappear { model.setHapticsActive(false, coordinator: coordinator) }
        .sheet(isPresented: $isShowingDocument, onDismiss: { activeTargetLine = nil }) {
            AidenWorkspaceFileEditorView(
                coordinator: coordinator,
                model: model,
                targetLine: activeTargetLine
            )
        }
        .alert("Files", isPresented: Binding(
            get: { model.errorMessage != nil && !isShowingDocument && !hasFailed },
            set: { if !$0 { model.errorMessage = nil } }
        )) {
            Button("OK", role: .cancel) { model.errorMessage = nil }
        } message: {
            Text(model.errorMessage ?? "The file operation failed.")
        }
    }

    private static func depth(of entry: AidenWorkspaceFileEntry) -> Int {
        entry.displayPath.split(separator: "/").count - 1
    }

    private func row(_ entry: AidenWorkspaceFileEntry) -> some View {
        let isFolder = entry.kind == .directory
        let isExpanded = model.expanded.contains(entry.displayPath)
        let isReading = model.folders[entry.displayPath]?.isLoading == true || opening == entry.id
        return Button {
            Task { await tap(entry) }
        } label: {
            // Beside the name at every text size, since the mark is what
            // tells a folder from a file.
            HStack(spacing: AidenSpacing.s) {
                AidenTextRow(
                    title: entry.name,
                    detail: search.isEmpty ? nil : entry.displayPath,
                    isDimmed: entry.kind == .symlink
                )
                if isReading { AidenLateSpinner() }
                if isFolder { AidenDisclosureMark(isExpanded: isExpanded) }
            }
            .foregroundStyle(palette.secondary)
            .padding(.trailing, AidenSpacing.s)
            .contentShape(Rectangle())
        }
        .buttonStyle(AidenTextRowButtonStyle())
        .modifier(AidenFileIndent(depth: Self.depth(of: entry)))
        .disabled(entry.kind == .symlink || model.folders[entry.displayPath]?.isLoading == true)
        .accessibilityValue(isFolder ? (isExpanded ? Text("Expanded") : Text("Collapsed")) : Text(""))
        .aidenListRow()
    }

    private func tap(_ entry: AidenWorkspaceFileEntry) async {
        if entry.kind == .directory {
            await model.toggle(entry, coordinator: coordinator)
            return
        }
        opening = entry.id
        let didOpen = await model.open(entry, coordinator: coordinator)
        // Another file tapped since has the mark now.
        if opening == entry.id { opening = nil }
        if didOpen {
            activeTargetLine = nil
            isShowingDocument = true
        }
    }

    private func moreRow(_ title: LocalizedStringKey, depth: Int, folder: AidenWorkspaceFileEntry?) -> some View {
        let isReading = model.folders[folder?.displayPath ?? ""]?.isLoading == true
        return Button {
            Task { await model.loadPage(directory: folder, coordinator: coordinator) }
        } label: {
            HStack(spacing: AidenSpacing.s) {
                Text(title)
                    .aidenType(.control)
                    .foregroundStyle(palette.secondary)
                    .frame(maxWidth: .infinity, alignment: .leading)
                if isReading { AidenLateSpinner() }
            }
            .padding(.horizontal, AidenSpacing.s)
            .frame(minHeight: AidenSettingsTokens.minimumHitSize)
        }
        .buttonStyle(AidenTextRowButtonStyle())
        .modifier(AidenFileIndent(depth: depth))
        .disabled(isReading)
        .aidenListRow()
    }
}

/// How far in a row sits. Deep folders and the largest text stop the indent
/// before it takes the room the name needs.
private struct AidenFileIndent: ViewModifier {
    let depth: Int
    @Environment(\.dynamicTypeSize) private var dynamicTypeSize

    func body(content: Content) -> some View {
        let isLarge = dynamicTypeSize.isAccessibilitySize
        content.padding(.leading, CGFloat(min(depth, isLarge ? 4 : 8)) * (isLarge ? AidenSpacing.s : AidenSpacing.xl))
    }
}

private struct AidenFileListNote: View {
    let text: LocalizedStringKey
    @Environment(\.aidenPalette) private var palette

    var body: some View {
        Text(text)
            .aidenType(.footnote)
            .foregroundStyle(palette.secondary)
            .fixedSize(horizontal: false, vertical: true)
            .padding(.vertical, AidenSpacing.xs)
            .listRowInsets(EdgeInsets(top: 0, leading: AidenSpacing.xl, bottom: 0, trailing: AidenSpacing.xl))
            .listRowSeparator(.hidden)
            .listRowBackground(Color.clear)
    }
}

/// One workspace file. An `.html`/`.htm` or `.md`/`.markdown` file opens on
/// Preview with a Source toggle (or directly on Source for a `file:line` jump).
private struct AidenWorkspaceFileEditorView: View {
    @Environment(\.dismiss) private var dismiss
    @Environment(\.aidenPalette) private var palette
    @Environment(\.aidenCodeTypography) private var codeTypography
    @Bindable var coordinator: AidenRemoteCoordinator
    @Bindable var model: AidenWorkspaceFilesModel
    let targetLine: Int?
    @State private var isConfirmingDiscard = false
    @State private var isConfirmingReload = false
    @State private var isEditing = false
    @FocusState private var isWriting: Bool
    @State private var isReloading = false
    @State private var mode: AidenWorkspaceHTMLPreview.Mode

    init(
        coordinator: AidenRemoteCoordinator,
        model: AidenWorkspaceFilesModel,
        targetLine: Int? = nil
    ) {
        self.coordinator = coordinator
        self.model = model
        self.targetLine = targetLine
        _mode = State(initialValue: model.document.map {
            AidenWorkspaceMarkdownPreview.initialMode(for: $0, targetLine: targetLine)
        } ?? .source)
    }

    private var isDirty: Bool { model.isEdited }
    private var isHTML: Bool { model.document.map { AidenWorkspaceHTMLPreview.isHTML($0.displayPath) } ?? false }
    private var isMarkdown: Bool { model.document.map { AidenWorkspaceMarkdownPreview.isMarkdown($0.displayPath) } ?? false }
    private var isPreviewable: Bool { isHTML || isMarkdown }
    private var canPreview: Bool { model.document.map(AidenWorkspaceMarkdownPreview.canPreviewAny) ?? false }
    private var showsPreview: Bool { canPreview && mode == .preview }

    private var path: String { model.document?.displayPath ?? "" }
    /// The Preview and Source switch takes the title's place, and a workspace
    /// often has several `index.html` or `README.md` files, so the subtitle shows the whole path.
    private var subtitle: String { isPreviewable ? path : (path as NSString).deletingLastPathComponent }

    /// Why this copy can't be edited or saved, or drawn as a page.
    private var note: LocalizedStringKey? {
        if isEditing && model.isOffline(coordinator) { return "Not connected. You can keep typing, and save once your computer is back." }
        if isPreviewable && !canPreview { return "This file is too large to preview." }
        if model.isOfflineDocument { return "Showing the last downloaded copy. Editing is disabled." }
        if model.document?.truncated == true { return "Only the start of this file is here, so it can't be saved." }
        return nil
    }

    var body: some View {
        NavigationStack {
            page
                .frame(maxWidth: .infinity, maxHeight: .infinity)
                .background(palette.canvas.ignoresSafeArea())
                .aidenAnimation(.fade, value: showsPreview)
                .navigationTitle(path.isEmpty ? String(localized: "File") : (path as NSString).lastPathComponent)
                .navigationSubtitle(subtitle)
                .navigationBarTitleDisplayMode(.inline)
                .safeAreaInset(edge: .top, spacing: 0) {
                    if let note {
                        Text(note)
                            .aidenType(.footnote)
                            .foregroundStyle(palette.secondary)
                            .frame(maxWidth: .infinity, alignment: .leading)
                            .padding(.horizontal, AidenSpacing.xl)
                            .padding(.vertical, AidenSpacing.s)
                            .background(palette.canvas)
                            .transition(.opacity)
                    }
                }
                .aidenAnimation(.change, value: model.isOffline(coordinator))
                .safeAreaInset(edge: .bottom, spacing: 0) {
                    if let message = model.errorMessage { problem(message) }
                }
                .aidenAnimation(.change, value: model.errorMessage)
                .toolbar { bar }
        }
        .interactiveDismissDisabled(isDirty && model.canEditDocument)
        .aidenConfirmCover(isPresented: isConfirmingDiscard, onDismiss: keepEditing) {
            AidenConfirmCard(
                title: "Discard unsaved changes?",
                confirmTitle: "Discard Changes",
                cancelTitle: "Keep Editing",
                onCancel: keepEditing,
                onConfirm: {
                    isConfirmingDiscard = false
                    dismiss()
                }
            )
        }
        .aidenConfirmCover(isPresented: isConfirmingReload, onDismiss: keepEditing) {
            AidenConfirmCard(
                title: "Replace your changes?",
                message: "The computer's version takes the place of what you typed here.",
                confirmTitle: "Replace Changes",
                cancelTitle: "Keep Editing",
                onCancel: keepEditing,
                onConfirm: {
                    isConfirmingReload = false
                    reload()
                }
            )
        }
        .onChange(of: model.document?.displayPath) {
            // A save or reload on the same file can rotate its handle without
            // leaving edit mode; switching to another file resets the view.
            guard !isDirty else { return }
            isEditing = false
            mode = model.document.map {
                AidenWorkspaceMarkdownPreview.initialMode(for: $0, targetLine: targetLine)
            } ?? .source
        }
    }

    @ViewBuilder private var page: some View {
        if showsPreview && isHTML {
            AidenWorkspaceHTMLPreviewPane(html: model.draft)
        } else if showsPreview && isMarkdown {
            ScrollView {
                AidenMarkdownView(content: model.draft)
                    .padding(.horizontal, AidenSpacing.xl)
                    .padding(.vertical, AidenSpacing.m)
                    .aidenReadableColumn()
            }
            .accessibilityIdentifier("aiden.workspaceFile.markdownPreview")
        } else if isEditing {
            TextEditor(text: $model.draft)
                .disabled(!model.canEditDocument || isReloading)
                .scrollContentBackground(.hidden)
                .textInputAutocapitalization(.never)
                .autocorrectionDisabled()
                .font(codeTypography.swiftUIFont(relativeTo: .footnote))
                .foregroundStyle(palette.foreground)
                .padding(.horizontal, AidenSpacing.m)
                .focused($isWriting)
                .onAppear { isWriting = true }
        } else {
            AidenSourceText(text: model.draft, highlightedLine: targetLine)
        }
    }

    private func keepEditing() {
        isConfirmingDiscard = false
        isConfirmingReload = false
        isWriting = true
    }

    private func reload() {
        isReloading = true
        Task {
            defer { isReloading = false }
            await model.reloadDocument(coordinator: coordinator)
        }
    }

    @ToolbarContentBuilder private var bar: some ToolbarContent {
        ToolbarItem(placement: .cancellationAction) {
            Button("Done") {
                if isDirty && model.canEditDocument {
                    // First, so the keyboard slides away rather than being
                    // taken with the page under the question.
                    isWriting = false
                    isConfirmingDiscard = true
                } else {
                    dismiss()
                }
            }
        }
        if isPreviewable {
            ToolbarItem(placement: .principal) {
                Picker("View", selection: modeSelection) {
                    Text("Preview").tag(AidenWorkspaceHTMLPreview.Mode.preview)
                    Text("Source").tag(AidenWorkspaceHTMLPreview.Mode.source)
                }
                .pickerStyle(.segmented)
                .fixedSize()
                .disabled(!canPreview)
                .accessibilityIdentifier("aiden.workspaceFile.modePicker")
            }
        }
        ToolbarItem(placement: .confirmationAction) {
            if !isEditing {
                Button("Edit") {
                    mode = .source
                    isEditing = true
                }
                .disabled(!model.canEditDocument || !model.isConnected(coordinator))
            } else if model.isSaving {
                ProgressView().controlSize(.small).accessibilityLabel("Saving")
            } else {
                Button("Save") { Task { _ = await model.save(coordinator: coordinator) } }
                    .disabled(
                        !isDirty || !model.canEditDocument || isReloading ||
                        !model.isConnected(coordinator) || model.document?.truncated == true
                    )
            }
        }
    }

    private func problem(_ message: String) -> some View {
        VStack(alignment: .leading, spacing: 0) {
            Text(verbatim: message)
                .aidenType(.footnote)
                .foregroundStyle(palette.dangerText)
                .fixedSize(horizontal: false, vertical: true)
                .frame(maxWidth: .infinity, alignment: .leading)
            if model.isConflicted {
                Button {
                    if isDirty {
                        isWriting = false
                        isConfirmingReload = true
                    } else {
                        reload()
                    }
                } label: {
                    HStack(spacing: AidenSpacing.s) {
                        Text("Reload from computer")
                            .aidenType(.control)
                            .fontWeight(.semibold)
                            .foregroundStyle(palette.foreground)
                        if isReloading { AidenLateSpinner() }
                    }
                    .frame(minHeight: AidenSettingsTokens.minimumHitSize)
                    .contentShape(Rectangle())
                }
                .buttonStyle(AidenPressStyle(scale: 1))
                .disabled(isReloading)
            }
        }
        .padding(.horizontal, AidenSpacing.xl)
        .padding(.vertical, AidenSpacing.m)
        .background(palette.canvas.ignoresSafeArea(edges: .bottom))
        .transition(.opacity)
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

/// A file's text with quiet line numbers. Long lines scroll sideways.
/// When `highlightedLine` is provided (1-based), scrolls to and softly marks it.
private struct AidenSourceText: View {
    let text: String
    var highlightedLine: Int? = nil
    @Environment(\.aidenPalette) private var palette
    @Environment(\.aidenCodeTypography) private var codeTypography

    var body: some View {
        let lines = AidenWorkspaceSourcePreview.lines(text)
        let widest = String(lines.count)
        let target = highlightedLine.flatMap { (1...max(lines.count, 1)).contains($0) ? $0 : nil }
        ScrollViewReader { proxy in
            ScrollView([.vertical, .horizontal]) {
                // A lazy stack is only as wide as the lines it has drawn, so the
                // longest one holds the width.
                row(number: widest, last: widest, line: lines.max { $0.count < $1.count } ?? "", isHighlighted: false)
                    .hidden()
                    .accessibilityHidden(true)
                    .frame(height: 0)
                    .padding(.horizontal, AidenSpacing.xl)
                LazyVStack(alignment: .leading, spacing: AidenSpacing.xs) {
                    ForEach(Array(lines.enumerated()), id: \.offset) { line in
                        let lineNumber = line.offset + 1
                        row(
                            number: String(lineNumber),
                            last: widest,
                            line: line.element,
                            isHighlighted: target == lineNumber
                        )
                        .id(lineNumber)
                    }
                }
                .padding(.horizontal, AidenSpacing.xl)
                .padding(.vertical, AidenSpacing.m)
            }
            // Short files start at the top, where the page did.
            .defaultScrollAnchor(.topLeading)
            .font(codeTypography.swiftUIFont(relativeTo: .footnote))
            .onAppear {
                guard let target else { return }
                Task { @MainActor in
                    await Task.yield()
                    proxy.scrollTo(target, anchor: .center)
                }
            }
        }
    }

    private func row(number: String, last: String, line: String, isHighlighted: Bool) -> some View {
        HStack(alignment: .firstTextBaseline, spacing: AidenSpacing.l) {
            // As wide as the last number, so the text keeps one edge.
            Text(verbatim: last)
                .hidden()
                .overlay(alignment: .trailing) {
                    Text(verbatim: number)
                        .foregroundStyle(isHighlighted ? palette.accent : palette.secondary)
                }
                .accessibilityHidden(true)
            // An empty text has no baseline to sit the number on.
            Text(verbatim: line.isEmpty ? " " : line)
                .foregroundStyle(palette.foreground)
                .fixedSize()
                .textSelection(.enabled)
        }
        .padding(.vertical, isHighlighted ? 2 : 0)
        .padding(.horizontal, isHighlighted ? 4 : 0)
        .background(
            isHighlighted ? palette.softFill : Color.clear,
            in: RoundedRectangle(cornerRadius: 6, style: .continuous)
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
            AidenPlainNotice("Couldn't display this page.") {
                Button("Retry") {
                    failed = false
                    reloadKey += 1
                }
                .buttonStyle(AidenCapsuleButtonStyle(kind: .primary))
            }
            .padding(AidenSpacing.xxl)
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
