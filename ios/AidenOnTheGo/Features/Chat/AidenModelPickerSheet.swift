import SwiftUI

/// One provider and the models of its that match the search.
struct AidenModelPickerSection: Identifiable, Equatable {
    let provider: AidenProvider
    let models: [AidenModel]
    var id: String { provider.id }

    /// The Mac's visible models by provider, narrowed to those whose own name
    /// or provider's name contains `query`.
    static func sections(_ providers: [AidenProvider], query: String) -> [Self] {
        let needle = query.trimmingCharacters(in: .whitespacesAndNewlines)
        return providers.compactMap { provider in
            let models = needle.isEmpty || provider.label.localizedCaseInsensitiveContains(needle)
                ? provider.models
                : provider.models.filter { $0.label.localizedCaseInsensitiveContains(needle) }
            return models.isEmpty ? nil : Self(provider: provider, models: models)
        }
    }
}

/// The chat's model picker. The composer's model chip and the Agent Slider's
/// Other models open it.
struct AidenModelPickerSheet: View {
    let model: AidenChatViewModel

    var body: some View {
        AidenModelPickerList(
            providers: model.visibleProviders,
            selectedProviderId: model.selectedProviderId,
            selectedModelId: model.selectedModelId,
            selectedLevel: model.selectedThinkingLevel
        ) { providerId, modelId, level in
            model.selectModel(providerId: providerId, modelId: modelId, thinkingLevel: level)
        }
    }
}

/// The models on a stack of their own, for the composer's model chip.
struct AidenModelPickerList: View {
    @Environment(\.dismiss) private var dismiss
    let providers: [AidenProvider]
    let selectedProviderId: String?
    let selectedModelId: String?
    let selectedLevel: String?
    /// Provider, model and level; no level for a model without them.
    let onSelect: (String, String, String?) -> Void
    @State private var path: [AidenModelPickerPage] = []

    var body: some View {
        NavigationStack(path: $path) {
            page(.models)
                .toolbar {
                    ToolbarItem(placement: .cancellationAction) {
                        Button {
                            dismiss()
                        } label: {
                            Label("Close", systemImage: "xmark")
                        }
                        .accessibilityIdentifier("aiden.modelPicker.close")
                    }
                }
                .navigationDestination(for: AidenModelPickerPage.self) { page($0) }
        }
    }

    private func page(_ page: AidenModelPickerPage) -> some View {
        AidenModelPickerPageView(
            page: page,
            title: "Models",
            providers: providers,
            selectedProviderId: selectedProviderId,
            selectedModelId: selectedModelId,
            selectedLevel: selectedLevel,
            onOpen: { path.append($0) },
            onSelect: {
                onSelect($0, $1, $2)
                dismiss()
            }
        )
    }
}

enum AidenModelPickerPage: Hashable {
    case models
    case levels(providerId: String, modelId: String)
}

/// A page of the model picker, for whichever stack it is on: the models, or
/// one model's levels.
struct AidenModelPickerPageView: View {
    @Environment(AidenHapticCenter.self) private var haptics: AidenHapticCenter?
    let page: AidenModelPickerPage
    /// The title of the page of models.
    let title: LocalizedStringKey
    let providers: [AidenProvider]
    let selectedProviderId: String?
    let selectedModelId: String?
    let selectedLevel: String?
    let onOpen: (AidenModelPickerPage) -> Void
    /// Provider, model and level; no level for a model without them.
    let onSelect: (String, String, String?) -> Void

    var body: some View {
        switch page {
        case .models:
            AidenModelPickerModels(
                title: title,
                providers: providers,
                selectedProviderId: selectedProviderId,
                selectedModelId: selectedModelId,
                selectedLevel: selectedLevel
            ) { provider, model in
                if model.thinkingLevels?.isEmpty == false {
                    onOpen(.levels(providerId: provider.id, modelId: model.id))
                } else {
                    select(provider.id, model.id, nil)
                }
            }
        case .levels(let providerId, let modelId):
            if let model = providers.first(where: { $0.id == providerId })?.models.first(where: { $0.id == modelId }) {
                AidenModelPickerLevels(
                    model: model,
                    selectedLevel: selectedProviderId == providerId && selectedModelId == modelId ? selectedLevel : nil
                ) { level in
                    select(providerId, modelId, level)
                }
            } else {
                // The Mac dropped the model while its levels were open.
                AidenPlainNotice("Model unavailable", message: String(localized: "Your computer no longer offers it."))
                    .frame(maxHeight: .infinity)
                    .modifier(AidenModelPickerBackground())
            }
        }
    }

    private func select(_ providerId: String, _ modelId: String, _ level: String?) {
        haptics?.play(.selection)
        onSelect(providerId, modelId, level)
    }
}

/// Every model the Mac offers, by provider. It's a list because a `Menu`
/// builds every model and every level's submenu before it opens, which froze
/// the app on a long catalog; a list builds only the rows on screen.
private struct AidenModelPickerModels: View {
    @Environment(\.aidenPalette) private var palette
    let title: LocalizedStringKey
    let providers: [AidenProvider]
    let selectedProviderId: String?
    let selectedModelId: String?
    let selectedLevel: String?
    let onOpen: (AidenProvider, AidenModel) -> Void
    @State private var query = ""
    /// Worked out when the catalog or the search changes, not on every draw.
    @State private var sections: [AidenModelPickerSection]

    init(
        title: LocalizedStringKey,
        providers: [AidenProvider],
        selectedProviderId: String?,
        selectedModelId: String?,
        selectedLevel: String?,
        onOpen: @escaping (AidenProvider, AidenModel) -> Void
    ) {
        self.title = title
        self.providers = providers
        self.selectedProviderId = selectedProviderId
        self.selectedModelId = selectedModelId
        self.selectedLevel = selectedLevel
        self.onOpen = onOpen
        _sections = State(initialValue: AidenModelPickerSection.sections(providers, query: ""))
    }

    var body: some View {
        List {
            ForEach(sections) { section in
                Section {
                    ForEach(section.models) { candidate in
                        let isSelected = selectedModelId == candidate.id && selectedProviderId == section.provider.id
                        AidenModelPickerRow(
                            model: candidate,
                            isSelected: isSelected,
                            selectedLevel: isSelected ? selectedLevel : nil
                        ) {
                            onOpen(section.provider, candidate)
                        }
                    }
                } header: {
                    AidenModelPickerHeader(title: section.provider.label)
                }
                .listRowBackground(AidenSettingsTokens.cardFill(palette))
            }
        }
        .modifier(AidenModelPickerBackground())
        .overlay {
            if sections.isEmpty, !query.isEmpty {
                AidenPlainNotice("No models match", message: String(localized: "Try another name or provider."))
            }
        }
        .searchable(text: $query, prompt: "Search models")
        .navigationTitle(title)
        .navigationBarTitleDisplayMode(.inline)
        .accessibilityIdentifier("aiden.modelPicker")
        .onChange(of: query) { sections = AidenModelPickerSection.sections(providers, query: query) }
        .onChange(of: providers) { sections = AidenModelPickerSection.sections(providers, query: query) }
    }
}

private struct AidenModelPickerBackground: ViewModifier {
    @Environment(\.aidenPalette) private var palette

    func body(content: Content) -> some View {
        content
            .scrollContentBackground(.hidden)
            .background(AidenSettingsTokens.pageBackground(palette).ignoresSafeArea())
    }
}

/// The composer's model chip when the Mac has no Agent Slider.
struct AidenModelPickerChip: View {
    let model: AidenChatViewModel
    let accessibilityValue: String
    @State private var isPresented = false

    var body: some View {
        Button {
            isPresented = true
        } label: {
            AidenComposerModelChipLabel(
                provider: model.selectedProvider,
                modelID: model.selectedModel?.id,
                modelLabel: model.selectedModel?.label ?? "Model",
                thinkingLevel: model.selectedModel?.thinkingLevels?.isEmpty == false
                    ? model.selectedThinkingLevel
                    : nil
            )
            .contentShape(Rectangle())
        }
        .buttonStyle(.plain)
        .popover(isPresented: $isPresented, arrowEdge: .bottom) {
            AidenModelPickerSheet(model: model)
                .frame(idealWidth: 400, idealHeight: 560)
                .presentationCompactAdaptation(.sheet)
        }
        .accessibilityLabel("Model")
        .accessibilityValue(accessibilityValue)
        .accessibilityIdentifier("aiden.composer.model")
    }
}

/// One model. Plain values and one root view, so the list can lay out a long
/// catalog without building its rows.
private struct AidenModelPickerRow: View {
    @Environment(\.aidenPalette) private var palette
    let model: AidenModel
    let isSelected: Bool
    let selectedLevel: String?
    let action: () -> Void

    private var hasLevels: Bool { model.thinkingLevels?.isEmpty == false }
    private var levelLabel: String? { hasLevels ? selectedLevel.map(model.thinkingLabel(for:)) : nil }

    var body: some View {
        Button(action: action) {
            HStack(spacing: AidenSpacing.m) {
                VStack(alignment: .leading, spacing: 2) {
                    Text(model.label)
                        .aidenType(.rowTitle)
                        .foregroundStyle(palette.foreground)
                    if let levelLabel {
                        Text(levelLabel)
                            .aidenType(.footnote)
                            .foregroundStyle(palette.secondary)
                    }
                }
                .frame(maxWidth: .infinity, alignment: .leading)
                if isSelected {
                    AidenModelPickerCheck()
                } else if hasLevels {
                    Image(systemName: "chevron.forward")
                        .aidenType(.footnote)
                        .fontWeight(.semibold)
                        .foregroundStyle(AidenSettingsTokens.chevron(palette))
                }
            }
            .contentShape(Rectangle())
        }
        .accessibilityLabel(model.label)
        .accessibilityValue(levelLabel ?? "")
        .accessibilityHint(hasLevels ? Text("Shows its thinking levels") : Text(verbatim: ""))
        .accessibilityAddTraits(isSelected ? .isSelected : [])
        .accessibilityIdentifier("aiden.modelPicker.model.\(model.id)")
    }
}

private struct AidenModelPickerCheck: View {
    @Environment(\.aidenPalette) private var palette

    var body: some View {
        Image(systemName: "checkmark")
            .aidenType(.rowTitle)
            .fontWeight(.medium)
            .foregroundStyle(palette.accent)
    }
}

private struct AidenModelPickerHeader: View {
    @Environment(\.aidenPalette) private var palette
    let title: String

    var body: some View {
        Text(title)
            .aidenType(.sectionCaption)
            .foregroundStyle(palette.secondary)
            .textCase(nil)
            .accessibilityAddTraits(.isHeader)
    }
}

/// A model's levels. Choosing one puts the chat on the model at that level.
private struct AidenModelPickerLevels: View {
    @Environment(\.aidenPalette) private var palette
    let model: AidenModel
    let selectedLevel: String?
    let onSelect: (String) -> Void

    var body: some View {
        List {
            ForEach(model.thinkingLevels ?? [], id: \.self) { level in
                Button {
                    onSelect(level)
                } label: {
                    HStack {
                        Text(model.thinkingLabel(for: level))
                            .aidenType(.rowTitle)
                            .foregroundStyle(palette.foreground)
                            .frame(maxWidth: .infinity, alignment: .leading)
                        if level == selectedLevel { AidenModelPickerCheck() }
                    }
                    .contentShape(Rectangle())
                }
                .accessibilityLabel(model.thinkingLabel(for: level))
                .accessibilityAddTraits(level == selectedLevel ? .isSelected : [])
                .accessibilityIdentifier("aiden.modelPicker.level.\(level)")
            }
            .listRowBackground(AidenSettingsTokens.cardFill(palette))
        }
        .modifier(AidenModelPickerBackground())
        .navigationTitle(model.label)
        .navigationBarTitleDisplayMode(.inline)
    }
}
