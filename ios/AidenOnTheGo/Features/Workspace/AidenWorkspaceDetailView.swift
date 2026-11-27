import SwiftUI

struct AidenWorkspaceDetailView: View {
    @Bindable var coordinator: AidenRemoteCoordinator
    let workspace: AidenWorkspace
    /// The workspace's own machine, which its chats and Settings read and write.
    let owner: AidenRemoteRequestContext
    /// What each of the workspace's chats is doing, from the Inbox.
    let chatRowStates: [String: AidenChatRowState]
    let onRemoved: () -> Void
    let onChatUpdated: @MainActor (AidenChat) -> Void
    let onChatRemoved: @MainActor (String) -> Void
    /// Opens a chat the workspace just made, over the workspace.
    let onOpenChat: @MainActor (AidenHostObjectID) -> Void

    init(
        coordinator: AidenRemoteCoordinator,
        workspace: AidenWorkspace,
        owner: AidenRemoteRequestContext,
        chatRowStates: [String: AidenChatRowState] = [:],
        onRemoved: @escaping () -> Void,
        onChatUpdated: @escaping @MainActor (AidenChat) -> Void = { _ in },
        onChatRemoved: @escaping @MainActor (String) -> Void = { _ in },
        onOpenChat: @escaping @MainActor (AidenHostObjectID) -> Void
    ) {
        self.coordinator = coordinator
        self.workspace = workspace
        self.owner = owner
        self.chatRowStates = chatRowStates
        self.onRemoved = onRemoved
        self.onChatUpdated = onChatUpdated
        self.onChatRemoved = onChatRemoved
        self.onOpenChat = onOpenChat
    }

    /// An open Settings sheet and what it saves through, fixed when it opens.
    @State private var settings: AidenWorkspaceSettingsPresentation?

    var body: some View {
        AidenWorkspaceChatsView(
            coordinator: coordinator,
            workspace: workspace,
            owner: owner,
            rowStates: chatRowStates,
            onChatUpdated: onChatUpdated,
            onChatRemoved: onChatRemoved,
            onOpenChat: onOpenChat
        )
        .toolbar {
            ToolbarItem(placement: .primaryAction) {
                Menu {
                    Button {
                        settings = Self.settingsContext(owner: owner, coordinator: coordinator)
                            .map(AidenWorkspaceSettingsPresentation.init(context:))
                    } label: {
                        Label("Workspace Settings", systemImage: "gearshape")
                    }
                } label: {
                    // A title as well as the symbol, for the side rail's overflow.
                    Label("Workspace menu", systemImage: AidenChromeSymbols.overflowMenu)
                }
            }
        }
        // Presented by item, so the sheet always has the context it opened with
        // and never draws empty.
        .sheet(item: $settings) { presentation in
            AidenWorkspaceSettingsView(
                coordinator: coordinator,
                workspace: workspace,
                context: presentation.context,
                onRemoved: {
                    settings = nil
                    onRemoved()
                }
            )
        }
        // A sheet that opened for another machine, or that follows the default
        // (Git), closes rather than save somewhere new.
        .onChange(of: owner) { _, _ in settings = nil }
        .onChange(of: coordinator.defaultInstanceId) { old, _ in
            if settings?.context.instanceId == old {
                settings = nil
            }
        }
    }
}

extension AidenWorkspaceDetailView {
    /// Settings save on the workspace's own machine, through its owner context,
    /// and only while the coordinator still holds that machine's pairing.
    @MainActor
    static func settingsContext(
        owner: AidenRemoteRequestContext,
        coordinator: AidenRemoteCoordinator
    ) -> AidenRemoteRequestContext? {
        coordinator.holds(owner) ? owner : nil
    }
}

/// An open Workspace Settings sheet, with the context it saves through.
struct AidenWorkspaceSettingsPresentation: Identifiable {
    let id = UUID()
    let context: AidenRemoteRequestContext
}
