import SwiftUI

/// Making a workspace without a folder, one at a time. A folder is added from
/// its own page (`AidenFolderPageModel`).
@MainActor
@Observable
final class AidenAddWorkspaceModel {
    enum Kind: Equatable, Sendable { case named, scratch }

    enum State: Equatable, Sendable {
        case idle
        case creating(Kind)
        case refused(Kind, String)
    }

    private(set) var state: State = .idle

    var isCreating: Bool {
        if case .creating = state { return true }
        return false
    }

    func refusal(of kind: Kind) -> String? {
        if case .refused(kind, let message) = state { return message }
        return nil
    }

    /// The workspace, once the computer has made it. A refusal is kept for the
    /// sheet to say, so the shell's alert has nothing left to repeat.
    func create(_ kind: Kind, name: String = "", coordinator: AidenRemoteCoordinator) async -> AidenWorkspace? {
        guard !isCreating else { return nil }
        state = .creating(kind)
        let outcome = await coordinator.createWorkspaceOutcome(kind == .scratch ? .scratch : .folderless(name: name))
        if case .success(let workspace) = outcome {
            state = .idle
            return workspace
        }
        guard outcome.isDefinitiveFailure else {
            state = .idle
            return nil
        }
        state = .refused(kind, coordinator.presentedError ?? String(localized: "Your computer didn't create the workspace."))
        coordinator.presentedError = nil
        return nil
    }
}

private enum AidenAddWorkspaceStep: Hashable {
    case name
    case folder(AidenFolderLocation)
}

/// Every way to add a workspace: an empty one, a scratch copy, or a folder the
/// computer's owner approved.
struct AidenAddWorkspaceSheet: View {
    @Bindable var coordinator: AidenRemoteCoordinator

    @Environment(\.dismiss) private var dismiss
    @Environment(\.aidenPalette) private var palette
    @State private var model = AidenAddWorkspaceModel()
    @State private var roots = AidenFolderRootsModel()
    @State private var path: [AidenAddWorkspaceStep] = []
    @State private var isConfirmingScratch = false
    @State private var hapticScope = UUID()
    @AppStorage(AidenWorkspaceDefaultApplication.permissionKey)
    private var defaultPermission = AidenWorkspacePermission.ask.rawValue

    private var computerName: String {
        coordinator.installationStore.activeInstallation?.name ?? String(localized: "your computer")
    }

    var body: some View {
        NavigationStack(path: $path) {
            AidenLargeTitlePage("Add workspace") {
                VStack(alignment: .leading, spacing: AidenSpacing.s) {
                    AidenGroupedCard {
                        AidenSettingsRow(
                            title: "New workspace", subtitle: "No folder, just chats and settings", accessory: .chevron
                        ) { path.append(.name) }
                        AidenSettingsRow(
                            title: "Scratch",
                            subtitle: "A separate copy Aiden makes and manages",
                            action: { isConfirmingScratch = true }
                        ) {
                            if model.state == .creating(.scratch) { ProgressView().controlSize(.small) }
                        }
                        .accessibilityValue(model.state == .creating(.scratch) ? Text("Creating") : Text(""))
                    }
                    .disabled(model.isCreating || coordinator.isMutating)
                    if let refusal = model.refusal(of: .scratch) {
                        AidenRefusalText(refusal)
                    }
                }
                .aidenAnimation(.change, value: model.state)
                folders
            }
            .toolbar {
                ToolbarItem(placement: .cancellationAction) {
                    Button { dismiss() } label: { Label("Close", systemImage: "xmark") }
                }
            }
            .navigationDestination(for: AidenAddWorkspaceStep.self) { step in
                switch step {
                case .name:
                    AidenNewWorkspacePage(model: model, computerName: computerName, isBusy: coordinator.isMutating) { name in
                        create(.named, name: name)
                    }
                case .folder(let location):
                    AidenFolderPageView(
                        coordinator: coordinator,
                        location: location,
                        onOpen: { path.append(.folder($0)) },
                        onCreated: { workspace in Task { await finish(workspace) } }
                    )
                }
            }
            .aidenConfirmCover(isPresented: isConfirmingScratch, onDismiss: { isConfirmingScratch = false }) {
                AidenConfirmCard(
                    title: "Create a managed scratch workspace?",
                    message: "Aiden Agent will create and manage the worktree on \(computerName).",
                    confirmTitle: "Create scratch",
                    isDestructive: false,
                    onCancel: { isConfirmingScratch = false },
                    onConfirm: {
                        isConfirmingScratch = false
                        create(.scratch)
                    }
                )
            }
        }
        .presentationDetents([.medium, .large])
        .presentationDragIndicator(.visible)
        .interactiveDismissDisabled(model.isCreating)
        .task { await roots.load(coordinator: coordinator) }
        .onAppear { coordinator.haptics.activate(scope: hapticScope) }
        .onDisappear { coordinator.haptics.deactivate(scope: hapticScope) }
    }

    @ViewBuilder private var folders: some View {
        VStack(alignment: .leading, spacing: AidenSpacing.s) {
            AidenSectionCaption("Folders on \(computerName)")
            if let loaded = roots.loaded {
                if loaded.roots.isEmpty {
                    footnote("No approved folders yet. Add one in Aiden Agent → Settings → Connections on \(computerName).")
                } else {
                    AidenGroupedCard(footer: "Only folders you approved on \(computerName) show here.") {
                        ForEach(loaded.roots) { root in
                            AidenSettingsRow(icon: "folder", title: "\(root.label)", accessory: .chevron) {
                                path.append(.folder(AidenFolderLocation(
                                    label: root.label, location: root.location, context: loaded.context
                                )))
                            }
                        }
                    }
                }
            } else if let failure = roots.failure {
                AidenLoadFailureLine("Couldn't load the folders.", reason: failure) { await roots.load(coordinator: coordinator) }
            } else {
                AidenGroupedCard {
                    AidenSkeletonRow(titleWidth: 0.4, showsSubtitle: false)
                    AidenSkeletonRow(titleWidth: 0.55, showsSubtitle: false).accessibilityHidden(true)
                }
            }
        }
        .aidenAnimation(.fade, value: roots.loaded?.roots)
        .aidenAnimation(.fade, value: roots.failure)
    }

    private func footnote(_ text: LocalizedStringKey) -> some View {
        Text(text)
            .aidenType(.footnote)
            .foregroundStyle(palette.secondary)
            .padding(.horizontal, AidenSettingsTokens.captionHPadding)
    }

    private func create(_ kind: AidenAddWorkspaceModel.Kind, name: String = "") {
        Task {
            if let workspace = await model.create(kind, name: name, coordinator: coordinator) {
                await finish(workspace)
            } else if model.refusal(of: kind) != nil {
                coordinator.haptics.play(.error, scope: hapticScope)
            }
        }
    }

    /// Gives the new workspace the permission this phone starts new ones with,
    /// then closes.
    private func finish(_ workspace: AidenWorkspace) async {
        let permission = AidenWorkspacePermission(rawValue: defaultPermission) ?? .ask
        let application = await AidenWorkspaceDefaultApplication.applying(permission, to: workspace) {
            await coordinator.updateWorkspace(workspace, permission: $0)
        }
        coordinator.haptics.play(
            application.feedback,
            scope: hapticScope,
            dedupeKey: "workspace-create:\(workspace.id):\(workspace.revision)"
        )
        dismiss()
    }
}

/// Naming a workspace that has no folder.
private struct AidenNewWorkspacePage: View {
    let model: AidenAddWorkspaceModel
    let computerName: String
    let isBusy: Bool
    let onCreate: (String) -> Void

    @State private var name = ""
    @FocusState private var isNaming: Bool
    @Environment(\.aidenPalette) private var palette

    private var trimmed: String { name.trimmingCharacters(in: .whitespacesAndNewlines) }
    private var canCreate: Bool { !trimmed.isEmpty && !model.isCreating && !isBusy }

    var body: some View {
        AidenLargeTitlePage("New workspace") {
            VStack(alignment: .leading, spacing: AidenSpacing.s) {
                AidenLabeledField("Name", error: model.refusal(of: .named)) {
                    TextField("Name", text: $name)
                        .submitLabel(.done)
                        .focused($isNaming)
                        .onSubmit { if canCreate { onCreate(trimmed) } }
                        .disabled(model.isCreating)
                }
                Text("It lives on \(computerName) with no folder. You can add one later from Aiden Agent.")
                    .aidenType(.footnote)
                    .foregroundStyle(palette.secondary)
                    .padding(.horizontal, AidenSettingsTokens.captionHPadding)
            }
        }
        .aidenBottomActionBar {
            AidenBusyButton("Create", isBusy: model.isCreating) { onCreate(trimmed) }
                .disabled(!canCreate)
        }
        .onAppear { isNaming = true }
    }
}
