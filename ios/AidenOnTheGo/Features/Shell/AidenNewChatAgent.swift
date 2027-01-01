import SwiftUI

/// Whether a new-chat composer shows which model the chat starts on. It needs
/// the computer's own list, so an answer counts only for the computer shown.
struct AidenNewChatAgentMachine: Equatable, Sendable {
    enum State: Equatable, Sendable {
        case hidden
        case reading(machine: String)
        case known(machine: String)
    }

    enum Event: Equatable, Sendable {
        /// The composer is open on this computer. Nil when none can take a chat.
        case looked(at: String?)
        case read(machine: String, offersModels: Bool)
    }

    enum Effect: Equatable, Sendable {
        case read(String)
        case stop
    }

    private(set) var state: State = .hidden

    mutating func handle(_ event: Event) -> [Effect] {
        switch (state, event) {
        case (.hidden, .looked(nil)):
            return []
        case (.reading, .looked(nil)), (.known, .looked(nil)):
            state = .hidden
            return [.stop]
        case (.reading(let current), .looked(.some(let machine))) where current == machine:
            return []
        // What it showed last time stands while the list is read again.
        case (.known(let current), .looked(.some(let machine))) where current == machine:
            return [.read(machine)]
        case (_, .looked(.some(let machine))):
            state = .reading(machine: machine)
            return [.read(machine)]
        case (.reading(let current), .read(let machine, let offers)) where current == machine,
             (.known(let current), .read(let machine, let offers)) where current == machine:
            state = offers ? .known(machine: machine) : .hidden
            return []
        // Another computer's answer.
        case (_, .read):
            return []
        }
    }
}

/// The model a new chat starts on, before there is a chat to ask. It stands a
/// chat with nothing in it in for the new one, so the pill and the Model sheet
/// resolve exactly what the real chat will, and a choice is remembered for the
/// computer as it would be from a new chat's own composer.
@MainActor
@Observable
final class AidenNewChatAgent {
    /// The stand-in, once its computer has said what it offers.
    private(set) var chat: AidenChatViewModel?

    @ObservationIgnored private var machine = AidenNewChatAgentMachine()
    @ObservationIgnored private var reading = AidenTaskSlot<String>()
    @ObservationIgnored private var standIn: AidenChatViewModel?
    @ObservationIgnored private let coordinator: AidenRemoteCoordinator
    @ObservationIgnored private let preferences: AidenModelPreferenceStore

    init(coordinator: AidenRemoteCoordinator, preferences: AidenModelPreferenceStore) {
        self.coordinator = coordinator
        self.preferences = preferences
    }

    /// The composer opened, or its computer changed or came back.
    func look(at target: AidenNewWorkTarget?) {
        let reachable = target.flatMap { target in
            coordinator.hosts.connection(for: target.instanceId)?.connectionState == .connected ? target.instanceId : nil
        }
        tell(.looked(at: reachable))
    }

    /// Finished once the computer's list, if one is being read, is in.
    func settled() async { await reading.task?.value }

    /// The choice the first message carries, so a pick for a later chat can't
    /// change this one. It is the model on the pill, which is another one once
    /// the computer no longer offers what was picked. Nil, with nothing ever
    /// picked, leaves the chat to start where it would anyway.
    func selection(on instanceId: String) -> AidenChatModelSelection? {
        guard let chat, chat.owner.instanceId == instanceId, preferences.selection(for: instanceId) != nil
        else { return nil }
        return AidenChatModelSelection(
            providerId: chat.selectedProviderId, modelId: chat.selectedModelId, thinkingLevel: chat.selectedThinkingLevel
        )
    }

    private func tell(_ event: AidenNewChatAgentMachine.Event) {
        let effects = machine.handle(event)
        let shown: AidenChatViewModel? = if case .known = machine.state { standIn } else { nil }
        if shown !== chat { chat = shown }
        for effect in effects {
            switch effect {
            case .stop:
                reading.cancel()
                standIn = nil
            case .read(let instanceId):
                read(instanceId)
            }
        }
    }

    private func read(_ instanceId: String) {
        if let standIn, standIn.owner.instanceId != instanceId || !coordinator.isLive(standIn.owner) {
            self.standIn = nil
        }
        guard let model = standIn ?? makeStandIn(on: instanceId) else {
            tell(.read(machine: instanceId, offersModels: false))
            return
        }
        standIn = model
        reading.start(instanceId) { [weak self] in
            await model.loadModelsBeforeChat()
            guard !Task.isCancelled, let self, self.reading.finish(instanceId) else { return }
            self.tell(.read(machine: instanceId, offersModels: !model.visibleProviders.isEmpty))
        }
    }

    private func makeStandIn(on instanceId: String) -> AidenChatViewModel? {
        guard let owner = try? coordinator.ownerContext(for: instanceId) else { return nil }
        return AidenChatViewModel(
            coordinator: coordinator, chat: Self.unsentChat, owner: owner, modelPreferenceStore: preferences
        )
    }

    /// A Workspace chat with nothing sent and no model yet, as the Mac makes one.
    private static let unsentChat = AidenChat(
        id: "", workspaceId: "", title: "", providerId: nil, modelId: nil, messages: [],
        createdAt: .distantPast, updatedAt: .distantPast, revision: ""
    )
}

/// The model a new chat starts on: its name, with the level quieter. It opens
/// the Model sheet.
struct AidenNewChatModelPill: View {
    let chat: AidenChatViewModel
    @Binding var isPresented: Bool

    @AidenComposerActionSize private var height
    @Environment(\.aidenPalette) private var palette
    @Environment(\.dynamicTypeSize) private var dynamicTypeSize
    @Environment(\.verticalSizeClass) private var verticalSizeClass

    private var level: String? {
        guard let model = chat.selectedModel, model.thinkingLevels?.isEmpty == false else { return nil }
        return chat.selectedThinkingLevel.map(model.thinkingLabel(for:))
    }

    var body: some View {
        let name = chat.selectedModel?.label ?? String(localized: "Choose a model")
        // "Sonnet 4.5": the family says whose it is, and the level needs the room.
        let shortName = name.hasPrefix("Claude ") ? String(name.dropFirst("Claude ".count)) : name
        Button { isPresented = true } label: {
            let layout = dynamicTypeSize.isAccessibilitySize && verticalSizeClass != .compact
                ? AnyLayout(VStackLayout(alignment: .leading, spacing: 0))
                : AnyLayout(HStackLayout(spacing: AidenSpacing.xs + 2))
            layout {
                Text(verbatim: shortName)
                    .foregroundStyle(palette.foreground)
                // A long name gives way first: the level is the part that's chosen.
                if let level {
                    Text(verbatim: level)
                        .foregroundStyle(palette.secondary)
                        .layoutPriority(1)
                }
            }
            .aidenType(.control)
            .lineLimit(1)
            .aidenValueTransition()
            .padding(.horizontal, AidenSpacing.l + AidenNewChatCardLayout.reach)
            .frame(minHeight: height)
            .background(
                palette.softFill,
                in: RoundedRectangle(cornerRadius: height / 2, style: .continuous).inset(by: AidenNewChatCardLayout.reach)
            )
            .contentShape(Rectangle())
            .aidenAnimation(.change, value: [name, level])
        }
        .buttonStyle(AidenPressStyle())
        .popover(isPresented: $isPresented, arrowEdge: .bottom) {
            Group {
                if chat.agentSliderState != nil {
                    AidenAgentSliderSheet(model: chat)
                } else {
                    AidenModelPickerSheet(model: chat)
                        .frame(idealWidth: 400, idealHeight: 560)
                }
            }
            .presentationCompactAdaptation(.sheet)
        }
        .accessibilityLabel("Model")
        .accessibilityValue([name, level].compactMap(\.self).joined(separator: ", "))
        .accessibilityHint("Chooses the model this chat starts with.")
        .accessibilityIdentifier("home.composer.model")
    }
}
