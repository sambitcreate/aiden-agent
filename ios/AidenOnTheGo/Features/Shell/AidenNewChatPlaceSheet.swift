import SwiftUI

/// The whole of a pill's list, searchable: every computer, every folder (with
/// a new workspace or a scratch one), or every checkout of a repository. A
/// choice closes it.
struct AidenNewChatPlaceSheet: View {
    let list: AidenNewChatPlaceList
    let flow: AidenNewWorkChatFlow
    let model: AidenNewChatComposerModel
    let picker: AidenNewWorkPicker

    @Environment(\.dismiss) private var dismiss
    @Environment(\.aidenPalette) private var palette
    @Environment(AidenHapticCenter.self) private var haptics: AidenHapticCenter?
    @State private var query = ""

    private var instanceId: String? { picker.target?.instanceId }
    private var isSearching: Bool { !query.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty }

    private var title: LocalizedStringKey {
        switch list {
        case .computers: "Computer"
        case .folders: "Folder"
        case .worktrees: "Branch or worktree"
        }
    }

    private var searchPrompt: LocalizedStringKey {
        switch list {
        case .computers: "Search computers"
        case .folders: "Search folders"
        case .worktrees: "Search branches"
        }
    }

    var body: some View {
        NavigationStack {
            List {
                switch list {
                case .computers: computers
                case .folders: folders
                case .worktrees: checkouts
                }
            }
            .listStyle(.plain)
            .scrollContentBackground(.hidden)
            .background(palette.canvas.ignoresSafeArea())
            .searchable(text: $query, placement: .navigationBarDrawer(displayMode: .always), prompt: searchPrompt)
            .navigationTitle(title)
            .navigationBarTitleDisplayMode(.inline)
            .toolbar {
                ToolbarItem(placement: .cancellationAction) {
                    Button("Cancel") { dismiss() }
                        .accessibilityIdentifier("home.environment.cancel")
                }
            }
            .task(id: instanceId) {
                if list == .folders, let instanceId { await flow.refreshHomeFolders(on: instanceId) }
            }
        }
        .presentationDetents([.medium, .large])
        .presentationDragIndicator(.visible)
    }

    // MARK: Lists

    @ViewBuilder
    private var computers: some View {
        let machines = picker.machines.filter { matches([$0.label.name]) }
        ForEach(machines) { machine in
            row(
                machine.label.name, detail: machine.detail, isChosen: machine.id == instanceId,
                id: "home.environment.machine.\(machine.id)"
            ) { model.pick(machine.id, on: picker) }
                .disabled(!machine.canBePicked)
                .opacity(machine.canBePicked ? 1 : 0.5)
        }
        if machines.isEmpty { nothingFound }
    }

    @ViewBuilder
    private var folders: some View {
        let chosen = model.sendFolder(on: instanceId, using: flow)
        let choices = flow.newChatChoices(on: instanceId)
        let matching = AidenHomeWorktreeOptions.matchingFolders(choices.allWorkspaces, query: query)
        let offersJustChat = choices.home != nil && AidenHomeWorktreeOptions.matchesJustChat(query: query)
        if offersJustChat {
            row(
                AidenNewChatPlaceCopy.justChat, detail: AidenNewChatPlaceCopy.justChatDetail,
                isChosen: chosen == nil && model.newWorkspace == nil, id: "home.environment.justChat"
            ) { choose(nil) }
        }
        ForEach(matching) { folder in
            row(
                folder.name, detail: detail(for: folder), isChosen: chosen?.id == folder.id,
                id: "home.environment.folder.\(folder.id)"
            ) { choose(folder.id) }
        }
        if isSearching, matching.isEmpty, !offersJustChat { nothingFound }
        if !isSearching {
            Section {
                NavigationLink {
                    AidenNewWorkspaceForm(current: model.newWorkspace) { name, permission in
                        commit { model.makeWorkspace(.named(name), permission: permission) }
                    }
                } label: {
                    AidenTextRow(title: String(localized: "New workspace…"), detail: String(localized: "For ongoing work"))
                }
                .aidenListRow(hasDisclosure: true)
                .accessibilityIdentifier("home.environment.newWorkspace")
                row(
                    AidenNewChatPlaceCopy.scratch, detail: String(localized: "Its own place Aiden can clean up later"),
                    isChosen: model.newWorkspace?.kind == .scratch, id: "home.environment.scratch"
                ) {
                    model.makeWorkspace(.scratch, permission: AidenNewWorkChatFlow.storedDefaultPermission)
                }
            } header: {
                AidenListSectionHeader(title: String(localized: "Somewhere new"))
            }
        }
    }

    @ViewBuilder
    private var checkouts: some View {
        let options = model.worktrees.options(
            for: model.sendFolder(on: instanceId, using: flow), on: instanceId,
            startsInNewWorktree: model.startsInNewWorktree, using: flow
        )
        let matching = (options?.checkouts ?? []).filter { matches([$0.name, $0.branch]) }
        ForEach(matching) { checkout in
            row(
                checkout.branch.isEmpty ? checkout.name : checkout.branch,
                detail: checkout.branch.isEmpty ? nil : checkout.name,
                isChosen: options?.startsInNewWorktree == false && options?.selectedId == checkout.id,
                id: "home.environment.worktree.\(checkout.id)"
            ) { choose(checkout.id) }
        }
        if matching.isEmpty { nothingFound }
    }

    private var nothingFound: some View {
        Text("Nothing matches.")
            .aidenType(.rowValue)
            .foregroundStyle(palette.secondary)
            .padding(.horizontal, AidenSpacing.s)
            .aidenListRow()
    }

    // MARK: Rows

    private func row(
        _ title: String, detail: String?, isChosen: Bool, id: String, choose: @escaping () -> Void
    ) -> some View {
        Button { commit(choose) } label: {
            AidenTextRow(title: title, detail: detail, trailing: {
                Image(systemName: "checkmark")
                    .aidenType(.rowTitle)
                    .fontWeight(.semibold)
                    .foregroundStyle(palette.foreground)
                    .opacity(isChosen ? 1 : 0)
                    .accessibilityHidden(true)
            })
        }
        .buttonStyle(AidenTextRowButtonStyle())
        .aidenListRow()
        .accessibilityAddTraits(isChosen ? .isSelected : [])
        .accessibilityIdentifier(id)
    }

    private func choose(_ folder: String?) {
        if let instanceId { model.choose(folder: folder, on: instanceId) }
    }

    private func commit(_ choose: () -> Void) {
        choose()
        haptics?.play(.selection)
        dismiss()
    }

    private func matches(_ words: [String]) -> Bool {
        guard isSearching else { return true }
        let query = query.trimmingCharacters(in: .whitespacesAndNewlines)
        return words.contains { $0.localizedCaseInsensitiveContains(query) }
    }

    private func detail(for folder: AidenWorkspace) -> String? {
        switch (folder.repositoryName, folder.branchName ?? folder.git?.branch) {
        case let (repository?, branch?) where repository != folder.name: "\(repository) · \(branch)"
        case let (_, branch?): branch
        case let (repository?, nil) where repository != folder.name: repository
        default: nil
        }
    }
}

/// Names a workspace for the next chat and says what Aiden may do there. The
/// chat's own Send makes it.
private struct AidenNewWorkspaceForm: View {
    let onChoose: (String, AidenWorkspacePermission) -> Void

    @Environment(\.aidenPalette) private var palette
    @State private var name: String
    @State private var permission: AidenWorkspacePermission
    @FocusState private var isNaming: Bool

    init(current: AidenNewWorkspaceChoice?, onChoose: @escaping (String, AidenWorkspacePermission) -> Void) {
        self.onChoose = onChoose
        let name: String = if case .named(let name) = current?.kind { name } else { "" }
        _name = State(initialValue: name)
        _permission = State(initialValue: current?.permission ?? AidenNewWorkChatFlow.storedDefaultPermission)
    }

    private var trimmed: String { name.trimmingCharacters(in: .whitespacesAndNewlines) }

    var body: some View {
        Form {
            Section {
                TextField("Workspace name", text: $name)
                    .focused($isNaming)
                    .submitLabel(.done)
                    .onSubmit(choose)
                    .accessibilityIdentifier("newchat.workspaceName")
            }
            Section {
                Picker("Permission", selection: $permission) {
                    ForEach(AidenWorkspacePermission.allCases, id: \.self) { Text($0.title).tag($0) }
                }
                .pickerStyle(.inline)
                .labelsHidden()
            } header: {
                Text("Permission")
            } footer: {
                Text(permission.detail)
            }
        }
        .scrollContentBackground(.hidden)
        .background(AidenSettingsTokens.pageBackground(palette).ignoresSafeArea())
        .navigationTitle("New workspace")
        .navigationBarTitleDisplayMode(.inline)
        .toolbar {
            ToolbarItem(placement: .confirmationAction) {
                Button("Done", action: choose)
                    .disabled(trimmed.isEmpty)
                    .accessibilityIdentifier("newchat.workspaceDone")
            }
        }
        .onAppear { isNaming = true }
    }

    private func choose() {
        guard !trimmed.isEmpty else { return }
        onChoose(trimmed, permission)
    }
}
