import SwiftUI

/// Where a chat with no message starts.
enum AidenNewChatDestination: Hashable {
    /// The machine's Chats home: global settings, a private folder per chat.
    case justChat
    case workspace(id: String)
    /// A reusable workspace the sheet names.
    case newWorkspace
    /// An isolated workspace Aiden can clean up later.
    case scratch
}

/// The places a new-chat composer offers on a machine: Just chat when it lists
/// a Chats home, and its workspaces, most recently used first.
struct AidenNewChatChoices: Equatable {
    static let recentLimit = 3

    let home: AidenWorkspace?
    /// The latest few, plus the one the composer is on.
    let recents: [AidenWorkspace]
    let allWorkspaces: [AidenWorkspace]

    /// `listed` is everything the machine lists, for its Chats home;
    /// `existing` is what it offers as folders (unarchived, no home).
    /// `pinned` stays among the recents however old it is, once picked.
    init(listed: [AidenWorkspace], existing: [AidenWorkspace], pinned: String? = nil) {
        home = AidenNoWorkspace.home(in: listed)
        let sorted = existing.sorted {
            $0.updatedAt != $1.updatedAt ? $0.updatedAt > $1.updatedAt : $0.id < $1.id
        }
        var recents = Array(sorted.prefix(Self.recentLimit))
        if let pinned, !recents.contains(where: { $0.id == pinned }),
           let picked = sorted.first(where: { $0.id == pinned }) {
            recents.append(picked)
        }
        self.recents = recents
        allWorkspaces = sorted
    }
}

extension AidenWorkspacePermission {
    /// The permission chip's words.
    var chipTitle: String {
        switch self {
        case .full: String(localized: "Full access")
        case .ask: String(localized: "Ask first")
        case .none: String(localized: "No access")
        }
    }
}

/// The compose button's sheet: the new-chat composer, open and ready to type
/// in, with what Aiden may do there under it.
struct AidenNewChatSheet: View {
    let flow: AidenNewWorkChatFlow
    /// Opens on a workspace instead of Just chat (the dock's New workspace chat).
    var startsInWorkspace = false

    @Environment(\.aidenPalette) private var palette
    @Environment(\.dismiss) private var dismiss
    /// Whether the sheet is still up when a chat it started is made.
    @State private var presence = Presence()
    @State private var height: CGFloat = 0
    /// The navigation bar and grabber above the composer, taller with the
    /// title at larger text sizes.
    @ScaledMetric(relativeTo: .headline) private var chromeHeight: CGFloat = 72

    private final class Presence { var isUp = false }

    private var model: AidenNewChatComposerModel { flow.sheetComposer }
    private var instanceId: String? { flow.picker.target?.instanceId }

    var body: some View {
        NavigationStack {
            ScrollView {
                VStack(alignment: .leading, spacing: AidenSpacing.xs) {
                    AidenNewChatComposer(
                        flow: flow,
                        model: model,
                        picker: flow.picker,
                        staysOpen: true,
                        opensOn: startsInWorkspace && flow.newChatChoices(on: instanceId).recents.isEmpty ? .folders : nil
                    )
                    permissionLine
                }
                .padding(.horizontal, AidenSpacing.m)
                .padding(.vertical, AidenSpacing.s)
                .frame(maxWidth: AidenSettingsTokens.readableWidth)
                .frame(maxWidth: .infinity)
                .onGeometryChange(for: CGFloat.self) { $0.size.height } action: { height = $0 }
            }
            .scrollBounceBehavior(.basedOnSize)
            // Taller than its room at the largest text sizes: the pills show
            // first, then whatever is being typed.
            .defaultScrollAnchor(model.hasContent ? .bottom : .top)
            .background(palette.canvas.ignoresSafeArea())
            .navigationTitle("New chat")
            .navigationBarTitleDisplayMode(.inline)
            .toolbar {
                ToolbarItem(placement: .cancellationAction) {
                    Button("Cancel") { dismiss() }
                        .accessibilityIdentifier("newchat.cancel")
                }
                ToolbarItem(placement: .primaryAction) {
                    if model.canStartEmpty(on: instanceId, using: flow) {
                        Button("Start empty", action: startEmpty)
                            .disabled(!flow.canStart)
                            .accessibilityHint("Opens the chat with nothing sent yet.")
                            .accessibilityIdentifier("newchat.start")
                    }
                }
            }
        }
        .presentationDetents(height > 0 ? [.height((height + chromeHeight).rounded(.up))] : [.medium])
        .presentationDragIndicator(.visible)
        .onAppear {
            presence.isUp = true
            model.place = AidenNewChatSendPlace(isOnHome: { [presence] in presence.isUp }) { id in
                dismiss()
                flow.openChat(id)
            }
            model.begin(inWorkspace: startsInWorkspace, using: flow)
        }
        .onDisappear { presence.isUp = false }
    }

    /// What Aiden may do where the chat starts. Only a workspace the chat
    /// makes takes its permission from here.
    @ViewBuilder
    private var permissionLine: some View {
        if let permission = model.permission(on: instanceId, using: flow) {
            Group {
                if let newWorkspace = model.newWorkspace {
                    Menu {
                        Picker("Permission", selection: Binding(
                            get: { newWorkspace.permission },
                            set: { model.makeWorkspace(newWorkspace.kind, permission: $0) }
                        )) {
                            ForEach(AidenWorkspacePermission.allCases, id: \.self) { Text($0.title).tag($0) }
                        }
                    } label: {
                        HStack(spacing: AidenSpacing.xs) {
                            Text(permission.title)
                            AidenDisclosureMark(isExpanded: true)
                        }
                        .frame(minHeight: AidenSettingsTokens.minimumHitSize)
                        .contentShape(Rectangle())
                    }
                    .buttonStyle(.plain)
                    .accessibilityLabel("Permission")
                    .accessibilityValue(permission.title)
                    .accessibilityHint("Chooses what Aiden may do in the new workspace.")
                } else {
                    Text(permission.title)
                        .frame(minHeight: AidenSettingsTokens.minimumHitSize)
                        .accessibilityLabel("Permission, \(permission.title)")
                        .accessibilityHint("Set by the workspace. Change it in its settings.")
                }
            }
            .aidenType(.footnote)
            .foregroundStyle(palette.secondary)
            .aidenValueTransition()
            .padding(.horizontal, AidenSpacing.l)
            .aidenAnimation(.change, value: permission)
            .accessibilityIdentifier("newchat.permission")
        }
    }

    private func startEmpty() {
        let destination: AidenNewChatDestination
        var name = ""
        switch model.newWorkspace?.kind {
        case .named(let chosen): (destination, name) = (.newWorkspace, chosen)
        case .scratch: destination = .scratch
        case nil: destination = model.sendFolder(on: instanceId, using: flow).map { .workspace(id: $0.id) } ?? .justChat
        }
        let permission = model.newWorkspace?.permission
        dismiss()
        Task { @MainActor in
            await Task.yield()
            await flow.start(destination, workspaceName: name, permission: permission)
        }
    }
}
