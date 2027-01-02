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
            let models =
                needle.isEmpty || provider.label.localizedCaseInsensitiveContains(needle)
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

/// Every model the Mac offers, by provider, and a page of levels for a model
/// that has them. It's a list because a `Menu` builds every model and every
/// level's submenu before it opens, which froze the app on a long catalog; a
/// list builds only the rows on screen.
struct AidenModelPickerList: View {
    /// A model whose levels are open.
    private struct LevelsRoute: Hashable {
        let providerId: String
        let modelId: String
    }

    @Environment(\.dismiss) private var dismiss
    @Environment(\.aidenPalette) private var palette
    let providers: [AidenProvider]
    let selectedProviderId: String?
    let selectedModelId: String?
    let selectedLevel: String?
    /// Provider, model and level; no level for a model without them.
    let onSelect: (String, String, String?) -> Void
    @State private var path: [LevelsRoute] = []
    @State private var query = ""
    /// Worked out when the catalog or the search changes, not on every draw.
    @State private var sections: [AidenModelPickerSection]

    init(
        providers: [AidenProvider],
        selectedProviderId: String?,
        selectedModelId: String?,
        selectedLevel: String?,
        onSelect: @escaping (String, String, String?) -> Void
    ) {
        self.providers = providers
        self.selectedProviderId = selectedProviderId
        self.selectedModelId = selectedModelId
        self.selectedLevel = selectedLevel
        self.onSelect = onSelect
        _sections = State(initialValue: AidenModelPickerSection.sections(providers, query: ""))
    }

    var body: some View {
        NavigationStack(path: $path) {
            List {
                ForEach(sections) { section in
                    Section {
                        ForEach(section.models) { candidate in
                            let isSelected = isSelected(candidate, in: section.provider)
                            AidenModelPickerRow(
                                model: candidate,
                                isSelected: isSelected,
                                selectedLevel: isSelected ? selectedLevel : nil
                            ) {
                                open(candidate, in: section.provider)
                            }
                        }
                    } header: {
                        AidenModelPickerHeader(provider: section.provider)
                    }
                    .listRowBackground(palette.raised)
                }
            }
            .scrollContentBackground(.hidden)
            .background(palette.canvas)
            .overlay {
                if sections.isEmpty, !query.isEmpty {
                    ContentUnavailableView.search(text: query)
                }
            }
            .searchable(text: $query, prompt: "Search models")
            .navigationTitle("Models")
            .navigationBarTitleDisplayMode(.inline)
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
            .accessibilityIdentifier("aiden.modelPicker")
            .navigationDestination(for: LevelsRoute.self) { route in
                levels(for: route)
            }
        }
        .onChange(of: query) { sections = AidenModelPickerSection.sections(providers, query: query) }
        .onChange(of: providers) { sections = AidenModelPickerSection.sections(providers, query: query) }
    }

    @ViewBuilder
    private func levels(for route: LevelsRoute) -> some View {
        if let provider = providers.first(where: { $0.id == route.providerId }),
            let candidate = provider.models.first(where: { $0.id == route.modelId })
        {
            AidenModelPickerLevels(
                model: candidate,
                selectedLevel: isSelected(candidate, in: provider) ? selectedLevel : nil
            ) { level in
                select(candidate, in: provider, level: level)
            }
        } else {
            // The Mac dropped the model while its levels were open.
            ContentUnavailableView("Model unavailable", systemImage: "list.bullet")
        }
    }

    private func isSelected(_ candidate: AidenModel, in provider: AidenProvider) -> Bool {
        selectedModelId == candidate.id && selectedProviderId == provider.id
    }

    private func open(_ candidate: AidenModel, in provider: AidenProvider) {
        if candidate.thinkingLevels?.isEmpty == false {
            path.append(LevelsRoute(providerId: provider.id, modelId: candidate.id))
        } else {
            select(candidate, in: provider, level: nil)
        }
    }

    private func select(_ candidate: AidenModel, in provider: AidenProvider, level: String?) {
        onSelect(provider.id, candidate.id, level)
        dismiss()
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
            HStack(spacing: 8) {
                Text(model.label)
                    .foregroundStyle(palette.foreground)
                Spacer(minLength: 8)
                if let levelLabel {
                    Text(levelLabel).foregroundStyle(palette.secondary)
                }
                if isSelected {
                    Image(systemName: "checkmark").foregroundStyle(palette.accent)
                }
                if hasLevels {
                    Image(systemName: "chevron.forward")
                        .font(.footnote.weight(.semibold))
                        .foregroundStyle(palette.secondary)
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

private struct AidenModelPickerHeader: View {
    @Environment(\.aidenPalette) private var palette
    let provider: AidenProvider

    var body: some View {
        HStack(spacing: 6) {
            AidenProviderIcon(
                providerID: provider.id,
                providerLabel: provider.label,
                artwork: provider.artwork,
                size: 16,
                color: palette.secondary
            )
            Text(provider.label)
        }
        .accessibilityElement(children: .combine)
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
                        Text(model.thinkingLabel(for: level)).foregroundStyle(palette.foreground)
                        Spacer(minLength: 8)
                        if level == selectedLevel {
                            Image(systemName: "checkmark").foregroundStyle(palette.accent)
                        }
                    }
                    .contentShape(Rectangle())
                }
                .accessibilityLabel(model.thinkingLabel(for: level))
                .accessibilityAddTraits(level == selectedLevel ? .isSelected : [])
                .accessibilityIdentifier("aiden.modelPicker.level.\(level)")
            }
            .listRowBackground(palette.raised)
        }
        .scrollContentBackground(.hidden)
        .background(palette.canvas)
        .navigationTitle(model.label)
        .navigationBarTitleDisplayMode(.inline)
    }
}
