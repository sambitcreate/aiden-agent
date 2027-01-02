import SwiftUI

// MARK: - Character

enum AidenBotCharacter {
    /// Matches the desktop's `DEFAULT_BOT_AVATAR` in renderer/shared/bots.ts.
    static let defaultRecipe = AidenBotAvatarRecipe(shape: .wisp, color: .lilac)
}

/// Local edits to a Bot's colour and shape.
struct AidenBotCharacterDraft: Equatable {
    private(set) var recipe: AidenBotAvatarRecipe

    init(avatar: AidenBotSemanticAvatar) {
        recipe = avatar.recipe
    }

    var color: AidenBotAvatarColor { recipe.color }
    var shape: AidenBotAvatarShape { recipe.shape }

    /// True when Reset would not change how the Bot looks.
    var isDefault: Bool {
        recipe.shape == AidenBotCharacter.defaultRecipe.shape
            && recipe.color == AidenBotCharacter.defaultRecipe.color
    }

    mutating func select(color: AidenBotAvatarColor) {
        recipe = AidenBotAvatarRecipe(shape: recipe.shape, color: color)
    }

    mutating func select(shape: AidenBotAvatarShape) {
        recipe = AidenBotAvatarRecipe(shape: shape, color: recipe.color)
    }

    mutating func reset() {
        recipe = AidenBotCharacter.defaultRecipe
    }

    /// The identity change to send, or nil when the Bot already looks like this.
    func identityPatch(comparedTo detail: AidenBotDetail) throws -> AidenBotIdentityPatch? {
        let next = AidenBotSemanticAvatar.recipe(recipe)
        guard next != detail.avatar.semantic else { return nil }
        return try AidenBotIdentityPatch(avatar: next)
    }
}

/// Colour swatches, shape choices, and Reset. Changes apply as soon as they
/// are tapped; `onChange` receives the updated draft.
struct AidenBotCharacterCard: View {
    let draft: AidenBotCharacterDraft
    let isEnabled: Bool
    let onChange: (AidenBotCharacterDraft) -> Void

    @Environment(\.aidenPalette) private var palette

    private let colorColumns = Array(repeating: GridItem(.flexible(), spacing: 12), count: 6)
    private let shapeColumns = Array(repeating: GridItem(.flexible(), spacing: 8), count: 8)

    var body: some View {
        VStack(alignment: .leading, spacing: 0) {
            LazyVGrid(columns: colorColumns, spacing: 14) {
                ForEach(AidenBotAvatarColor.allCases, id: \.self) { color in
                    Button {
                        var next = draft
                        next.select(color: color)
                        onChange(next)
                    } label: {
                        Circle()
                            .fill(color.swatch)
                            .frame(width: 34, height: 34)
                            .padding(4)
                            .background {
                                if draft.color == color {
                                    Circle().fill(palette.foreground.opacity(0.12))
                                }
                            }
                            .contentShape(Circle())
                    }
                    .buttonStyle(.plain)
                    .accessibilityLabel(color.displayName)
                    .accessibilityAddTraits(draft.color == color ? .isSelected : [])
                }
            }
            .padding(16)

            Divider().padding(.leading, 16)

            LazyVGrid(columns: shapeColumns, spacing: 8) {
                ForEach(AidenBotAvatarShape.allCases, id: \.self) { shape in
                    Button {
                        var next = draft
                        next.select(shape: shape)
                        onChange(next)
                    } label: {
                        AidenBotShapeSwatch(shape: shape, color: draft.color, size: 28)
                            .padding(6)
                            .background {
                                if draft.shape == shape {
                                    RoundedRectangle(cornerRadius: 12, style: .continuous)
                                        .fill(palette.foreground.opacity(0.12))
                                }
                            }
                            .contentShape(Rectangle())
                    }
                    .buttonStyle(.plain)
                    .accessibilityLabel(shape.displayName)
                    .accessibilityAddTraits(draft.shape == shape ? .isSelected : [])
                }
            }
            .padding(.horizontal, 12)
            .padding(.vertical, 14)

            Divider().padding(.leading, 16)

            Button("Reset to default") {
                var next = draft
                next.reset()
                onChange(next)
            }
            .disabled(draft.isDefault)
            .padding(16)
            .frame(maxWidth: .infinity, alignment: .leading)
        }
        .background(palette.raised, in: RoundedRectangle(cornerRadius: 20, style: .continuous))
        .disabled(!isEnabled)
    }
}

// MARK: - Delete

enum AidenBotDeletion {
    /// Hosts advertise this feature when `DELETE /bots/{id}` permanently
    /// deletes a Bot. Without it, phones do not offer Delete.
    static let hostFeature = "bot-delete-v1"

    static func isAvailable(
        hostFeatures: [String]?,
        canWriteBots: Bool,
        isConnected: Bool
    ) -> Bool {
        canWriteBots && isConnected && hostFeatures?.contains(hostFeature) == true
    }

    /// `machine` is the Bot's own machine; nil asks the selected one.
    @MainActor
    static func isAvailable(coordinator: AidenRemoteCoordinator, machine: String?) -> Bool {
        isAvailable(
            hostFeatures: coordinator.botServer(on: machine)?.features,
            canWriteBots: coordinator.botInstallation(on: machine)?.canWriteBots == true,
            isConnected: coordinator.botConnectionState(on: machine) == .connected
        )
    }

    /// Permanently erases the Bot on the paired Mac (`DELETE /bots/{id}`,
    /// 204; a 404 means it is already gone) and forgets it on this phone.
    @MainActor
    static func delete(
        botID: String,
        revision: String,
        coordinator: AidenRemoteCoordinator,
        machine: String?
    ) async throws {
        let context = try coordinator.botContext(on: machine)
        do {
            try await coordinator.remoteClient(for: context).deleteBot(id: botID, revision: revision)
        } catch {
            _ = await coordinator.handleCredentialRevocation(error, context: context)
            throw error
        }
        await forget(botID: botID, context: context, coordinator: coordinator)
    }

    /// Deletes a Bot from a list row: reads its current revision, then deletes
    /// it. A Bot that is already gone (deleted on another device) answers 404,
    /// which counts as deleted: it is forgotten here and its row drops.
    @MainActor
    static func deleteListed(
        botID: String,
        coordinator: AidenRemoteCoordinator,
        machine: String?
    ) async throws {
        let context = try coordinator.botContext(on: machine)
        do {
            let detail = try await coordinator.remoteClient(for: context).bot(id: botID)
            try await delete(botID: detail.id, revision: detail.revision, coordinator: coordinator, machine: machine)
        } catch  where isAlreadyGone(error) {
            await forget(botID: botID, context: context, coordinator: coordinator)
        } catch {
            _ = await coordinator.handleCredentialRevocation(error, context: context)
            throw error
        }
    }

    /// True for the Mac's answer about a Bot that no longer exists.
    static func isAlreadyGone(_ error: Error) -> Bool {
        if case AidenRemoteClientError.server(let statusCode, _) = error { return statusCode == 404 }
        return false
    }

    @MainActor
    private static func forget(
        botID: String,
        context: AidenRemoteRequestContext,
        coordinator: AidenRemoteCoordinator
    ) async {
        guard coordinator.holds(context) else { return }
        AidenBotRoutineControlStore.shared.purge(
            instanceID: context.instanceId, deviceID: context.deviceId, botID: botID)
        AidenBotPeerControlStore.shared.purge(instanceID: context.instanceId, deviceID: context.deviceId, botID: botID)
        // A deleted Bot has no row left to unpin it from.
        AidenDrawerPinsStore.shared.remove(
            AidenDrawerPin(
                kind: .bot,
                id: AidenHostObjectID(instanceId: context.instanceId, deviceId: context.deviceId, objectId: botID)
            ))
        _ = await coordinator.withRetainedInstallationData(for: context) {
            _ = try? await AidenBotCache.shared.removeBotAndStore(
                botId: botID,
                instanceId: context.instanceId,
                deviceId: context.deviceId
            )
            await AidenBotCache.shared.removeAvatars(
                instanceId: context.instanceId,
                deviceId: context.deviceId,
                botId: botID
            )
            await AidenChatDraftStore.shared.remove(
                instanceId: context.instanceId,
                chatId: AidenBotChatRoute.pathValue(botID: botID)
            )
        }
    }
}

/// The exact confirmation copy shared with desktop and Android.
struct AidenBotDeleteConfirmation: Equatable {
    let title: String
    let message: String
    let confirmTitle = "Delete Bot"

    init(botName: String) {
        let name = botName.trimmingCharacters(in: .whitespacesAndNewlines)
        title = "Delete \(name)?"
        message =
            "This permanently erases \(name)'s chat, memory, instructions, routines, files, and photo. This can't be undone."
    }
}

extension View {
    /// Asks before deleting a Bot, using the shared confirmation copy, on a
    /// small centred card with Cancel and a soft-red Delete Bot: the words
    /// carry the danger, not a banner.
    func aidenBotDeleteConfirmation(
        isPresented: Binding<Bool>,
        botName: String,
        onConfirm: @escaping () -> Void
    ) -> some View {
        modifier(AidenBotDeleteConfirmationModifier(isPresented: isPresented, botName: botName, onConfirm: onConfirm))
    }
}

private struct AidenBotDeleteConfirmationModifier: ViewModifier {
    @Binding var isPresented: Bool
    let botName: String
    let onConfirm: () -> Void

    /// The name stays on the card while it fades out after the caller clears it.
    @State private var shownName = ""

    func body(content: Content) -> some View {
        let copy = AidenBotDeleteConfirmation(botName: shownName)
        content
            .onChange(of: botName, initial: true) { _, name in
                if !name.isEmpty { shownName = name }
            }
            .aidenConfirmCover(
                isPresented: isPresented,
                onDismiss: { isPresented = false },
                card: {
                    AidenConfirmCard(
                        title: "\(copy.title)",
                        message: "\(copy.message)",
                        confirmTitle: "\(copy.confirmTitle)",
                        onCancel: { isPresented = false },
                        onConfirm: {
                            // The caller reads what it is deleting before the binding clears it.
                            onConfirm()
                            isPresented = false
                        }
                    )
                }
            )
    }
}
