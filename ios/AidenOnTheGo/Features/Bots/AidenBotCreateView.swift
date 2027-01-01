import SwiftUI

/// Two questions: a name, and what the Bot should help with. The answer
/// becomes its subtitle and first instructions; everything else uses
/// sensible defaults that can be changed later in the Profile.
///
/// It opens at once (R15): the questions are there before the Mac answers, the
/// AI model row is a skeleton until the Mac's models arrive (from the cache
/// first), and Create works while connecting. Create hands the Bot to `onCreate`
/// and closes; the Bot is made after, without holding the sheet.
struct AidenBotCreateView: View {
    @Bindable var coordinator: AidenRemoteCoordinator
    /// What a Try Again brings back.
    var initial: AidenBotCreateInput?
    /// The Bot's answers and the machine to make it on.
    var onCreate: (AidenBotCreateInput, AidenNewWorkTarget?) -> Void

    @Environment(\.dismiss) private var dismiss
    @Environment(\.aidenPalette) private var palette
    @Environment(\.aidenReduceMotion) private var reduceMotion
    /// The picked computer's models, with the one picked from them.
    @State private var models: AidenBotCreateCatalogMachine
    @State private var name = ""
    @State private var purpose = ""
    /// The look picked in Meet your Bot: a different one each time it opens.
    @State private var avatar = AidenBotLookPicker.defaultLooks.randomElement() ?? AidenBotEditorDraft.defaultAvatar
    @State private var didPrefill = false
    /// Where the Bot is made.
    @State private var picker: AidenNewWorkPicker
    /// Meet your Bot or the older form, settled by the first computer the
    /// sheet opens on once it has finished saying what it offers, so picking
    /// another one never swaps the flow mid-way.
    @State private var showsHatchDecision: Bool?
    @FocusState private var nameIsFocused: Bool

    /// `pinnedTo` is a failed Bot's machine: its Try Again goes nowhere else.
    init(
        coordinator: AidenRemoteCoordinator,
        initial: AidenBotCreateInput? = nil,
        pinnedTo: String? = nil,
        onCreate: @escaping (AidenBotCreateInput, AidenNewWorkTarget?) -> Void = { _, _ in }
    ) {
        self.coordinator = coordinator
        self.initial = initial
        self.onCreate = onCreate
        let picker = AidenNewWorkPicker(coordinator: coordinator, kind: .bot, pinnedTo: pinnedTo)
        _picker = State(initialValue: picker)
        _models = State(initialValue: AidenBotCreateCatalogMachine(target: picker.target, draft: initial?.draft))
    }

    /// The target leads, so the selection moving changes nothing here.
    private var loadID: AidenNewWorkTarget? { picker.target }

    private var pickedConnection: AidenHostConnection? {
        picker.target.flatMap { coordinator.hosts.connection(for: $0.instanceId) }
    }

    private var installation: AidenInstallation? { pickedConnection?.installation }

    private var isConnected: Bool { pickedConnection?.connectionState == .connected }

    private func requestContext() throws -> AidenRemoteRequestContext {
        guard let target = picker.target else { throw AidenRemoteClientError.installationChanged }
        return try coordinator.ownerContext(for: target.instanceId)
    }

    private var usesDurableSession: Bool {
        AidenBotHostFeature.isAdvertised(
            AidenBotHostFeature.durableSession,
            by: picker.target.flatMap { coordinator.knownServerFeatures(of: $0.instanceId) }
        )
    }

    /// Revision 61 (`bot:templates`): New Bot is one field, as on the Mac. The
    /// Mac's starter instructions apply and the Bot asks what to help with.
    private var isOneField: Bool {
        installation?.hasNegotiatedAccess(to: .botTemplates) == true
    }

    private var showsHatch: Bool { showsHatchDecision ?? isOneField }

    /// Whether the picked computer takes a one-field Bot, once that is
    /// certain: at once when it does, or when it has finished connecting
    /// without granting Bot templates (they are asked for after the rest).
    private var settledOneField: Bool? {
        if isOneField { return true }
        guard let pickedConnection, pickedConnection.connectionState == .connected,
              !pickedConnection.isConnectInFlight else { return nil }
        return false
    }

    /// Meet your Bot offers only computers that take a one-field Bot.
    private func canHostHatch(_ instanceId: String) -> Bool {
        coordinator.hosts.connection(for: instanceId)?.installation.hasNegotiatedAccess(to: .botTemplates) == true
    }

    private var input: AidenBotCreateInput {
        if isOneField {
            return AidenBotCreateInput(name: name, purpose: "", draft: nil, oneField: true, avatar: avatar)
        }
        var picked = models.draft
        picked?.name = name
        picked?.purpose = purpose
        return AidenBotCreateInput(name: name, purpose: purpose, draft: picked)
    }

    /// Valid answers are enough: the model is the picked one, or the Mac's
    /// recommended one once it answers.
    private var canCreate: Bool {
        guard installation?.canWriteBots == true, picker.canStart,
              (try? AidenBotCreateRequest(
                  name: name.trimmingCharacters(in: .whitespacesAndNewlines),
                  purpose: purpose.trimmingCharacters(in: .whitespacesAndNewlines),
                  instructions: AidenBotEditorDraft.seededInstructions(helpWith: purpose),
                  avatar: .recipe(AidenBotEditorDraft.defaultAvatar),
                  access: nil
              )) != nil else { return false }
        if isOneField { return true }
        // Meet your Bot sends a one-field Bot, which this computer can't take.
        if showsHatch { return false }
        if let catalog = models.catalog, let draft = models.draft {
            var named = draft
            named.name = name
            named.purpose = purpose
            named.instructions = AidenBotEditorDraft.seededInstructions(helpWith: purpose)
            return named.isSaveable(catalog: catalog)
        }
        return true
    }

    var body: some View {
        Group {
            if showsHatch {
                AidenBotHatchView(
                    name: $name,
                    avatar: $avatar,
                    picker: picker,
                    canHost: canHostHatch,
                    catalog: models.catalog,
                    catalogError: models.failure,
                    needsModel: models.needsModel,
                    canCreate: canCreate,
                    onRetryCatalog: { Task { await send(.askedAgain) } },
                    onCreate: {
                        onCreate(input, picker.target)
                        dismiss()
                    },
                    onClose: { dismiss() }
                )
            } else {
                legacyForm
            }
        }
        .task(id: loadID) {
            prefill()
            await send(.started(picker.target))
        }
        .onChange(of: settledOneField, initial: true) { _, settled in
            // Settled once the first computer has said what it offers, and never again.
            if showsHatchDecision == nil, let settled { showsHatchDecision = settled }
        }
        .onChange(of: isConnected) { _, connected in
            if connected { Task { await send(.connected) } }
        }
    }

    /// New Bot before revision 61: the name, what it helps with and its model.
    private var legacyForm: some View {
        NavigationStack {
            form
                .navigationTitle("New Bot")
                .navigationBarTitleDisplayMode(.inline)
                .toolbar {
                    ToolbarItem(placement: .cancellationAction) {
                        Button("Cancel") { dismiss() }
                    }
                    ToolbarItem(placement: .confirmationAction) {
                        Button("Create") {
                            onCreate(input, picker.target)
                            dismiss()
                        }
                        .disabled(!canCreate)
                    }
                }
        }
    }

    private var form: some View {
        Form {
            if picker.showsPicker || picker.refusalMessage != nil {
                Section { AidenNewWorkMachinePicker(picker: picker) }
            }
            if isOneField {
                Section {
                    TextField("Name your Bot", text: $name)
                        .textContentType(.name)
                        .submitLabel(.done)
                        .focused($nameIsFocused)
                        .onSubmit {
                            guard canCreate else { return }
                            onCreate(input, picker.target)
                            dismiss()
                        }
                } footer: {
                    Text("It asks what you want help with in its first message.")
                }
            } else {
                Section {
                    TextField("Name", text: $name)
                        .textContentType(.name)
                        .submitLabel(.next)
                        .focused($nameIsFocused)
                    TextField("What should it help with?", text: $purpose, axis: .vertical)
                        .lineLimit(2...5)
                } footer: {
                    Text(accessNote)
                }
                modelSection
            }
        }
        .scrollContentBackground(.hidden)
        .background(palette.canvas)
        .onAppear { nameIsFocused = true }
    }

    @ViewBuilder
    private var modelSection: some View {
        if let catalog = models.catalog, let current = models.draft {
            Section {
                AidenBotModelRow(
                    title: "Model",
                    catalog: catalog,
                    providerID: current.customAccess.providerID,
                    modelID: current.customAccess.modelID,
                    recommended: AidenBotCustomAccessDraft(catalog: catalog).map {
                        AidenBotModelSelection(providerId: $0.providerID, modelId: $0.modelID)
                    }
                ) { providerID, modelID in
                    pick { $0.selectModel(providerID: providerID, modelID: modelID, catalog: catalog) }
                }
                switch current.photoModelNeed(catalog: catalog) {
                case .none:
                    EmptyView()
                case .unavailable:
                    Text(current.noImageModelNote(catalog: catalog))
                        .foregroundStyle(palette.secondary)
                case .choose:
                    AidenBotModelRow(
                        title: "Photos",
                        catalog: catalog,
                        providerID: current.visionProviderID,
                        modelID: current.visionModelID,
                        imagesOnly: true
                    ) { providerID, modelID in
                        pick { $0.selectVisionModel(providerID: providerID, modelID: modelID, catalog: catalog) }
                    }
                }
            } header: {
                Text("AI model")
            } footer: {
                Text("You can change this later in Edit.")
            }
        } else if !models.needsModel {
            Section {
                if let loadError = models.failure {
                    // Never a blocking screen: the Bot is made with the recommended model.
                    HStack(spacing: 8) {
                        Text(loadError)
                            .font(.footnote)
                            .foregroundStyle(palette.secondary)
                        Spacer(minLength: 8)
                        Button("Try Again") { Task { await send(.askedAgain) } }
                            .font(.footnote.weight(.semibold))
                            .frame(minHeight: 44)
                    }
                } else {
                    // The Mac's models are on their way: a skeleton row, never a spinner.
                    HStack {
                        AidenBotSkeletonBlock(width: 64, height: 16, radius: 8, reduceMotion: reduceMotion)
                        Spacer()
                        AidenBotSkeletonBlock(width: 120, height: 16, radius: 8, reduceMotion: reduceMotion)
                    }
                    .frame(minHeight: 28)
                    .accessibilityElement(children: .ignore)
                    .accessibilityLabel("Loading models")
                }
            } header: {
                Text("AI model")
            } footer: {
                Text("It uses the recommended model unless you pick one.")
            }
        }
    }

    private var accessNote: String {
        if models.needsModel {
            return "It needs an AI model before it can reply. Choose one on your computer."
        }
        return "It can use everything your computer allows. You can change this later in Edit."
    }

    private func prefill() {
        guard !didPrefill else { return }
        didPrefill = true
        guard let initial else { return }
        name = initial.name
        purpose = initial.purpose
        if let picked = initial.avatar ?? initial.draft?.avatar { avatar = picked }
    }

    private func pick(_ change: (inout AidenBotEditorDraft) -> Void) {
        guard var draft = models.draft else { return }
        change(&draft)
        Task { await send(.picked(draft)) }
    }

    private func send(_ event: AidenBotCreateCatalogMachine.Event) async {
        for case .read(let token) in models.handle(event) { await load(token) }
    }

    /// The Mac's models, from the cache at once and then fresh.
    private func load(_ token: AidenBotCreateCatalogMachine.Token) async {
        guard let context = try? requestContext() else { return await send(.stopped(token)) }
        if models.catalog == nil,
           let cached = await AidenBotCache.shared.load(instanceId: context.instanceId, deviceId: context.deviceId)?.catalog {
            await send(.offered(token, offer(cached), isSaved: true))
        }
        do {
            let loaded = try await coordinator.remoteClient(for: context).botCapabilityCatalog()
            guard coordinator.holds(context) else { return await send(.stopped(token)) }
            await send(.offered(token, offer(loaded), isSaved: false))
        } catch {
            if aidenIsCancellation(error) { return await send(.stopped(token)) }
            if await coordinator.handleCredentialRevocation(error, context: context) { return await send(.stopped(token)) }
            await send(.failed(token, aidenBotFriendlyLoadError(error)))
        }
    }

    private func offer(_ catalog: AidenBotCapabilityCatalog) -> AidenBotCreateCatalogMachine.Offer {
        AidenBotCreateCatalogMachine.Offer(
            catalog: catalog,
            recommended: try? aidenBotEditorResolvedDraft(mode: .create(defaultAccess: .recommended), catalog: catalog, bot: nil),
            // A durable-session host lets a Bot start without an AI model; it then
            // reports `needs_model` until one is chosen on the Mac.
            allowsNoModel: usesDurableSession
        )
    }
}

/// The Bots row for a Bot on its way to the Mac (R15): its name at once,
/// a skeleton face, and "Creating…".
struct AidenBotPendingCreateRow: View {
    let pending: AidenBotCreateFlow.Pending
    /// Named when it's on its way to a machine other than the default.
    var machine: String?

    @Environment(\.aidenReduceMotion) private var reduceMotion
    @ScaledMetric(relativeTo: .body) private var faceSize = AidenBotRowMetrics.face

    private var status: String { machine.map(AidenBotCreateCopy.creating(on:)) ?? AidenBotCreateCopy.creating }

    var body: some View {
        let side = min(faceSize, AidenBotRowMetrics.largestFace)
        AidenTextRow(title: pending.name, detail: status, leading: {
            AidenBotSkeletonBlock(width: side, height: side, radius: side / 2, reduceMotion: reduceMotion)
        })
        .padding(.horizontal, AidenSpacing.m)
    }
}

enum AidenBotCreateCopy {
    static let creating = "Creating…"
    static func creating(on machine: String) -> String { "Creating on \(machine)…" }
    static let failedTitle = "Couldn’t Create Bot"
}
