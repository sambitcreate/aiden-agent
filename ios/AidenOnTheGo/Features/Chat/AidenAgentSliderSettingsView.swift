import SwiftUI

/// Settings → Agent Slider: the paired computer's stops, read-only. The
/// slider is edited on the computer (Settings → Models & Context → Agent
/// Slider); here each stop shows its model and effort, or why it can't run,
/// and which one is the usual.
struct AidenAgentSliderSettingsView: View {
    @Bindable var coordinator: AidenRemoteCoordinator
    @Environment(\.aidenPalette) private var palette
    @State private var model = AidenAgentSliderSettingsModel()
    /// Each Try again reloads once; a newer one cancels the one before.
    @State private var attempt = 0

    private struct LoadKey: Hashable {
        let instanceId: String?
        let attempt: Int
    }

    var body: some View {
        AidenLargeTitlePage("Agent Slider") {
            if let catalog = model.catalog {
                if let slider = catalog.agentSlider {
                    AidenAgentSliderStopsCard(slider: slider, catalog: catalog)
                } else {
                    words(catalog.agentSliderUnreadable
                        ? "This version of Aiden can't read your computer's Agent Slider. Update Aiden on this phone to use it."
                        : "Your computer hasn't set up the Agent Slider. Set it up there in Settings → Models & Context → Agent Slider.")
                }
            } else if model.errorMessage == nil {
                // The stops' shape while the computer answers, not a spinner.
                AidenGroupedCard {
                    AidenSkeletonRow(showsIcon: false, titleWidth: 0.3)
                    AidenSkeletonRow(showsIcon: false, titleWidth: 0.4)
                    AidenSkeletonRow(showsIcon: false, titleWidth: 0.25)
                }
                .accessibilityElement(children: .ignore)
                .accessibilityLabel("Loading the Agent Slider")
                .accessibilityIdentifier("aiden.settings.agentSlider.loading")
            }
            if let errorMessage = model.errorMessage {
                VStack(alignment: .leading, spacing: AidenSpacing.m) {
                    Text(errorMessage)
                        .aidenType(.control)
                        .foregroundStyle(palette.dangerText)
                    Button("Try again") { attempt += 1 }
                        .buttonStyle(AidenCapsuleButtonStyle(kind: .soft))
                }
                .padding(.horizontal, AidenSettingsTokens.captionHPadding)
            }
        }
        .aidenAnimation(.fade, value: model.catalog == nil)
        .task(id: LoadKey(instanceId: coordinator.server?.instanceId, attempt: attempt)) {
            await model.load(instanceId: coordinator.server?.instanceId) { [coordinator] in
                guard let context = try? coordinator.requestContext() else { return nil }
                return .init(
                    read: { try await coordinator.remoteClient(for: context).modelCatalog() },
                    isCurrent: { coordinator.isCurrent(context) }
                )
            }
        }
    }

    private func words(_ text: LocalizedStringKey) -> some View {
        Text(text)
            .aidenType(.control)
            .foregroundStyle(palette.secondary)
            .padding(.horizontal, AidenSettingsTokens.captionHPadding)
    }
}

private struct AidenAgentSliderStopsCard: View {
    let slider: AidenAgentSlider
    let catalog: AidenModelCatalog

    var body: some View {
        let home = AidenAgentSliderResolver.homeStopIndex(slider)
        AidenGroupedCard(footer: "New chats start on the stop or model you last chose in a new chat on this phone, or else on the model you last used on your computer. Back to my usual returns a chat to your usual stop. Change the stops on your computer in Settings → Models & Context → Agent Slider.") {
            ForEach(Array(AidenAgentSliderResolver.views(for: slider, catalog: catalog).enumerated()), id: \.element.id) { index, view in
                AidenSettingsRow(
                    title: "\(view.label)",
                    subtitle: "\(view.detail)",
                    accessory: index == home ? .value("Your usual") : .none
                )
                .accessibilityIdentifier("aiden.settings.agentSlider.stop.\(view.id)")
            }
        }
    }
}
