import SwiftUI

/// The composer's chip while the Agent Slider is on: the stop's name, or
/// Custom. It opens the slider, which sits with the chip.
struct AidenAgentSliderChip: View {
    @Environment(\.aidenComposerDoubleTapGuard) private var doubleTapGuard
    @Bindable var model: AidenChatViewModel
    let state: AidenAgentSliderState

    var body: some View {
        Button {
            if doubleTapGuard?.consumeDriftedDoubleTap() == true { return }
            model.isAgentSliderPresented = true
        } label: {
            AidenComposerModelChipLabel(
                provider: model.selectedProvider,
                modelID: model.selectedModel?.id,
                modelLabel: state.currentStop?.label ?? String(localized: "Custom"),
                thinkingLevel: nil
            )
            .contentShape(Rectangle())
        }
        .buttonStyle(.plain)
        .modifier(AidenAgentSliderPresenter(model: model))
        .accessibilityLabel("Agent Slider")
        .accessibilityValue(AidenAgentSliderSheet.valueText(state, model: model))
        .accessibilityHint("Opens the Agent Slider")
        .accessibilityIdentifier("aiden.composer.agentSlider")
    }
}

extension EnvironmentValues {
    /// The chat screen the composer belongs to, so the Agent Slider can tell
    /// an iPhone Duo fold's rebuild from the person closing it.
    @Entry var aidenChatScreen: AidenChatScreen?
}

/// The Model sheet: the stop's name and its model, the track, every other
/// model, and the way back to the usual stop. A popover beside the chip at
/// regular width, and a sheet sized to its content on a phone.
struct AidenAgentSliderSheet: View {
    @Environment(\.dismiss) private var dismiss
    @Environment(\.aidenPalette) private var palette
    @Bindable var model: AidenChatViewModel
    @State private var path: [AidenModelPickerPage] = []
    @State private var contentHeight: CGFloat = 0
    @State private var detent: PresentationDetent = .medium
    /// The navigation bar and grabber above the content in a sheet, taller
    /// with the title at larger text sizes.
    @ScaledMetric(relativeTo: .headline) private var chromeHeight: CGFloat = 72

    static func valueText(_ state: AidenAgentSliderState, model: AidenChatViewModel) -> String {
        AidenAgentSliderResolver.valueText(
            state.views,
            position: state.position,
            customModelLabel: model.selectedModelDisplayLabel
        )
    }

    var body: some View {
        NavigationStack(path: $path) {
            ScrollView {
                if let state = model.agentSliderState {
                    AidenAgentSliderContent(
                        state: state,
                        customDetail: customDetail,
                        valueText: Self.valueText(state, model: model),
                        onSelect: { model.selectAgentSliderStop(id: $0) },
                        onStep: { model.stepAgentSlider($0) },
                        onUsual: { model.resetAgentSliderToHome() },
                        onOtherModels: { path = [.models] }
                    )
                    .onGeometryChange(for: CGFloat.self) { $0.size.height } action: { contentHeight = $0 }
                }
            }
            .scrollBounceBehavior(.basedOnSize)
            .background(AidenSettingsTokens.pageBackground(palette).ignoresSafeArea())
            .navigationTitle("Model")
            .navigationBarTitleDisplayMode(.inline)
            .toolbar { done }
            .navigationDestination(for: AidenModelPickerPage.self) { page in
                AidenModelPickerPageView(
                    page: page,
                    title: "Other models",
                    providers: model.visibleProviders,
                    selectedProviderId: model.selectedProviderId,
                    selectedModelId: model.selectedModelId,
                    selectedLevel: model.selectedThinkingLevel,
                    instanceId: model.owner.instanceId,
                    chatId: model.chat.id,
                    onOpen: { path.append($0) },
                    onSelect: { providerId, modelId, level in
                        model.selectModel(providerId: providerId, modelId: modelId, thinkingLevel: level)
                        path = []
                    }
                )
                .toolbar { done }
            }
        }
        .frame(idealWidth: 400, idealHeight: path.isEmpty ? fittedHeight ?? 560 : 560)
        .presentationDetents([fitted, .large], selection: $detent)
        .presentationDragIndicator(.visible)
        // Or the sheet's own colour shows under the page as it grows.
        .presentationBackground(AidenSettingsTokens.pageBackground(palette))
        // A list to read and search needs the room; the slider is as tall as it is.
        .onChange(of: path.isEmpty) { _, isSlider in detent = isSlider ? fitted : .large }
        .onChange(of: fitted) { old, new in
            if detent == old { detent = new }
        }
    }

    private var fittedHeight: CGFloat? {
        contentHeight > 0 ? contentHeight + chromeHeight : nil
    }

    private var fitted: PresentationDetent { fittedHeight.map { .height($0) } ?? .medium }

    private var customDetail: String {
        AidenAgentSliderStopView.pair(
            model.selectedModelDisplayLabel, AidenAgentSliderResolver.effortLabel(model.selectedThinkingLevel)
        )
    }

    private var done: some ToolbarContent {
        // Plain: the thumb is the one filled thing on the sheet.
        ToolbarItem(placement: .topBarTrailing) {
            Button {
                dismiss()
            } label: {
                Label("Done", systemImage: "checkmark")
            }
            .accessibilityIdentifier("aiden.agentSlider.done")
        }
    }
}

/// The slider's page, from plain values.
struct AidenAgentSliderContent: View {
    @Environment(\.aidenReduceMotion) private var reduceMotion
    @Environment(AidenHapticCenter.self) private var haptics: AidenHapticCenter?
    let state: AidenAgentSliderState
    /// The chat's model and effort while it is off every stop.
    let customDetail: String
    let valueText: String
    let onSelect: (String) -> Void
    let onStep: (Int) -> Bool
    let onUsual: () -> Void
    let onOtherModels: () -> Void
    @State private var shown = AidenAgentSliderShown()
    @State private var glide = AidenAgentSliderGlide()

    private static let reasonStays: Duration = .seconds(3)

    var body: some View {
        VStack(spacing: 0) {
            AidenAgentSliderHeading(state: state, customDetail: customDetail, shown: shown)
                .padding(.bottom, AidenSpacing.s)
            AidenAgentSliderTrack(
                state: state,
                valueText: valueText,
                glide: glide,
                shown: $shown,
                onSelect: onSelect,
                onStep: onStep
            )
            .padding(.bottom, AidenSpacing.s)
            AidenAgentSliderEnds(first: state.views.first?.label, last: state.views.last?.label)
                .padding(.bottom, AidenSpacing.xxl)
            AidenGroupedCard {
                AidenSettingsRow(title: "Other models", accessory: .chevron, action: onOtherModels)
                    .accessibilityIdentifier("aiden.agentSlider.otherModels")
                AidenSettingsRow(
                    title: "Back to my usual",
                    accessory: state.homeStop.map { .value("\($0.label)") } ?? .none,
                    disabledReason: state.homeStop?.reasonText.map { "\($0)" }
                ) {
                    shown.refused = nil
                    glide.run(reduceMotion: reduceMotion, haptics: haptics) {
                        shown.stop = state.homeIndex
                        onUsual()
                    } landed: {
                        shown.stop = nil
                    }
                }
                .disabled(!state.canResetToHome)
                .aidenAnimation(.change, value: state.canResetToHome)
                .accessibilityIdentifier("aiden.agentSlider.reset")
            }
            // The card's edge sits outside the track's, as on every grouped page.
            .padding(.horizontal, -AidenSpacing.s)
        }
        .padding(.horizontal, AidenSpacing.xxl)
        .padding(.vertical, AidenSpacing.s)
        .task(id: shown.refused) {
            guard case .said = shown.refused else { return }
            try? await Task.sleep(for: Self.reasonStays)
            if !Task.isCancelled { shown.refused = nil }
        }
    }
}

/// The stop's name, and under it its model and effort, or why a stop the
/// person reached for can't run. Both keep room for the longest of what they
/// can say, so nothing under them moves as the thumb does.
struct AidenAgentSliderHeading: View {
    @Environment(\.aidenPalette) private var palette
    let state: AidenAgentSliderState
    let customDetail: String
    let shown: AidenAgentSliderShown

    var body: some View {
        let stop = shown.stop.flatMap { state.views.indices.contains($0) ? state.views[$0] : nil } ?? state.currentStop
        let refused = shown.refused.flatMap { state.views.indices.contains($0.index) ? state.views[$0.index] : nil }
        VStack(spacing: AidenSpacing.xs) {
            ZStack(alignment: .bottom) {
                ForEach(state.views) { name($0.label).hidden() }
                name(Self.custom).hidden()
                name(stop?.label ?? Self.custom)
                    .aidenValueTransition()
                    .aidenAnimation(.change, value: stop?.id)
            }
            ZStack(alignment: .top) {
                ForEach(state.views) { view in
                    // A line of its own has air under it; a reason may use that.
                    if view.isAvailable {
                        line(view.detail).padding(.bottom, AidenSpacing.l).hidden()
                    } else {
                        line(view.refusal).hidden()
                    }
                }
                line(customDetail).padding(.bottom, AidenSpacing.l).hidden()
                line(refused?.refusal ?? stop?.detail ?? customDetail)
                    .contentTransition(.opacity)
                    .aidenAnimation(.change, value: refused?.id ?? stop?.id)
            }
        }
        .frame(maxWidth: .infinity)
        .accessibilityElement(children: .combine)
        .accessibilityAddTraits(.isHeader)
        .accessibilityIdentifier("aiden.agentSlider.heading")
    }

    private static let custom = String(localized: "Custom")

    private func name(_ text: String) -> some View {
        Text(verbatim: text)
            .aidenType(.pageTitle)
            .foregroundStyle(palette.foreground)
            .multilineTextAlignment(.center)
    }

    private func line(_ text: String) -> some View {
        Text(verbatim: text)
            .aidenType(.control)
            .foregroundStyle(palette.secondary)
            .multilineTextAlignment(.center)
    }
}

/// The names of the slider's two end stops, each under its own end.
private struct AidenAgentSliderEnds: View {
    @Environment(\.aidenPalette) private var palette
    let first: String?
    let last: String?

    var body: some View {
        HStack(alignment: .top, spacing: AidenSpacing.l) {
            Text(verbatim: first ?? "").frame(maxWidth: .infinity, alignment: .leading)
            Text(verbatim: last ?? "")
                .multilineTextAlignment(.trailing)
                .frame(maxWidth: .infinity, alignment: .trailing)
        }
        .aidenType(.footnote)
        .foregroundStyle(palette.secondary)
        .padding(.horizontal, AidenSpacing.xs)
        // The track says each stop's name.
        .accessibilityHidden(true)
    }
}

/// Presents the chat's Agent Slider from the model's presentation state, on
/// the composer's chip: a popover pointing at it at regular width, a sheet on
/// a phone. The model outlives an iPhone Duo fold, so the slider opens again
/// on the rebuilt chip; the old chip's close during the fold isn't the person
/// closing it.
private struct AidenAgentSliderPresenter: ViewModifier {
    @Bindable var model: AidenChatViewModel
    @Environment(\.aidenChatScreen) private var screen
    @State private var id = UUID()

    func body(content: Content) -> some View {
        content
            .popover(isPresented: isPresented, arrowEdge: .bottom) {
                AidenAgentSliderSheet(model: model)
                    .presentationCompactAdaptation(.sheet)
            }
            .onAppear { model.agentSliderPresentation.appeared(id) }
            .onDisappear { model.agentSliderPresentation.disappeared(id) }
    }

    private var isPresented: Binding<Bool> {
        Binding(
            get: { model.agentSliderPresentation.isShown(by: id) && model.agentSliderState != nil },
            set: { shown in
                if shown {
                    model.agentSliderPresentation.isPresented = true
                } else {
                    model.agentSliderPresentation.closed(by: id, whileRebuilding: screen?.isRebuilding == true)
                }
            }
        )
    }
}
