import PhotosUI
import SwiftUI

/// What Edit asks of the Profile it was opened from, which holds the Bot and
/// sends every change.
struct AidenBotEditActions {
    /// A field was left: save it if it changed.
    let commit: (AidenBotProfileField) -> Void
    let choose: (AidenBotCharacterDraft) -> Void
    /// Starts the save and returns nil, or says why it can't be saved.
    let saveInstructions: (String) -> String?
    /// The Mac's Bot after another page here saved it.
    let adopt: (AidenBotDetail) -> Void
    let report: (String) -> Void
    /// Waits for the changes still on their way, then says the revision they left.
    let settle: @MainActor () async -> String?
    let delete: () -> Void
}

/// Profile → Edit: the Bot's face, name and purpose, and the pages behind them.
/// The fields save as they're left, so there is no Save.
struct AidenBotEditView<Photo: View>: View {
    @Bindable var coordinator: AidenRemoteCoordinator
    let machine: String?
    let detail: AidenBotDetail
    /// The Bot as the Mac last had it, without the changes still on their way.
    let confirmed: AidenBotDetail?
    let catalog: AidenBotCapabilityCatalog?
    @Binding var name: String
    @Binding var subtitle: String
    @Binding var editing: AidenBotProfileField?
    let avatarModel: AidenBotGeneratedAvatarModel?
    let canWrite: Bool
    let canDelete: Bool
    let actions: AidenBotEditActions
    /// The card that changes its photo.
    @ViewBuilder let photo: () -> Photo

    private enum Page: Hashable {
        case look, instructions, chatActivity
        case advanced(AidenBotAdvancedPage)
    }

    @Environment(\.aidenPalette) private var palette
    @State private var page: Page?
    @State private var chatActivity: AidenBotChatActivityModel?

    var body: some View {
        AidenLargeTitlePage("Edit") {
            face
            AidenBotIdentityFields(
                name: $name, subtitle: $subtitle, editing: $editing, isEnabled: canWrite, onCommit: actions.commit
            )
            AidenGroupedCard {
                AidenSettingsRow(title: "Instructions", accessory: .chevron, action: { page = .instructions })
                AidenSettingsRow(
                    title: "AI model",
                    accessory: modelName.map { .valueChevron("\($0)") } ?? .chevron,
                    action: { page = .advanced(.model) }
                )
                AidenSettingsRow(
                    title: "What it can use",
                    accessory: .valueChevron(detail.access.accessMode == .custom ? "What you picked" : "Everything"),
                    action: { page = .advanced(.access) }
                )
                if showsChatActivity {
                    AidenSettingsRow(
                        title: "Status line",
                        accessory: .valueChevron("\(AidenBotChatActivityCopy.label((detail.chatActivity ?? .standard).level))"),
                        action: openChatActivity
                    )
                }
            }
            if canDelete {
                AidenDangerTextRow("Delete \(detail.name)", action: actions.delete)
            }
        }
        .scrollDismissesKeyboard(.interactively)
        .navigationDestination(item: $page, destination: destination)
    }

    private var face: some View {
        VStack(spacing: AidenSpacing.xs) {
            AidenBotCanonicalAvatarView(
                coordinator: coordinator,
                machine: machine,
                botID: detail.id,
                avatar: detail.avatar,
                name: detail.name,
                size: AidenBotProfileHeader.faceSize,
                isDecorative: true
            )
            Button { page = .look } label: {
                Text("Change look or photo")
                    .aidenType(.control)
                    .fontWeight(.medium)
                    .multilineTextAlignment(.center)
                    .foregroundStyle(Color(aidenHex: palette.accentTextHex))
                    .frame(minHeight: AidenSettingsTokens.minimumHitSize)
                    .contentShape(Rectangle())
            }
            .buttonStyle(AidenPressStyle(scale: 1))
        }
        .frame(maxWidth: .infinity)
    }

    /// The model's name, once the Mac's list has one for it.
    private var modelName: String? {
        guard let chosen = detail.modelSelection else { return nil }
        return catalog?.providers.first { $0.id == chosen.providerId }?
            .models.first { $0.id == chosen.modelId }?.label
    }

    /// Revision 30: hidden unless the Mac announces `bot-activity-v1` and this phone holds
    /// `bot:activity`. It opens from the cached Bot, so it stays reachable offline.
    private var showsChatActivity: Bool {
        aidenBotShowsChatActivity(
            server: coordinator.botServer(on: machine),
            installation: coordinator.botInstallation(on: machine),
            hasBaseline: true
        )
    }

    @ViewBuilder
    private func destination(_ page: Page) -> some View {
        switch page {
        case .look:
            AidenBotLookView(
                coordinator: coordinator,
                machine: machine,
                detail: detail,
                avatarModel: avatarModel,
                canWrite: canWrite,
                onChoose: actions.choose,
                photo: photo
            )
        case .instructions:
            AidenBotInstructionsEditorView(
                initialText: detail.instructions, canSave: canWrite, onSave: actions.saveInstructions
            )
        case let .advanced(settings):
            AidenBotAdvancedView(
                coordinator: coordinator,
                machine: machine,
                botID: detail.id,
                page: settings,
                latest: confirmed,
                onSaved: actions.adopt,
                onSaveFailed: actions.report
            )
        case .chatActivity:
            if let chatActivity {
                AidenBotChatActivityView(
                    bot: detail,
                    canWrite: coordinator.botInstallation(on: machine)?.canWriteBots == true,
                    model: chatActivity
                )
            }
        }
    }

    private func openChatActivity() {
        // A model still saving keeps its own revision; reopening it must not fork a second writer.
        if chatActivity?.isSaving != true { chatActivity = makeChatActivity() }
        page = .chatActivity
    }

    private func makeChatActivity() -> AidenBotChatActivityModel {
        let botID = detail.id
        let opened = (confirmed ?? detail).revision
        let settle = actions.settle
        // The pairing this page opens under; every request and result stays with it.
        let context = try? coordinator.botContext(on: machine)
        let isCurrent: @MainActor () -> Bool = { [coordinator] in context.map(coordinator.holds) == true }
        return AidenBotChatActivityModel(
            bot: confirmed ?? detail,
            save: { [coordinator] next, revision in
                guard let context else { throw AidenRemoteClientError.installationChanged }
                // A name still on its way as this opened moves the Bot on by one.
                let settled = await settle()
                return try await coordinator.remoteClient(for: context).updateBotIdentity(
                    id: botID,
                    revision: revision == opened ? settled ?? revision : revision,
                    patch: try AidenBotIdentityPatch(chatActivity: next)
                )
            },
            refresh: { [coordinator] in
                guard let context else { throw AidenRemoteClientError.installationChanged }
                return try await coordinator.remoteClient(for: context).bot(id: botID)
            },
            onSaved: { [adopt = actions.adopt] saved in
                // Another pairing's Bot is never shown, cached or reported here.
                if isCurrent() { adopt(saved) }
            },
            waitForConnection: { [coordinator, machine] hold in await coordinator.waitForBotConnection(on: machine, hold: hold) },
            isCurrent: isCurrent
        )
    }
}
