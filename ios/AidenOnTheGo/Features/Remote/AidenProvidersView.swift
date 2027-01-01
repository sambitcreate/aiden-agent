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
        List {
            Section {
                ForEach(reading.value?.providers ?? []) { provider in
                    HStack(spacing: 12) {
                        AidenProviderIcon(providerID: provider.id, providerLabel: provider.label, artwork: provider.artwork)
                        VStack(alignment: .leading, spacing: 4) {
                            Text(provider.label)
                            Text("\(provider.models.count) models").font(.caption).foregroundStyle(.secondary)
                        }
                    }
                }
                if reading.value == nil && reading.failure == nil { ProgressView("Loading providers") }
            } header: { Text("Connected to your computer") } footer: {
                Text("Providers and API keys are stored on your paired computer. Add a custom connection using the endpoint and exact model IDs your server accepts.")
            }
            Section {
                Button("Add provider", systemImage: "plus") { showingCreation = true }
                    .disabled(!canCreate)
                if !canCreate { Text("To add providers, connect to a computer running an updated Aiden Agent, with permission to manage workspaces.").font(.footnote).foregroundStyle(.secondary) }
                if let failure = reading.failure { Text(failure).foregroundStyle(.red) }
                Button("Refresh providers") { Task { await load() } }
            }
        }
        .navigationTitle("Providers")
        .task(id: coordinator.server?.instanceId) { await load() }
        .sheet(isPresented: $showingCreation) {
            AidenProviderCreationView(coordinator: coordinator) { await load() }
        }
    }

    private func load() async {
        await reading.load(
            computer: coordinator.server?.instanceId,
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
    @Environment(\.dismiss) private var dismiss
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

    var body: some View {
        NavigationStack {
            Form {
                Section("Connection") {
                    TextField("Name", text: $label)
                    TextField("Base URL", text: $baseURL).keyboardType(.URL).textInputAutocapitalization(.never).autocorrectionDisabled()
                    if needsKey { SecureField("API key", text: $apiKey).textInputAutocapitalization(.never).autocorrectionDisabled() }
                }
                Section {
                    TextField("Model IDs, separated by commas", text: $modelIDs).textInputAutocapitalization(.never).autocorrectionDisabled()
                } header: { Text("Models") } footer: { Text("Use the exact IDs accepted by your server. The first model is the default. Saving does not contact the provider.") }
                Section {
                    DisclosureGroup("Connection options") {
                        Picker("API format", selection: $kind) { Text("OpenAI-compatible").tag("openai"); Text("Anthropic-compatible").tag("anthropic") }
                        Picker("Deployment", selection: $deployment) { Text("Hosted").tag("hosted"); Text("Local to the computer").tag("local") }
                        Toggle("Requires API key", isOn: $needsKey)
                            .aidenSwitchStyle()
                    }
                    DisclosureGroup("Model capabilities") {
                        Toggle("Vision", isOn: $vision)
                            .aidenSwitchStyle()
                        Toggle("Reasoning", isOn: $reasoning)
                            .aidenSwitchStyle()
                        Text("Enable only features your server supports. These settings apply to every model entered above.").font(.footnote).foregroundStyle(.secondary)
                    }
                }
                if [label, baseURL, modelIDs, apiKey].contains(where: { !$0.isEmpty }), let message = draft.validationMessage {
                    Section { Text(message).font(.footnote).foregroundStyle(.secondary) }
                }
                if let message = creation.message { Section { Text(message).foregroundStyle(.red) } }
            }
            .disabled(creation.isSaving)
            .navigationTitle("Add provider")
            .navigationBarTitleDisplayMode(.inline)
            .toolbar {
                ToolbarItem(placement: .cancellationAction) { Button("Cancel") { creation.leave() }.disabled(creation.isSaving) }
                ToolbarItem(placement: .confirmationAction) { Button(creation.isSaving ? "Saving…" : "Save") { Task { await save() } }.disabled(creation.isSaving || !draft.isValid) }
            }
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
