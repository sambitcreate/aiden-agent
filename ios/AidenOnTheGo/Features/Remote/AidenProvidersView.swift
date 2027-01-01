import SwiftUI

struct AidenProvidersView: View {
    @Bindable var coordinator: AidenRemoteCoordinator
    @State private var reading = AidenComputerReadingModel<AidenModelCatalog>()
    @State private var showingCreation = false

    private var canCreate: Bool {
        coordinator.server?.features.contains("providers-create-v1") == true &&
        coordinator.server?.capabilities.contains(.workspaceManage) == true
    }

    var body: some View {
        AidenLargeTitlePage("Providers") {
            providers
            AidenGroupedCard {
                AidenSettingsRow(
                    title: "Add provider",
                    accessory: .chevron,
                    disabledReason: canCreate ? nil : "To add providers, connect to a computer running an updated Aiden Agent, with permission to manage workspaces."
                ) { showingCreation = true }
            }
        }
        .aidenAnimation(.change, value: reading.value)
        .aidenAnimation(.change, value: reading.failure)
        .toolbar {
            ToolbarItem(placement: .primaryAction) {
                Button("Refresh providers", systemImage: "arrow.clockwise") { Task { await load() } }
                    .disabled(reading.isLoading)
            }
        }
        .task(id: coordinator.server?.instanceId) { await load() }
        .refreshable { await load() }
        .sheet(isPresented: $showingCreation) {
            AidenProviderCreationView(coordinator: coordinator) { await load() }
        }
    }

    @ViewBuilder private var providers: some View {
        if reading.value == nil, let failure = reading.failure {
            AidenLoadFailureLine("Couldn't load your providers.", reason: failure) { await load() }
        } else {
            let listed = reading.value?.providers
            AidenSettingsSection(
                "Connected to your computer",
                footer: "Providers and API keys are stored on your paired computer. Add a custom connection using the endpoint and exact model IDs your server accepts."
            ) {
                if let listed {
                    ForEach(listed) { provider in
                        AidenSettingsRow(title: "\(provider.label)", subtitle: "\(provider.models.count == 1 ? String(localized: "1 model") : String(localized: "\(provider.models.count) models"))")
                            .accessibilityElement(children: .combine)
                    }
                    if listed.isEmpty { AidenSettingsRow(title: "None yet").foregroundStyle(.secondary) }
                } else {
                    ForEach(0..<3, id: \.self) { index in
                        AidenSkeletonRow(showsIcon: false, titleWidth: [0.35, 0.5, 0.4][index])
                            .accessibilityHidden(index > 0)
                    }
                }
            }
            if let failure = reading.failure { AidenRefusalText(failure) }
        }
    }

    private func load() async {
        await reading.load(
            from: coordinator.server?.instanceId,
            coordinator.reader { client in
                do { return try await client.modelCatalog() } catch {
                    if aidenIsCancellation(error) { throw error }
                    throw AidenProvidersUnavailable()
                }
            }
        )
    }
}

private struct AidenProvidersUnavailable: LocalizedError {
    var errorDescription: String? { String(localized: "Providers are unavailable. Refresh to try again.") }
}

private struct AidenProviderCreationView: View {
    @Bindable var coordinator: AidenRemoteCoordinator
    let onSaved: () async -> Void

    private enum Field { case name, url, key, models }

    @Environment(\.dismiss) private var dismiss
    @Environment(\.aidenReduceMotion) private var reduceMotion
    @Environment(\.dynamicTypeSize) private var dynamicTypeSize
    @FocusState private var field: Field?
    @State private var label = ""
    @State private var baseURL = ""
    @State private var modelIDs = ""
    @State private var apiKey = ""
    @State private var needsKey = true
    @State private var kind = "openai"
    @State private var deployment = "hosted"
    @State private var vision = false
    @State private var reasoning = false
    @State private var creation = AidenProviderCreationForm()
    /// The computer the sheet was opened for. The key never goes to another.
    @State private var computer: String?

    private var draft: AidenProviderCreation {
        AidenProviderCreation(label: label.trimmingCharacters(in: .whitespacesAndNewlines), baseUrl: baseURL.trimmingCharacters(in: .whitespacesAndNewlines), kind: kind, deployment: deployment, needsKey: needsKey,
            apiKey: needsKey ? apiKey.trimmingCharacters(in: .whitespacesAndNewlines) : nil,
            models: modelIDs.split(separator: ",", omittingEmptySubsequences: false).map { AidenProviderCreationModel(id: $0.trimmingCharacters(in: .whitespacesAndNewlines), vision: vision, reasoning: reasoning, toolCall: true) })
    }

    /// Nothing is asked for until something has been typed.
    private var problem: String? {
        [label, baseURL, modelIDs, apiKey].contains { !$0.isEmpty } ? draft.validationMessage : nil
    }

    /// The largest text would push the fields off the screen from the bar.
    private var pinsProblem: Bool { !dynamicTypeSize.isAccessibilitySize }

    private func note(_ problem: String) -> some View {
        AidenCardListNote("\(problem)")
            .padding(.horizontal, AidenSettingsTokens.captionHPadding)
    }

    var body: some View {
        NavigationStack {
            AidenLargeTitlePage("Add provider") {
                Group {
                    AidenLabeledField("Name") {
                        TextField("Name", text: $label, prompt: Text("Team server"))
                            .accessibilityLabel("Name")
                            .focused($field, equals: .name)
                            .submitLabel(.next)
                            .onSubmit { field = .url }
                    }
                    AidenLabeledField("Base URL") {
                        TextField("Base URL", text: $baseURL, prompt: Text(verbatim: "https://example.com/v1"))
                            .keyboardType(.URL)
                            .textInputAutocapitalization(.never)
                            .autocorrectionDisabled()
                            .accessibilityLabel("Base URL")
                            .focused($field, equals: .url)
                            .submitLabel(.next)
                            .onSubmit { field = needsKey ? .key : .models }
                    }
                    if needsKey {
                        AidenLabeledField("API key") {
                            SecureField("API key", text: $apiKey, prompt: Text("Kept on your computer"))
                                .textInputAutocapitalization(.never)
                                .autocorrectionDisabled()
                                .accessibilityLabel("API key")
                                .focused($field, equals: .key)
                                .submitLabel(.next)
                                .onSubmit { field = .models }
                        }
                        .transition(.aidenArrive(reduceMotion: reduceMotion))
                    }
                    VStack(alignment: .leading, spacing: AidenSpacing.s) {
                        AidenLabeledField("Models") {
                            TextField("Model IDs, separated by commas", text: $modelIDs, prompt: Text("Model IDs, separated by commas"), axis: .vertical)
                                .textInputAutocapitalization(.never)
                                .autocorrectionDisabled()
                                .accessibilityLabel("Model IDs, separated by commas")
                                .focused($field, equals: .models)
                        }
                        AidenCardListNote("Use the exact IDs accepted by your server. The first model is the default. Saving does not contact the provider.")
                            .padding(.horizontal, AidenSettingsTokens.captionHPadding)
                    }
                    if !pinsProblem, let problem { note(problem) }
                    AidenSettingsSection("Connection") {
                        AidenSettingsMenuRow(title: "API format", selection: $kind, options: ["openai", "anthropic"]) {
                            $0 == "openai" ? String(localized: "OpenAI-compatible") : String(localized: "Anthropic-compatible")
                        }
                        AidenSettingsMenuRow(title: "Deployment", selection: $deployment, options: ["hosted", "local"]) {
                            $0 == "hosted" ? String(localized: "Hosted") : String(localized: "Local to the computer")
                        }
                        AidenSettingsRow(title: "Requires API key", accessory: .toggle($needsKey))
                    }
                    AidenSettingsSection(
                        "What the models can do",
                        footer: "Enable only features your server supports. These settings apply to every model entered above."
                    ) {
                        AidenSettingsRow(title: "Vision", accessory: .toggle($vision))
                        AidenSettingsRow(title: "Reasoning", accessory: .toggle($reasoning))
                    }
                }
                .disabled(creation.isSaving)
            }
            .scrollDismissesKeyboard(.interactively)
            .aidenAnimation(.change, value: needsKey)
            .aidenBottomActionBar {
                VStack(alignment: .leading, spacing: AidenSpacing.s) {
                    if let message = creation.message {
                        AidenRefusalText(message)
                    } else if pinsProblem, let problem {
                        note(problem)
                    }
                    AidenBusyButton("Save", isBusy: creation.isSaving) { Task { await save() } }
                        .disabled(creation.isSaving || !draft.isValid)
                }
                .aidenAnimation(.change, value: creation.message)
                .aidenAnimation(.change, value: problem)
            }
            .toolbar {
                ToolbarItem(placement: .cancellationAction) { Button("Cancel") { creation.leave() }.disabled(creation.isSaving) }
            }
            .aidenHaptic(.success, trigger: creation.saved == true ? true : nil)
            .aidenHaptic(.error, trigger: creation.message)
            .interactiveDismissDisabled(creation.isSaving)
            .task {
                computer = coordinator.defaultInstanceId
                creation.forgetKey = { apiKey = "" }
            }
            .onChange(of: coordinator.defaultInstanceId) { creation.leave() }
            .onChange(of: creation.saved) { _, saved in
                guard let saved else { return }
                Task {
                    if saved { await onSaved() }
                    dismiss()
                }
            }
            .onDisappear { apiKey = ""; creation.leave() }
        }
    }

    private func save() async {
        guard let context = try? coordinator.requestContext(for: computer) else { return await creation.save(draft, with: nil) }
        await creation.save(draft) { form, key in
            _ = try await coordinator.remoteClient(for: context).createProvider(form, idempotencyKey: key)
        }
    }
}
