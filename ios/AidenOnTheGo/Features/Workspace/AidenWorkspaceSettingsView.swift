import SwiftUI

struct AidenWorkspaceSettingsView: View {
    @Environment(\.dismiss) private var dismiss
    @Environment(\.aidenPalette) private var palette
    @Environment(\.aidenReduceMotion) private var reduceMotion
    @Bindable var coordinator: AidenRemoteCoordinator
    /// The unsaved edits and the workspace they edit, held by the shell
    /// (`AidenWorkspaceSettingsSheet`) so a fold or a rename on the computer
    /// keeps them.
    @Bindable var draft: AidenWorkspaceSettingsDraft
    let onRemoved: () -> Void

    @State private var isConfirmingRemoval = false
    /// Why a Save or Remove sent nothing, shown at the top of the sheet,
    /// which stays open so the person reads it.
    @State private var refusalNotice: String?
    @State private var hapticScope = UUID()

    /// The workspace as the computer last described it.
    private var workspace: AidenWorkspace { draft.workspace }
    /// The machine this sheet saves on, fixed when it opened
    /// (`AidenRemoteCoordinator.updateWorkspaceOutcome(_:on:)`).
    private var context: AidenRemoteRequestContext { draft.context }

    /// The workspaces on this sheet's machine, which Remove keeps at least one of.
    private var machineWorkspaceCount: Int {
        coordinator.hosts.connection(for: context.instanceId)?.workspaces.count ?? 0
    }

    private var computerName: String {
        coordinator.hosts.connection(for: context.instanceId)?.installation.name ?? String(localized: "your computer")
    }

    private var canRemove: Bool { workspace.isManagedWorktree || machineWorkspaceCount > 1 }

    var body: some View {
        NavigationStack {
            AidenLargeTitlePage("Workspace Settings") {
                if let notice = refusalNotice ?? coordinator.workspaceSaveNotices[draft.id] {
                    AidenWorkspaceSaveNoticeRow(message: notice) {
                        if refusalNotice != nil {
                            refusalNotice = nil
                        } else {
                            coordinator.dismissWorkspaceSaveNotice(draft.id)
                        }
                    }
                    .padding(.horizontal, AidenSettingsTokens.captionHPadding)
                    .transition(.aidenArrive(reduceMotion: reduceMotion))
                }
                name
                access
                memory
                folder
                if canRemove { removal }
            }
            .aidenAnimation(.change, value: refusalNotice ?? coordinator.workspaceSaveNotices[draft.id])
            .scrollDismissesKeyboard(.interactively)
            .toolbar {
                ToolbarItem(placement: .cancellationAction) {
                    Button("Cancel") { dismiss() }
                }
                ToolbarItem(placement: .confirmationAction) {
                    Button("Save") {
                        if !draft.askAboutAccess() { save() }
                    }
                    .disabled(!draft.canSave || !coordinator.holds(context))
                }
            }
            .aidenConfirmCover(isPresented: draft.isAskingAboutAccess, onDismiss: draft.cancelAccess) {
                AidenConfirmCard(
                    title: "Change access to \(draft.permission.title)?",
                    message: "\(draft.permission.detail)",
                    confirmTitle: "Change to \(draft.permission.title)",
                    isDestructive: false,
                    onCancel: draft.cancelAccess,
                    onConfirm: {
                        guard draft.confirmAccess() else { return }
                        save()
                    }
                )
            }
            .aidenConfirmCover(isPresented: isConfirmingRemoval, onDismiss: { isConfirmingRemoval = false }) {
                AidenConfirmCard(
                    title: workspace.isManagedWorktree ? "Delete \(workspace.name)?" : "Remove \(workspace.name) from Aiden Agent?",
                    message: workspace.isManagedWorktree
                        ? "This destructive Git operation is performed by Aiden Agent using its persisted worktree ownership record."
                        : "The folder, its files, and chats remain on your computer, but the chats will no longer be listed. Delete the folder separately in your system file manager if you no longer need it.",
                    confirmTitle: workspace.isManagedWorktree ? "Delete Managed Worktree" : "Remove from Aiden Agent",
                    onCancel: { isConfirmingRemoval = false },
                    onConfirm: {
                        isConfirmingRemoval = false
                        remove()
                    }
                )
            }
        }
        // The shell's alert sits under this sheet, so an error from a page
        // pushed inside it (such as Git) says so here. A refused Save or
        // Remove leaves a notice on the workspace instead.
        .alert(
            "Aiden On The Go",
            isPresented: Binding(
                get: { coordinator.presentedError != nil },
                set: { if !$0 { coordinator.presentedError = nil } }
            )
        ) {
            Button("OK", role: .cancel) { coordinator.presentedError = nil }
        } message: {
            Text(coordinator.presentedError ?? "The operation could not be completed.")
        }
        .onAppear { coordinator.haptics.activate(scope: hapticScope) }
        .onDisappear { coordinator.haptics.deactivate(scope: hapticScope) }
    }
}

// MARK: - Groups

extension AidenWorkspaceSettingsView {
    private var name: some View {
        VStack(alignment: .leading, spacing: AidenSpacing.s) {
            AidenLabeledField("Name") {
                TextField("Name", text: $draft.name)
                    .submitLabel(.done)
            }
            if let nameOnComputer = draft.nameOnComputer {
                footnote("Renamed “\(nameOnComputer)” on your computer. Save to use the name above instead.")
            }
            footnote("Renaming updates Aiden Agent and paired clients. It does not rename the folder on disk.")
        }
        .aidenAnimation(.change, value: draft.nameOnComputer)
    }

    private var access: some View {
        VStack(alignment: .leading, spacing: AidenSpacing.s) {
            AidenSettingsSection("What Aiden may do here") {
                ForEach(AidenWorkspacePermission.allCases, id: \.self) { permission in
                    AidenRadioListRow(
                        title: "\(permission.title)",
                        subtitle: "\(permission.detail)",
                        isSelected: draft.permission == permission
                    ) { draft.permission = permission }
                        .accessibilityIdentifier("workspace-access-\(permission.rawValue)")
                }
            }
            if let permissionOnComputer = draft.permissionOnComputer {
                footnote("Changed to “\(permissionOnComputer.title)” on your computer. Save to use the choice above instead.")
            }
            footnote("This setting overrides the app default for this workspace.")
        }
        .aidenAnimation(.change, value: draft.permissionOnComputer)
    }

    private var memory: some View {
        VStack(alignment: .leading, spacing: AidenSpacing.s) {
            AidenGroupedCard {
                AidenSettingsRow(title: "Use memory", accessory: .toggle($draft.memoryEnabled))
            }
            if let memoryOnComputer = draft.memoryOnComputer {
                footnote(memoryOnComputer
                    ? "Memory was turned on on your computer. Save to use the setting above instead."
                    : "Memory was turned off on your computer. Save to use the setting above instead.")
            }
            footnote("When off, Aiden does not index this workspace or expose memory tools in its chats. Existing memory stays on your computer.")
        }
        .aidenAnimation(.change, value: draft.memoryOnComputer)
    }

    private var folder: some View {
        AidenGroupedCard {
            AidenSettingsRow(title: "Folder", accessory: .value(workspace.hasFolder ? "Connected" : "None"))
            if let repository = workspace.repositoryName {
                AidenSettingsRow(title: "Repository", accessory: .value("\(repository)"))
            }
            if workspace.isManagedWorktree {
                AidenSettingsRow(title: "Worktree", accessory: .value("Managed by Aiden"))
            }
        }
    }

    private var removal: some View {
        VStack(alignment: .leading, spacing: AidenSpacing.xs) {
            AidenDangerTextRow(workspace.isManagedWorktree ? "Delete Managed Worktree" : "Remove from Aiden Agent") {
                isConfirmingRemoval = true
            }
            footnote(workspace.isManagedWorktree
                ? "Deleting an Aiden-managed worktree removes its checkout and may remove its branch when safe."
                : "Its folder, files and chats stay on \(computerName), but its chats will no longer be listed.")
        }
    }

    private func footnote(_ text: LocalizedStringKey) -> some View {
        Text(text)
            .aidenType(.footnote)
            .foregroundStyle(palette.secondary)
            .fixedSize(horizontal: false, vertical: true)
            .frame(maxWidth: .infinity, alignment: .leading)
            .padding(.horizontal, AidenSettingsTokens.captionHPadding)
    }

    /// The edit shows at once and the sheet closes; the computer's answer
    /// settles it, and a failure puts the workspace back with a notice on it.
    /// Against the workspace as the computer last described it, so a field the
    /// person left alone stays as it is there. The coordinator keeps the queued
    /// save, so closing the sheet doesn't cancel it.
    private func save() {
        let changes = draft.changes
        // No dedupe key: each Save is its own edit, even on the same copy.
        guard coordinator.enqueueWorkspaceSave(
            workspace,
            name: changes.name,
            permission: changes.permission,
            memoryEnabled: changes.memoryEnabled,
            on: context
        ) != nil else {
            // Nothing was sent, so the sheet stays and says why.
            refuse(Self.refusal(on: coordinator, context: context))
            return
        }
        coordinator.haptics.play(.success, scope: hapticScope)
        dismiss()
    }

    /// The workspace goes from the list at once and the sheet closes; the
    /// coordinator keeps the queued removal, and a refusal brings the
    /// workspace back with a notice on it.
    private func remove() {
        guard coordinator.enqueueWorkspaceRemoval(workspace, on: context) != nil else {
            refuse(Self.refusal(on: coordinator, context: context))
            return
        }
        coordinator.haptics.play(
            .success,
            scope: hapticScope,
            dedupeKey: "workspace-remove:\(workspace.id):\(workspace.revision)"
        )
        onRemoved()
    }

    /// Shows why a tap sent nothing, with a warning haptic, and reads it to
    /// VoiceOver, since focus stays on the button the person pressed.
    private func refuse(_ notice: String) {
        refusalNotice = notice
        coordinator.haptics.play(.warning, scope: hapticScope)
        UIAccessibility.post(notification: .announcement, argument: notice)
    }

    /// Why a Save or Remove from this sheet sent nothing: its computer was
    /// paired again or is gone, or the computer no longer has the workspace.
    static func refusal(on coordinator: AidenRemoteCoordinator, context: AidenRemoteRequestContext) -> String {
        coordinator.holds(context)
            ? String(localized: "This workspace is no longer on your computer, so nothing was sent.")
            : String(localized: "This computer was paired again or removed, so nothing was sent. Close Workspace Settings and open them again.")
    }
}

/// An open Workspace Settings sheet's unsaved edits, and the workspace they
/// edit as the computer last described it.
@MainActor
@Observable
final class AidenWorkspaceSettingsDraft: Identifiable {
    /// The workspace, on its own machine.
    let id: AidenHostObjectID
    /// The machine the sheet saves on, fixed when it opened.
    let context: AidenRemoteRequestContext
    var name: String
    var permission: AidenWorkspacePermission
    var memoryEnabled: Bool
    /// The workspace as the computer last described it: what Save compares
    /// against and what the rest of the sheet shows.
    private(set) var workspace: AidenWorkspace
    /// The computer renamed the workspace while this sheet's name was edited.
    private var renamedOnComputer = false
    private var permissionChangedOnComputer = false
    private var memoryChangedOnComputer = false
    /// Save was pressed with a new access choice, and waits for a yes to it.
    private(set) var isAskingAboutAccess = false
    /// The workspace as the machine itself last confirmed it, without this
    /// phone's unanswered edits. Nil when the opener didn't know it.
    private var confirmed: AidenWorkspace?

    init(
        workspace: AidenWorkspace,
        id: AidenHostObjectID,
        context: AidenRemoteRequestContext,
        confirmed: AidenWorkspace? = nil
    ) {
        self.id = id
        self.context = context
        self.workspace = workspace
        self.confirmed = confirmed
        name = workspace.name
        permission = workspace.permission
        memoryEnabled = workspace.memoryEnabled
    }

    var trimmedName: String { name.trimmingCharacters(in: .whitespacesAndNewlines) }

    /// What Save sends: each field the person changed, and nil for the rest.
    var changes: (name: String?, permission: AidenWorkspacePermission?, memoryEnabled: Bool?) {
        (
            trimmedName == workspace.name ? nil : trimmedName,
            permission == workspace.permission ? nil : permission,
            memoryEnabled == workspace.memoryEnabled ? nil : memoryEnabled
        )
    }

    var canSave: Bool {
        let changes = changes
        return !trimmedName.isEmpty && (changes.name != nil || changes.permission != nil || changes.memoryEnabled != nil)
    }

    /// True when Save has to ask first, because it would change what Aiden may do.
    func askAboutAccess() -> Bool {
        isAskingAboutAccess = changes.permission != nil
        return isAskingAboutAccess
    }

    /// The person decided against it: the sheet and every edit stay.
    func cancelAccess() {
        isAskingAboutAccess = false
    }

    /// True once: the answer to the question that was asked.
    func confirmAccess() -> Bool {
        defer { isAskingAboutAccess = false }
        return isAskingAboutAccess
    }

    /// The name the computer gave the workspace while the person was editing
    /// theirs. Neither is dropped: the field keeps theirs, and this shows the
    /// computer's until they save, cancel or type the same.
    var nameOnComputer: String? {
        renamedOnComputer && trimmedName != workspace.name ? workspace.name : nil
    }

    /// The permission the computer set while the person had chosen another,
    /// shown the same way as `nameOnComputer`.
    var permissionOnComputer: AidenWorkspacePermission? {
        permissionChangedOnComputer && permission != workspace.permission ? workspace.permission : nil
    }

    /// The memory setting the computer chose while the person had changed it.
    var memoryOnComputer: Bool? {
        memoryChangedOnComputer && memoryEnabled != workspace.memoryEnabled ? workspace.memoryEnabled : nil
    }

    /// The workspace changed under the sheet (a rename on the computer, or
    /// this phone's own save settling). Fields the person hasn't touched
    /// follow it; edited ones stay as they set them. A field shows the
    /// computer's value beside theirs only when the computer's confirmed copy
    /// changed it, so this phone's own rollback is never blamed on the computer.
    func follow(_ latest: AidenWorkspace, confirmed latestConfirmed: AidenWorkspace? = nil) {
        let previousConfirmed = confirmed
        if let latestConfirmed { confirmed = latestConfirmed }
        guard latest != workspace else { return }
        func changedOnComputer<Value: Equatable>(_ field: KeyPath<AidenWorkspace, Value>) -> Bool {
            guard let previousConfirmed, let latestConfirmed else { return true }
            return previousConfirmed[keyPath: field] != latestConfirmed[keyPath: field]
        }
        if trimmedName == workspace.name {
            name = latest.name
        } else if latest.name != workspace.name, changedOnComputer(\.name) {
            renamedOnComputer = true
        }
        if permission == workspace.permission {
            permission = latest.permission
        } else if latest.permission != workspace.permission, changedOnComputer(\.permission) {
            permissionChangedOnComputer = true
        }
        if memoryEnabled == workspace.memoryEnabled {
            memoryEnabled = latest.memoryEnabled
        } else if latest.memoryEnabled != workspace.memoryEnabled, changedOnComputer(\.memoryEnabled) {
            memoryChangedOnComputer = true
        }
        workspace = latest
        // The computer already made that choice, so the question is moot.
        if changes.permission == nil { isAskingAboutAccess = false }
    }
}

/// The Workspace Settings sheet, held by the shell above the split/stack
/// switch. Opening or closing an iPhone Duo, or a rename on the computer,
/// rebuilds the workspace page, and the sheet and its edits outlive both.
@MainActor
@Observable
final class AidenWorkspaceSettingsSheet {
    private(set) var draft: AidenWorkspaceSettingsDraft?

    /// Opens the sheet on a workspace. The one already open on it keeps its edits.
    func present(
        _ workspace: AidenWorkspace,
        id: AidenHostObjectID,
        context: AidenRemoteRequestContext,
        confirmed: AidenWorkspace? = nil
    ) {
        if let draft, draft.id == id, draft.context.sharesLease(with: context) { return }
        draft = AidenWorkspaceSettingsDraft(workspace: workspace, id: id, context: context, confirmed: confirmed)
    }

    func close() {
        draft = nil
    }

    /// What the open sheet's workspace and machine are now. A workspace that
    /// was removed or archived, or a machine paired again or gone, closes it
    /// rather than save somewhere else.
    func follow(_ source: AidenWorkspaceSettingsSource) {
        guard let draft else { return }
        guard let latest = source.workspace, latest.id == draft.id.objectId,
              let owner = source.owner, owner.sharesLease(with: draft.context) else {
            close()
            return
        }
        draft.follow(latest, confirmed: source.confirmed)
    }

    /// The default machine changed. A sheet open on the old one closes, as
    /// its Git page follows the default.
    func defaultMachineChanged(from oldDefault: String?) {
        if let draft, draft.context.instanceId == oldDefault { close() }
    }
}

private extension AidenRemoteRequestContext {
    /// The same machine and pairing, as `AidenHostConnection.isLive` judges
    /// it. `generation` moves whenever a machine becomes the default, which
    /// changes nothing about where Settings save.
    func sharesLease(with other: AidenRemoteRequestContext) -> Bool {
        instanceId == other.instanceId && deviceId == other.deviceId && hostGeneration == other.hostGeneration
    }
}

/// An open Workspace Settings sheet's workspace and machine as they are now,
/// with nil for either once it's gone.
struct AidenWorkspaceSettingsSource: Equatable {
    var workspace: AidenWorkspace?
    var owner: AidenRemoteRequestContext?
    /// The workspace as its machine confirmed it, without this phone's
    /// unanswered edits.
    var confirmed: AidenWorkspace?

    @MainActor
    static func current(for id: AidenHostObjectID, on coordinator: AidenRemoteCoordinator) -> Self {
        let connection = coordinator.hosts.connection(for: id.instanceId)
        return AidenWorkspaceSettingsSource(
            workspace: AidenWorkspaceRoute.workspace(for: id, coordinator: coordinator),
            owner: try? connection?.requestContext(scope: .owner),
            confirmed: connection?.confirmedWorkspaces.first { $0.id == id.objectId }
        )
    }
}

extension EnvironmentValues {
    /// The shell's Workspace Settings sheet, which a workspace page opens.
    @Entry var aidenWorkspaceSettings: AidenWorkspaceSettingsSheet?
}

extension View {
    /// Presents the shell's Workspace Settings sheet. Applied above the
    /// split/stack switch (`.id(navigation.besideList)`), so neither that nor
    /// a workspace page's rebuild closes it.
    func aidenWorkspaceSettingsPresentation(
        _ sheet: AidenWorkspaceSettingsSheet,
        coordinator: AidenRemoteCoordinator,
        source: @escaping @MainActor (AidenHostObjectID) -> AidenWorkspaceSettingsSource,
        onRemoved: @escaping @MainActor (AidenHostObjectID) -> Void
    ) -> some View {
        modifier(AidenWorkspaceSettingsPresentation(
            sheet: sheet,
            coordinator: coordinator,
            source: source,
            onRemoved: onRemoved
        ))
    }
}

private struct AidenWorkspaceSettingsPresentation: ViewModifier {
    let sheet: AidenWorkspaceSettingsSheet
    let coordinator: AidenRemoteCoordinator
    let source: @MainActor (AidenHostObjectID) -> AidenWorkspaceSettingsSource
    let onRemoved: @MainActor (AidenHostObjectID) -> Void

    func body(content: Content) -> some View {
        content
            .sheet(item: Binding(get: { sheet.draft }, set: { if $0 == nil { sheet.close() } })) { draft in
                AidenWorkspaceSettingsView(coordinator: coordinator, draft: draft) {
                    sheet.close()
                    onRemoved(draft.id)
                }
            }
            .onChange(of: sheet.draft.map { source($0.id) }) { _, latest in
                if let latest { sheet.follow(latest) }
            }
            .onChange(of: coordinator.defaultInstanceId) { old, _ in
                sheet.defaultMachineChanged(from: old)
            }
    }
}

struct AidenWorkspaceDefaultApplication {
    /// Where this phone keeps the permission a new workspace starts with.
    static let permissionKey = "aiden.defaults.workspacePermission"

    let workspace: AidenWorkspace
    let feedback: AidenHapticEvent

    /// The workspace back with `permission`, or as it was when `update` returns nil.
    @MainActor
    static func applying(
        _ permission: AidenWorkspacePermission,
        to workspace: AidenWorkspace,
        update: (AidenWorkspacePermission) async -> AidenWorkspace?
    ) async -> AidenWorkspaceDefaultApplication {
        guard permission != workspace.permission else {
            return AidenWorkspaceDefaultApplication(workspace: workspace, feedback: .success)
        }
        guard let updated = await update(permission) else {
            return AidenWorkspaceDefaultApplication(workspace: workspace, feedback: .warning)
        }
        return AidenWorkspaceDefaultApplication(workspace: updated, feedback: .success)
    }
}

extension AidenWorkspacePermission {
    var title: String {
        switch self {
        case .full: "Full access"
        case .ask: "Ask before actions"
        case .none: "No access"
        }
    }

    var detail: String {
        switch self {
        case .full:
            "Aiden can use this workspace's approved tools without asking for each ordinary action. Consequential Git actions still require confirmation."
        case .ask:
            "Aiden asks before actions that need approval in this workspace."
        case .none:
            "Aiden can show existing chats but cannot use workspace tools."
        }
    }
}

/// The quiet note a refused Workspace Settings save leaves on its workspace,
/// on the workspace page and in its Settings, until the person dismisses it.
struct AidenWorkspaceSaveNoticeRow: View {
    @Environment(\.aidenPalette) private var palette
    let message: String
    let onDismiss: () -> Void

    var body: some View {
        HStack(alignment: .firstTextBaseline, spacing: AidenSpacing.m) {
            Text(message)
                .aidenType(.footnote)
                .foregroundStyle(palette.foreground)
                .fixedSize(horizontal: false, vertical: true)
                .frame(maxWidth: .infinity, alignment: .leading)
            Button(action: onDismiss) {
                Text("Dismiss")
                    .aidenType(.footnote)
                    .fontWeight(.semibold)
                    .foregroundStyle(palette.secondary)
                    .frame(minWidth: AidenSettingsTokens.minimumHitSize, minHeight: AidenSettingsTokens.minimumHitSize)
                    .contentShape(Rectangle())
            }
            .buttonStyle(AidenPressStyle(scale: 1))
        }
        .accessibilityElement(children: .contain)
        .accessibilityIdentifier("workspace-save-notice")
    }
}
