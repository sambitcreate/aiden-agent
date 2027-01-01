import SwiftUI

/// Copy for an Advanced Save that didn't stick, shown by the screen behind it.
enum AidenBotAdvancedCopy {
    static let unreachable = "Aiden couldn’t reach your computer, so Advanced wasn’t saved. Open it to try again."
    static let changedOnMac = "Something changed on your computer, so Advanced wasn’t saved. Open it to check and save again."
    static let couldNotCheck = "Aiden couldn’t check what Advanced saved. Open it again to see."
}

/// The requests one Advanced Save makes; the remote client provides them, tests a fake.
struct AidenBotAdvancedSaveOperations {
    var waitForConnection: @MainActor (Duration) async -> Bool
    var updateIdentity: @MainActor (_ revision: String, AidenBotIdentityPatch) async throws -> AidenBotDetail
    var updateAccess: @MainActor (_ revision: String, AidenBotAccessUpdate) async throws -> Void
    var readBot: @MainActor () async throws -> AidenBotDetail
    var readCatalog: @MainActor () async throws -> AidenBotCapabilityCatalog
    /// True when the error revoked this phone; the save then stops quietly.
    var handleRevocation: @MainActor (Error) async -> Bool = { _ in false }
}

enum AidenBotAdvancedSaveOutcome: Equatable {
    case saved(AidenBotDetail)
    case failed(String)
    /// This phone lost access; nothing more to say.
    case stopped
}

/// One Advanced Save, which runs after the page has closed (R15): it waits
/// briefly for the Mac, sends the identity and access changes on the revisions
/// the page was edited on, and re-reads the Bot. A lost answer is settled by
/// re-reading, so a change the Mac saved is never sent twice or called failed.
@MainActor
func aidenBotAdvancedSave(
    draft: AidenBotEditorDraft,
    baseline: AidenBotDetail,
    catalog: AidenBotCapabilityCatalog,
    operations: AidenBotAdvancedSaveOperations,
    connectionHold: Duration = .seconds(8),
    requestLimit: Duration = .seconds(12)
) async -> AidenBotAdvancedSaveOutcome {
    func bounded<T: Sendable>(_ operation: @escaping @MainActor () async throws -> T) async throws -> T {
        let call = AidenBotMainActorCall(operation)
        return try await aidenBotWithin(requestLimit) { try await call.call() }
    }
    do {
        guard await operations.waitForConnection(connectionHold) else { return .failed(AidenBotAdvancedCopy.unreachable) }
        var latest = baseline
        if let patch = try draft.identityPatch(comparedTo: baseline) {
            latest = try await bounded { try await operations.updateIdentity(baseline.revision, patch) }
        }
        if try draft.changesAccess(comparedTo: baseline, catalog: catalog) {
            let update = try draft.accessUpdate(catalog: catalog)
            try await bounded { try await operations.updateAccess(baseline.access.revision, update) }
            latest = try await bounded { try await operations.readBot() }
        }
        return .saved(latest)
    } catch is CancellationError {
        return .stopped
    } catch {
        if await operations.handleRevocation(error) { return .stopped }
        do {
            let authoritative = try await bounded { try await operations.readBot() }
            let refreshedCatalog = try await bounded { try await operations.readCatalog() }
            let rebased = try aidenBotEditorRebasedDraft(
                draft,
                baseline: baseline,
                baselineCatalog: catalog,
                authoritative: authoritative,
                authoritativeCatalog: refreshedCatalog
            )
            if (try? rebased.isSatisfied(by: authoritative, catalog: refreshedCatalog)) == true {
                return .saved(authoritative)
            }
            return .failed(AidenBotAdvancedCopy.changedOnMac)
        } catch {
            if await operations.handleRevocation(error) { return .stopped }
            return .failed(AidenBotAdvancedCopy.couldNotCheck)
        }
    }
}

/// Which of a Bot's two saved settings pages to show.
enum AidenBotAdvancedPage: Hashable, Sendable {
    /// The AI model, and the one that looks at photos.
    case model
    /// What it can use, and whether it may message other Bots.
    case access

    var title: LocalizedStringKey {
        switch self {
        case .model: "AI model"
        case .access: "Can use"
        }
    }
}

/// A Bot's AI model, or what it can use: changed together and saved together.
/// Its name, look and instructions live on Edit, and save as they're left.
struct AidenBotAdvancedView: View {
    @Bindable var coordinator: AidenRemoteCoordinator
    /// The Bot's own machine, which Advanced reads and writes; nil follows the selected one.
    let machine: String?
    let botID: String
    let page: AidenBotAdvancedPage
    /// The Bot as the page behind last had it from the Mac. That page saves it
    /// too, and a save of its own that lands here moves this one's revision on.
    var latest: AidenBotDetail?
    var onSaved: (AidenBotDetail) -> Void = { _ in }
    /// A Save that didn't reach the Mac, after the page closed: the screen behind says so.
    var onSaveFailed: (String) -> Void = { _ in }

    @Environment(\.dismiss) private var dismiss
    @Environment(\.aidenPalette) private var palette
    @Environment(AidenHapticCenter.self) private var haptics: AidenHapticCenter?
    @State private var settings = AidenBotAdvancedMachine()
    @State private var isConfirmingDiscard = false
    @State private var isTurningOffATool = false

    private var sessionIdentity: AidenBotCustomAccessSessionIdentity {
        AidenBotCustomAccessSessionIdentity(coordinator: coordinator, machine: machine)
    }

    private var baselineBot: AidenBotDetail? { settings.editing?.bot }
    private var isDirty: Bool { settings.editing?.isDirty == true }

    /// The edits so far. Writing it is the person changing something.
    private var draft: AidenBotEditorDraft? {
        get { settings.editing?.draft }
        nonmutating set {
            if let newValue { run(settings.handle(.edited(newValue))) }
        }
    }

    /// Editing works on the saved details at once, connected or not (R15); Save
    /// waits briefly for the Mac after the page closes.
    private var canWrite: Bool {
        (settings.editing?.context).map(coordinator.holds) == true
            && coordinator.botInstallation(on: machine)?.canWriteBots == true
    }

    private var canSave: Bool {
        guard canWrite, let editing = settings.editing, editing.isDirty else { return false }
        return editing.draft.isSaveable(catalog: editing.catalog)
    }

    var body: some View {
        content
            .navigationTitle(page.title)
            .navigationBarTitleDisplayMode(.inline)
            .navigationBarBackButtonHidden(isDirty)
            .toolbar {
                if isDirty {
                    ToolbarItem(placement: .cancellationAction) {
                        Button("Cancel") { isConfirmingDiscard = true }
                            .aidenBotBarButton()
                    }
                    ToolbarItem(placement: .confirmationAction) {
                        Button("Save") { save() }
                            .aidenBotBarButton()
                            .disabled(!canSave)
                    }
                }
            }
            // A new pairing starts over; a connection coming up only re-reads, keeping edits.
            .task(id: sessionIdentity.pairing) {
                await runAll(settings.handle(.started(sessionIdentity.pairing)))
            }
            .onChange(of: coordinator.botConnectionState(on: machine) == .connected) { _, connected in
                guard connected, baselineBot != nil else { return }
                run(settings.handle(.askedAgain))
            }
            .onChange(of: latest) { _, latest in
                guard let latest, settings.editing != nil else { return }
                run(settings.handle(.botSaved(latest)))
            }
            .confirmationDialog(
                "Discard changes?",
                isPresented: $isConfirmingDiscard,
                titleVisibility: .visible
            ) {
                Button("Discard Changes", role: .destructive) { dismiss() }
                Button("Keep Editing", role: .cancel) { }
            }
    }

    private var content: some View {
        AidenLargeTitlePage(page.title) {
            if let editing = settings.editing {
                form(editing.catalog)
            } else if let failure = settings.failure {
                AidenPlainNotice("Couldn’t Load", message: failure) {
                    Button("Try Again") { run(settings.handle(.askedAgain)) }
                        .buttonStyle(AidenCapsuleButtonStyle(kind: .soft))
                }
                .padding(.top, AidenSpacing.xxxl)
            } else {
                AidenGroupedCard {
                    AidenSkeletonRow(showsIcon: false, titleWidth: 0.4, showsSubtitle: false)
                    AidenSkeletonRow(showsIcon: false, titleWidth: 0.55, showsSubtitle: false)
                }
                .accessibilityElement(children: .ignore)
                .accessibilityLabel("Loading")
            }
        }
        .navigationDestination(isPresented: $isTurningOffATool) {
            if let catalog = settings.editing?.catalog {
                AidenBotTurnOffToolView(tools: AidenBotTool.available(in: catalog)) { tool in
                    draft = draft?.disabling(tool, catalog: catalog)
                    isTurningOffATool = false
                }
            }
        }
    }

    @ViewBuilder
    private func form(_ catalog: AidenBotCapabilityCatalog) -> some View {
        if !canWrite {
            note(readOnlyMessage)
        } else if coordinator.botConnectionState(on: machine) != .connected {
            // Never a lock: changes save once the Mac is reachable.
            note(AidenBotSessionCopy.connecting)
        }
        // Only a phone that may not change Bots is locked.
        switch page {
        case .model:
            modelSection(catalog).disabled(!canWrite)
        case .access:
            // The switch under it keeps out of the animation, or it would cross the lists.
            accessSection(catalog).disabled(!canWrite)
            messagingSection
        }
    }

    /// What can be turned on one by one, under "Only what I pick".
    private func picked(_ catalog: AidenBotCapabilityCatalog) -> some View {
        VStack(alignment: .leading, spacing: AidenSpacing.xxl) {
            optionSection(title: "Connections", options: catalog.connections, keyPath: \.connectionIDs)
            optionSection(title: "Skills", options: catalog.skills, keyPath: \.skillIDs)
            filesAndCommandsSection(catalog)
            optionSection(title: "Other", options: catalog.otherCapabilities, keyPath: \.otherCapabilityIDs)
        }
    }

    private func note(_ text: String) -> some View {
        Text(verbatim: text)
            .aidenType(.footnote)
            .foregroundStyle(palette.secondary)
            .padding(.horizontal, AidenSettingsTokens.captionHPadding)
    }

    @ViewBuilder
    private var messagingSection: some View {
        if let bot = baselineBot,
           coordinator.botInstallation(on: machine)?.hasNegotiatedAccess(to: .botMessaging) == true,
           bot.botMessaging != nil {
            AidenBotMessagingSection(coordinator: coordinator, machine: machine, bot: bot, locked: isDirty || !canWrite) { saved in
                run(settings.handle(.botSaved(saved)))
                if let context = try? coordinator.botContext(on: machine) { cacheDetail(saved, for: context) }
                onSaved(saved)
            }
        }
    }

    private func modelSection(_ catalog: AidenBotCapabilityCatalog) -> some View {
        AidenSettingsSection {
            AidenBotModelRow(
                title: "Model",
                catalog: catalog,
                providerID: draft?.customAccess.providerID,
                modelID: draft?.customAccess.modelID,
                recommended: recommendedDraft(catalog).map {
                    AidenBotModelSelection(providerId: $0.customAccess.providerID, modelId: $0.customAccess.modelID)
                },
                inCard: true
            ) { providerID, modelID in
                draft?.selectModel(providerID: providerID, modelID: modelID, catalog: catalog)
            }
            switch draft?.photoModelNeed(catalog: catalog) ?? .none {
            case .none:
                EmptyView()
            case .unavailable:
                AidenSettingsRow(
                    title: "Photos",
                    subtitle: "To look at photos, add an AI that can see images on your computer."
                )
            case .choose:
                AidenBotModelRow(
                    title: "Photos",
                    catalog: catalog,
                    providerID: draft?.visionProviderID,
                    modelID: draft?.visionModelID,
                    imagesOnly: true,
                    inCard: true
                ) { providerID, modelID in
                    draft?.selectVisionModel(providerID: providerID, modelID: modelID, catalog: catalog)
                }
            }
            AidenSettingsRow(title: "Use recommended", action: {
                haptics?.play(.selection)
                useRecommendedModels(catalog)
            })
            .disabled(isRecommended(catalog))
        }
    }

    /// What a choice opens fades in where the other choice's stood. That one
    /// goes at once, so the two never show through each other.
    private static let choiceArrival = AnyTransition.asymmetric(insertion: .opacity, removal: .identity)

    private func accessSection(_ catalog: AidenBotCapabilityCatalog) -> some View {
        VStack(alignment: .leading, spacing: AidenSpacing.l) {
            AidenPillSegmentedControl(
                selection: fullAccessBinding(catalog),
                options: [true, false],
                accessibilityLabel: "What it can use"
            ) { $0 ? "Everything" : "Only what I pick" }
            if draft?.usesFullAccess == true {
                // Revision 61: turn one tool off without picking everything else.
                if coordinator.botInstallation(on: machine)?.offersBotUX == true,
                   !AidenBotTool.available(in: catalog).isEmpty {
                    AidenSettingsSection {
                        AidenSettingsRow(title: "Turn off a tool", accessory: .chevron, action: { isTurningOffATool = true })
                    }
                    .transition(Self.choiceArrival)
                }
                note("It can use everything your computer allows. Your computer still asks before risky steps.")
                    .transition(Self.choiceArrival)
            } else {
                note("Turn on only what this Bot needs.")
                    .transition(Self.choiceArrival)
                picked(catalog)
                    .padding(.top, AidenSpacing.xxl - AidenSpacing.l)
                    .transition(Self.choiceArrival)
            }
        }
        .aidenAnimation(.settle, value: draft?.usesFullAccess)
    }

    private func cacheDetail(_ detail: AidenBotDetail, for context: AidenRemoteRequestContext) {
        guard coordinator.holds(context) else { return }
        Task {
            _ = await coordinator.withRetainedInstallationData(for: context) {
                _ = try? await AidenBotCache.shared.upsertDetailAndStore(
                    detail,
                    instanceId: context.instanceId,
                    deviceId: context.deviceId
                )
            }
        }
    }

    private func filesAndCommandsSection(_ catalog: AidenBotCapabilityCatalog) -> some View {
        AidenSettingsSection("Files and commands") {
            ForEach(aidenBotVisibleCapabilityOptionsForFiles(catalog)) { option in
                AidenSettingsRow(
                    title: "\(optionTitle(option.label, available: option.available))",
                    accessory: .toggle(optionBinding(id: option.id, available: option.available, keyPath: \.fileScopeIDs))
                )
            }
            AidenSettingsRow(title: "Run commands", accessory: .toggle(shellBinding(catalog)))
                .disabled(!catalog.shellAvailable && !(draft?.customAccess.shellEnabled ?? false))
        }
    }

    @ViewBuilder
    private func optionSection(
        title: LocalizedStringKey,
        options: [AidenBotCapabilityOption],
        keyPath: WritableKeyPath<AidenBotCustomAccessDraft, Set<String>>
    ) -> some View {
        let selected = draft?.customAccess[keyPath: keyPath] ?? []
        let visible = aidenBotVisibleCapabilityOptions(options, selectedIDs: selected)
        if !visible.isEmpty {
            AidenSettingsSection(title) {
                ForEach(visible) { option in
                    AidenSettingsRow(
                        title: "\(aidenBotCapabilityOptionTitle(option, isSelected: selected.contains(option.id)))",
                        accessory: .toggle(optionBinding(id: option.id, available: option.available, keyPath: keyPath))
                    )
                }
            }
        }
    }

    private func aidenBotVisibleCapabilityOptionsForFiles(
        _ catalog: AidenBotCapabilityCatalog
    ) -> [AidenBotFileScopeOption] {
        let selected = draft?.customAccess.fileScopeIDs ?? []
        return catalog.fileScopes.filter { $0.available || selected.contains($0.id) }
    }

    // MARK: Bindings

    private func fullAccessBinding(_ catalog: AidenBotCapabilityCatalog) -> Binding<Bool> {
        Binding(
            get: { draft?.usesFullAccess ?? false },
            set: { enabled in
                guard var next = draft else { return }
                next.usesFullAccess = enabled
                draft = next
            }
        )
    }

    private func recommendedDraft(_ catalog: AidenBotCapabilityCatalog) -> AidenBotEditorDraft? {
        guard var next = draft,
              let recommended = AidenBotCustomAccessDraft(catalog: catalog) else { return nil }
        next.customAccess.providerID = recommended.providerID
        next.customAccess.modelID = recommended.modelID
        next.visionProviderID = nil
        next.visionModelID = nil
        next.reconcileVisionSelection(catalog: catalog)
        return next
    }

    private func isRecommended(_ catalog: AidenBotCapabilityCatalog) -> Bool {
        guard let recommended = recommendedDraft(catalog), let draft else { return true }
        return recommended.customAccess.providerID == draft.customAccess.providerID
            && recommended.customAccess.modelID == draft.customAccess.modelID
            && recommended.visionProviderID == draft.visionProviderID
            && recommended.visionModelID == draft.visionModelID
    }

    private func useRecommendedModels(_ catalog: AidenBotCapabilityCatalog) {
        if let next = recommendedDraft(catalog) { draft = next }
    }

    private func optionBinding(
        id optionID: String,
        available isAvailable: Bool,
        keyPath: WritableKeyPath<AidenBotCustomAccessDraft, Set<String>>
    ) -> Binding<Bool> {
        Binding(
            get: { draft?.customAccess[keyPath: keyPath].contains(optionID) == true },
            set: { enabled in
                guard var next = draft, !enabled || isAvailable else { return }
                if enabled {
                    next.customAccess[keyPath: keyPath].insert(optionID)
                } else {
                    next.customAccess[keyPath: keyPath].remove(optionID)
                }
                draft = next
            }
        )
    }

    private func shellBinding(_ catalog: AidenBotCapabilityCatalog) -> Binding<Bool> {
        Binding(
            get: { draft?.customAccess.shellEnabled ?? false },
            set: { enabled in
                guard var next = draft, !enabled || catalog.shellAvailable else { return }
                next.customAccess.shellEnabled = enabled
                draft = next
            }
        )
    }

    private func optionTitle(_ title: String, available: Bool) -> String {
        available ? title : "\(title) — Unavailable"
    }

    private var readOnlyMessage: String {
        if settings.editing == nil { return "Connect to your computer to change this." }
        return "This phone can look but not change Bots."
    }

    // MARK: Loading and saving

    private func run(_ effects: [AidenBotAdvancedMachine.Effect]) {
        guard !effects.isEmpty else { return }
        Task { await runAll(effects) }
    }

    private func runAll(_ effects: [AidenBotAdvancedMachine.Effect]) async {
        for effect in effects {
            switch effect {
            case .startOver:
                isConfirmingDiscard = false
                isTurningOffATool = false
            case .read(let token):
                await read(token)
            }
        }
    }

    private func read(_ token: AidenBotAdvancedMachine.Token) async {
        var requestContext: AidenRemoteRequestContext?
        do {
            let context = try coordinator.botContext(on: machine)
            requestContext = context
            guard mayGoOn(token, context) else { return stop(token) }
            if settings.editing == nil, let cached = await AidenBotCache.shared.load(
                instanceId: context.instanceId,
                deviceId: context.deviceId
            ), let cachedCatalog = cached.catalog(forBotID: botID),
               let cachedBot = cached.details.first(where: { $0.id == botID }) {
                guard mayGoOn(token, context) else { return stop(token) }
                // The saved settings are editable at once; Save waits for the Mac (R15).
                run(settings.handle(.savedCopy(token, cachedBot, cachedCatalog, context)))
            }
            let client = try coordinator.remoteClient(for: context)
            async let catalogRequest = client.botCapabilityCatalog(botId: botID)
            async let detailRequest = client.bot(id: botID)
            let (catalog, bot) = try await (catalogRequest, detailRequest)
            guard mayGoOn(token, context) else { return stop(token) }
            run(settings.handle(.loaded(token, bot, catalog, context)))
            _ = await coordinator.withRetainedInstallationData(for: context) {
                _ = try? await AidenBotCache.shared.mergeAndStore(
                    AidenBotCacheSegments(catalogsByBotID: [botID: catalog]),
                    instanceId: context.instanceId,
                    deviceId: context.deviceId
                )
                _ = try? await AidenBotCache.shared.upsertDetailAndStore(
                    bot,
                    instanceId: context.instanceId,
                    deviceId: context.deviceId
                )
            }
        } catch {
            if error is CancellationError || Task.isCancelled { return stop(token) }
            if let context = requestContext,
               await coordinator.handleCredentialRevocation(error, context: context) { return stop(token) }
            run(settings.handle(.failed(token, aidenBotFriendlyLoadError(error))))
        }
    }

    private func stop(_ token: AidenBotAdvancedMachine.Token) {
        run(settings.handle(.stopped(token)))
    }

    private func mayGoOn(_ token: AidenBotAdvancedMachine.Token, _ context: AidenRemoteRequestContext) -> Bool {
        settings.isCurrent(token) && settings.pairing == sessionIdentity.pairing
            && coordinator.holds(context) && !Task.isCancelled
    }

    /// Save closes Advanced at once (R15). The change goes out after, waiting
    /// briefly for the Mac; the screens behind hear the Mac's Bot, or the error.
    @MainActor
    private func save() {
        guard canSave, let editing = settings.editing else { return }
        let (context, catalog, draft, baselineBot) = (editing.context, editing.catalog, editing.draft, editing.bot)
        let botID = baselineBot.id
        let coordinator = coordinator
        let haptics = haptics
        let onSaved = onSaved
        let onSaveFailed = onSaveFailed
        let operations = AidenBotAdvancedSaveOperations(
            waitForConnection: { hold in await coordinator.waitForBotConnection(on: machine, hold: hold) },
            updateIdentity: { revision, patch in
                try await coordinator.remoteClient(for: context).updateBotIdentity(id: botID, revision: revision, patch: patch)
            },
            updateAccess: { revision, update in
                _ = try await coordinator.remoteClient(for: context).updateBotAccess(botId: botID, revision: revision, update: update)
            },
            readBot: { try await coordinator.remoteClient(for: context).bot(id: botID) },
            readCatalog: { try await coordinator.remoteClient(for: context).botCapabilityCatalog(botId: botID) },
            handleRevocation: { error in await coordinator.handleCredentialRevocation(error, context: context) }
        )
        Task { @MainActor in
            let outcome = await aidenBotAdvancedSave(draft: draft, baseline: baselineBot, catalog: catalog, operations: operations)
            guard coordinator.holds(context) else { return }
            switch outcome {
            case let .saved(latest):
                haptics?.play(.success)
                _ = await coordinator.withRetainedInstallationData(for: context) {
                    _ = try? await AidenBotCache.shared.upsertDetailAndStore(
                        latest,
                        instanceId: context.instanceId,
                        deviceId: context.deviceId
                    )
                }
                onSaved(latest)
            case let .failed(message):
                haptics?.play(.error)
                onSaveFailed(message)
            case .stopped:
                break
            }
        }
        dismiss()
    }
}

/// Plain-language load errors for Bot surfaces.
func aidenBotFriendlyLoadError(_ error: Error) -> String {
    if case AidenBotContractError.invalidCombination("no available provider and model") = error {
        return "Needs an AI model. Set one up on your computer, then try again."
    }
    return error.localizedDescription
}

// MARK: - Model choice (New Bot and Advanced)

struct AidenBotModelListSection: Identifiable {
    let provider: AidenBotProviderOption
    let models: [AidenBotModelOption]
    var id: String { provider.id }
}

/// The Mac's models grouped by service, optionally only those that read images,
/// filtered by a search that matches the model or service name.
func aidenBotModelListSections(
    catalog: AidenBotCapabilityCatalog,
    imagesOnly: Bool,
    query: String
) -> [AidenBotModelListSection] {
    let needle = query.trimmingCharacters(in: .whitespacesAndNewlines)
    return catalog.providers.compactMap { provider in
        let models = provider.models.filter { model in
            (!imagesOnly || model.supportsImages)
                && (needle.isEmpty
                    || model.label.localizedCaseInsensitiveContains(needle)
                    || provider.label.localizedCaseInsensitiveContains(needle))
        }
        return models.isEmpty ? nil : AidenBotModelListSection(provider: provider, models: models)
    }
}

/// The tools a Bot with everything can lose one of. Picking one turns it off
/// and leaves the rest on.
private struct AidenBotTurnOffToolView: View {
    let tools: [(tool: AidenBotTool, label: String)]
    let onPick: (AidenBotTool) -> Void

    @Environment(AidenHapticCenter.self) private var haptics: AidenHapticCenter?

    var body: some View {
        AidenLargeTitlePage("Turn off a tool", subtitle: "Everything else stays on.") {
            AidenGroupedCard {
                ForEach(tools, id: \.tool) { entry in
                    AidenSettingsRow(title: "\(entry.label)", action: {
                        haptics?.play(.selection)
                        onPick(entry.tool)
                    })
                }
            }
        }
    }
}

/// A row naming the chosen model; it pushes the model list.
struct AidenBotModelRow: View {
    let title: String
    let catalog: AidenBotCapabilityCatalog
    let providerID: String?
    let modelID: String?
    var imagesOnly = false
    var recommended: AidenBotModelSelection? = nil
    /// A line of text in a grouped card, rather than a row of a form.
    var inCard = false
    let onSelect: (String, String) -> Void

    @Environment(\.aidenPalette) private var palette

    private var current: (provider: AidenBotProviderOption, model: AidenBotModelOption)? {
        guard let provider = catalog.providers.first(where: { $0.id == providerID }),
              let model = provider.models.first(where: { $0.id == modelID }) else { return nil }
        return (provider, model)
    }

    var body: some View {
        if inCard {
            NavigationLink(destination: list) {
                AidenSettingsRow(title: "\(title)", accessory: .valueChevron("\(current?.model.label ?? "Choose")"))
            }
            .buttonStyle(AidenSettingsRowButtonStyle())
            .accessibilityLabel(title)
            .accessibilityValue(current?.model.label ?? "None")
        } else {
            formRow
        }
    }

    private var list: some View {
        AidenBotModelListView(
            title: title, catalog: catalog, providerID: providerID, modelID: modelID,
            imagesOnly: imagesOnly, recommended: recommended, onSelect: onSelect
        )
    }

    private var formRow: some View {
        NavigationLink(destination: list) {
            HStack(spacing: 8) {
                Text(title).foregroundStyle(palette.foreground)
                Spacer(minLength: 8)
                if let current {
                    AidenProviderIcon(providerID: current.provider.id, providerLabel: current.provider.label, size: 18)
                    Text(current.model.label).foregroundStyle(palette.secondary).lineLimit(1)
                } else {
                    Text("Choose").foregroundStyle(palette.secondary)
                }
            }
        }
        .accessibilityLabel(title)
        .accessibilityValue(current?.model.label ?? "None")
    }
}

/// The Mac's models: Recommended first, then one section per service.
struct AidenBotModelListView: View {
    let title: String
    let catalog: AidenBotCapabilityCatalog
    let providerID: String?
    let modelID: String?
    let imagesOnly: Bool
    let recommended: AidenBotModelSelection?
    let onSelect: (String, String) -> Void

    @Environment(\.dismiss) private var dismiss
    @Environment(\.aidenPalette) private var palette
    @Environment(AidenHapticCenter.self) private var haptics: AidenHapticCenter?
    @State private var query = ""

    var body: some View {
        List {
            if query.isEmpty, let recommended,
               let provider = catalog.providers.first(where: { $0.id == recommended.providerId }),
               let model = provider.models.first(where: { $0.id == recommended.modelId }),
               !imagesOnly || model.supportsImages {
                Section("Recommended") { row(provider, model) }
            }
            ForEach(aidenBotModelListSections(catalog: catalog, imagesOnly: imagesOnly, query: query)) { section in
                Section {
                    ForEach(section.models) { model in row(section.provider, model) }
                } header: {
                    Text(section.provider.available ? section.provider.label : "\(section.provider.label) · Not set up")
                }
            }
        }
        .scrollContentBackground(.hidden)
        .background(palette.canvas)
        .searchable(text: $query, prompt: "Search models")
        .navigationTitle(title)
        .navigationBarTitleDisplayMode(.inline)
    }

    private func row(_ provider: AidenBotProviderOption, _ model: AidenBotModelOption) -> some View {
        let usable = provider.available && model.available
        let isSelected = provider.id == providerID && model.id == modelID
        return Button {
            if !isSelected { haptics?.play(.selection) }
            onSelect(provider.id, model.id)
            dismiss()
        } label: {
            HStack {
                VStack(alignment: .leading, spacing: AidenSpacing.xs) {
                    Text(model.label)
                        .aidenType(.rowTitle)
                        .foregroundStyle(palette.foreground)
                    Text(usable ? (model.supportsImages ? "Reads images" : "Text only") : "Set up on your computer")
                        .aidenType(.footnote)
                        .foregroundStyle(palette.secondary)
                }
                Spacer()
                if isSelected {
                    Image(systemName: "checkmark").foregroundStyle(.tint).accessibilityLabel("Selected")
                }
            }
        }
        .disabled(!usable)
        .listRowBackground(AidenSettingsTokens.cardFill(palette))
        .listRowSeparatorTint(AidenSettingsTokens.separator(palette))
    }
}

// MARK: - Chat activity (spec §7, contract revision 30)

/// Edit offers the status line (Chat activity) on a Mac that announces `bot-activity-v1` to a phone that
/// holds `bot:activity`, once a Bot's detail (cached or fresh) is on screen. Offline, the
/// pairing's last-known capabilities decide (R21).
func aidenBotShowsChatActivity(server: AidenServer?, installation: AidenInstallation?, hasBaseline: Bool) -> Bool {
    // Revision 61: Settings → Show tool activity replaces the per-Bot page on this phone.
    hasBaseline && installation?.offersBotUX != true && aidenBotActivitySupported(server: server, installation: installation)
}

/// The Bot changed on the Mac since this phone read it (a stale `If-Match`).
func aidenBotIsRevisionConflict(_ error: Error) -> Bool {
    guard case let AidenRemoteClientError.server(status, body) = error else { return false }
    return status == 409 || body.code == AidenRemoteErrorCode(rawValue: "revision_conflict")
}

/// Holds until `state` says connected. False once `hold` runs out, or when there's
/// no machine left to wait for.
@MainActor
private func aidenBotWaitForConnection(
    hold: Duration,
    state: @MainActor () -> AidenRemoteConnectionState?
) async -> Bool {
    let clock = ContinuousClock()
    let deadline = clock.now.advanced(by: hold)
    while state() != .connected {
        let current = state()
        if current == nil || current == .needsPairing || clock.now >= deadline || Task.isCancelled { return false }
        try? await Task.sleep(for: .milliseconds(200))
    }
    return true
}

/// `aidenBotWaitForConnection`, for one machine rather than the selected one.
@MainActor
func aidenBotWaitForConnection(
    _ coordinator: AidenRemoteCoordinator,
    on instanceId: String,
    hold: Duration
) async -> Bool {
    await aidenBotWaitForConnection(hold: hold) { coordinator.hosts.connection(for: instanceId)?.connectionState }
}

/// Waits for the Mac connection to come up, so an optimistic pick made while connecting
/// still goes out. False once `hold` runs out, or when no Mac is paired.
@MainActor
func aidenBotWaitForConnection(_ coordinator: AidenRemoteCoordinator, hold: Duration) async -> Bool {
    await aidenBotWaitForConnection(hold: hold) { coordinator.connectionState }
}


/// Copy shared with the desktop page (`bot-chat-activity-page.tsx`) and Android
/// (spec section 11).
enum AidenBotChatActivityCopy {
    static let title = "Status line"
    static let levelTitle = "How much to show"
    static let wordingTitle = "What the status line says"
    static let saveFailed = "Aiden couldn’t save that choice."
    static let saveConflict = "This changed on your computer. Showing what it has now."
    static let saveUnreachable = "Aiden couldn’t reach your computer to save that choice."

    static func message(_ failure: AidenBotChatActivityFailure) -> String {
        switch failure {
        case .generic: saveFailed
        case .offline: saveUnreachable
        case .conflict: saveConflict
        }
    }

    static func label(_ level: AidenBotChatActivityLevel) -> String {
        switch level {
        case .quiet: "Quiet"
        case .summary: "Summary"
        case .detailed: "Detailed"
        }
    }

    static func detail(_ level: AidenBotChatActivityLevel) -> String {
        switch level {
        case .quiet: "One line that says what it’s doing."
        case .summary: "Adds a short recap above each reply."
        case .detailed: "Also shows its last few steps while it works."
        }
    }

    static func label(_ wording: AidenBotChatActivityWording) -> String {
        switch wording {
        case .follows: "Follows the work"
        case .thinking: "Always “Thinking”"
        }
    }

    static func detail(_ wording: AidenBotChatActivityWording) -> String {
        switch wording {
        case .follows: "Says what it’s doing, like Reading or Searching the web."
        case .thinking: "One calm word, whatever it’s doing."
        }
    }

    static func description(botName: String) -> String {
        "How \(botName)’s status line reads while it works. Each computer’s Show tool activity switch decides whether its chats show the steps; Detailed turns them on for a computer that hasn’t chosen. Changes save as you pick them."
    }
}

/// One scripted turn, as each level shows it on the Mac: think, read, search, edit, reply.
enum AidenBotChatActivityPreview {
    struct Frame: Equatable {
        /// The line's phase, or nil on the reply frame.
        let phase: String?
        /// Finished step rows: Detailed while live, or the open recap after the reply.
        let steps: [String]
        /// The step in progress, listed while the line says its phase (Detailed only).
        let running: String?
        let recap: String?
        let recapOpen: Bool
    }

    static let prompt = "Plan dinners for this week"
    static let reply = "Here’s a plan for the week."
    static let recap = "Worked for 18s · read 1 file, searched the web, edited 1 file"

    private static let phases: [String?] = ["thinking", "reading", "searching", "editing", nil]
    private static let stepLabels = ["Read 1 file", "Searched the web", "Edited 1 file"]
    /// The step in progress reads in the Mac's own phase words, as its line does.
    private static let runningLabels = ["reading", "searching", "editing"].map {
        AidenBotActivityPhase.display(phase: $0, wording: .follows, app: nil).word
    }

    /// The one moment the page shows. Summary's whole point is the recap above the reply, so it
    /// holds the reply; Quiet and Detailed hold the line (and Detailed's steps) mid-turn.
    static func stillIndex(for level: AidenBotChatActivityLevel) -> Int {
        level == .summary ? phases.count - 1 : 2
    }

    static func frame(index: Int, level: AidenBotChatActivityLevel) -> Frame {
        let clamped = min(max(index, 0), phases.count - 1)
        if let phase = phases[clamped] {
            let live = level == .detailed && clamped >= 1
            return Frame(
                phase: phase,
                steps: live ? Array(stepLabels.prefix(clamped - 1)) : [],
                running: live ? runningLabels[clamped - 1] : nil,
                recap: nil,
                recapOpen: false
            )
        }
        switch level {
        case .quiet: return Frame(phase: nil, steps: [], running: nil, recap: nil, recapOpen: false)
        case .summary: return Frame(phase: nil, steps: [], running: nil, recap: recap, recapOpen: false)
        case .detailed: return Frame(phase: nil, steps: stepLabels, running: nil, recap: recap, recapOpen: true)
        }
    }
}

/// The Mac stayed unreachable for the whole hold.
struct AidenBotChatActivityUnreachable: Error {}

/// Carries a main-actor closure into `aidenBotWithin`'s race; it is only ever called on the main actor.
struct AidenBotMainActorCall<Function>: @unchecked Sendable {
    let call: Function
    init(_ call: Function) { self.call = call }
}

/// Why a pick didn't stick, so the page says so in the right words (Android parity).
enum AidenBotChatActivityFailure: Equatable {
    /// The Mac refused or failed the save.
    case generic
    /// The phone couldn't reach the Mac: offline, disconnected, or too slow.
    case offline
    /// The Bot changed on the Mac; the page now shows what the Mac holds.
    case conflict
}

/// The save may or may not have reached the Mac: no answer came, so a late success is possible.
func aidenBotChatActivityTransportFailure(_ error: Error) -> Bool {
    error is AidenBotRequestTimedOut || error is URLError
}

/// Applies each pick at once and saves it with no Save button, like the Mac page.
/// A failed save returns to the last choice the Mac confirmed. A pick made while a
/// save is in flight shows at once and goes out next (the last pick wins), on the
/// revision that save returned. A stale revision refreshes the Bot and adopts the Mac's choice.
/// Nothing is queued durably: a pick is held only for `connectionHold` while the Mac connects.
@MainActor
@Observable
final class AidenBotChatActivityModel {
    /// What the page shows: the last pick, saved or not.
    private(set) var value: AidenBotChatActivity
    private(set) var isSaving = false
    /// Why the last pick didn't stick, until the next pick.
    private(set) var saveFailure: AidenBotChatActivityFailure?
    var errorMessage: String?

    /// The values above are this machine's, written only when they change.
    @ObservationIgnored private var machine: AidenBotChatActivityMachine
    @ObservationIgnored private let save: @MainActor (AidenBotChatActivity, String) async throws -> AidenBotDetail
    @ObservationIgnored private let refresh: @MainActor () async throws -> AidenBotDetail
    @ObservationIgnored private let onSaved: @MainActor (AidenBotDetail) -> Void
    @ObservationIgnored private let waitForConnection: (@MainActor (Duration) async -> Bool)?
    /// False once the pairing this page opened under is no longer the active one.
    @ObservationIgnored private let isCurrent: @MainActor () -> Bool
    @ObservationIgnored private let connectionHold: Duration
    @ObservationIgnored private let requestLimit: Duration

    /// `requestLimit` bounds each request: the phone's URLSession waits for connectivity
    /// for minutes, which a settings pick must not. `isCurrent` fences the pairing: once it
    /// is false nothing more is sent, and a result that comes back is dropped unreported.
    init(
        bot: AidenBotDetail,
        save: @escaping @MainActor (AidenBotChatActivity, String) async throws -> AidenBotDetail,
        refresh: @escaping @MainActor () async throws -> AidenBotDetail,
        onSaved: @escaping @MainActor (AidenBotDetail) -> Void,
        waitForConnection: (@MainActor (Duration) async -> Bool)? = nil,
        isCurrent: @escaping @MainActor () -> Bool = { true },
        connectionHold: Duration = .seconds(8),
        requestLimit: Duration = .seconds(12)
    ) {
        let current = bot.chatActivity ?? .standard
        value = current
        machine = AidenBotChatActivityMachine(held: .init(choice: current, revision: bot.revision))
        self.save = save
        self.refresh = refresh
        self.onSaved = onSaved
        self.waitForConnection = waitForConnection
        self.isCurrent = isCurrent
        self.connectionHold = connectionHold
        self.requestLimit = requestLimit
    }

    func pick(_ next: AidenBotChatActivity) async {
        if next != value { errorMessage = nil }
        var effects = send(.picked(next))
        while let effect = effects.first {
            let (choice, revision, token) = switch effect { case let .save(choice, revision, token): (choice, revision, token) }
            effects = send(await outcome(of: choice, on: revision, token))
        }
    }

    private func send(_ event: AidenBotChatActivityMachine.Event) -> [AidenBotChatActivityMachine.Effect] {
        let failedBefore = machine.failure != nil
        let effects = machine.handle(event)
        if value != machine.shown { value = machine.shown }
        if isSaving != machine.isSaving { isSaving = machine.isSaving }
        if saveFailure != machine.failure { saveFailure = machine.failure }
        // The alert is dismissed on its own; the failure stays until the next pick.
        if !failedBefore, let failure = machine.failure { errorMessage = AidenBotChatActivityCopy.message(failure) }
        return effects
    }

    /// How one save ended. A stale revision, a timeout or a transport failure
    /// re-reads the Bot first, so a save that landed late counts as saved.
    private func outcome(
        of target: AidenBotChatActivity, on revision: String, _ token: AidenBotChatActivityMachine.Token
    ) async -> AidenBotChatActivityMachine.Event {
        do {
            guard isCurrent() else { return .lapsed(token) }
            if let waitForConnection {
                let connected = await waitForConnection(connectionHold)
                // Another pairing came up during the hold: the pick was for the Mac that left.
                guard isCurrent() else { return .lapsed(token) }
                if !connected { throw AidenBotChatActivityUnreachable() }
            }
            // The closures run on the main actor; the box only carries them across the race.
            let save = AidenBotMainActorCall(save)
            let detail = try await aidenBotWithin(requestLimit) { try await save.call(target, revision) }
            guard isCurrent() else { return .lapsed(token) }
            onSaved(detail)
            return .accepted(token, .init(choice: detail.chatActivity ?? target, revision: detail.revision))
        } catch {
            guard isCurrent(), !(error is CancellationError) else { return .lapsed(token) }
            let conflict = aidenBotIsRevisionConflict(error)
            let unreachable = aidenBotChatActivityTransportFailure(error)
            var held: AidenBotChatActivityMachine.Held?
            if conflict || unreachable {
                // The Mac may hold something else now, or this pick after all.
                let refresh = AidenBotMainActorCall(refresh)
                let fresh = try? await aidenBotWithin(requestLimit, { try await refresh.call() })
                // The pairing changed during the read: nothing more is said about that Mac's Bot.
                guard isCurrent() else { return .lapsed(token) }
                if let fresh {
                    onSaved(fresh)
                    let now = AidenBotChatActivityMachine.Held(choice: fresh.chatActivity ?? .standard, revision: fresh.revision)
                    if now.choice == target { return .accepted(token, now) }
                    held = now
                }
            }
            let failure: AidenBotChatActivityFailure = if conflict {
                .conflict
            } else if unreachable || error is AidenBotChatActivityUnreachable {
                .offline
            } else {
                .generic
            }
            return .refused(token, failure, held: held)
        }
    }
}

struct AidenBotChatActivityView: View {
    let botName: String
    let canWrite: Bool
    @State private var model: AidenBotChatActivityModel
    @Environment(\.aidenPalette) private var palette
    @Environment(\.dynamicTypeSize) private var dynamicTypeSize
    @Environment(AidenHapticCenter.self) private var haptics: AidenHapticCenter?

    init(bot: AidenBotDetail, canWrite: Bool, model: AidenBotChatActivityModel) {
        botName = bot.name
        self.canWrite = canWrite
        _model = State(initialValue: model)
    }

    var body: some View {
        AidenLargeTitlePage(
            "\(AidenBotChatActivityCopy.title)",
            subtitle: canWrite ? nil : "This phone can look but not change Bots."
        ) {
            AidenBotChatActivityPreviewView(level: model.value.level, wording: model.value.wording)
                .aidenAnimation(.change, value: model.value)
            AidenSettingsSection("\(AidenBotChatActivityCopy.levelTitle)") {
                ForEach(AidenBotChatActivityLevel.allCases, id: \.self) { level in
                    choice(
                        AidenBotChatActivityCopy.label(level),
                        detail: AidenBotChatActivityCopy.detail(level),
                        AidenBotChatActivity(level: level, wording: model.value.wording)
                    )
                }
            }
            AidenSettingsSection(
                "\(AidenBotChatActivityCopy.wordingTitle)",
                footer: "\(AidenBotChatActivityCopy.description(botName: botName))"
            ) {
                ForEach(AidenBotChatActivityWording.allCases, id: \.self) { wording in
                    choice(
                        AidenBotChatActivityCopy.label(wording),
                        detail: AidenBotChatActivityCopy.detail(wording),
                        AidenBotChatActivity(level: model.value.level, wording: wording)
                    )
                }
            }
        }
        .alert(
            "Couldn’t Save",
            isPresented: Binding(get: { model.errorMessage != nil }, set: { if !$0 { model.errorMessage = nil } })
        ) {
            Button("OK", role: .cancel) { model.errorMessage = nil }
        } message: {
            Text(model.errorMessage ?? AidenBotChatActivityCopy.saveFailed)
        }
    }

    private func choice(_ title: String, detail: String, _ value: AidenBotChatActivity) -> some View {
        let isSelected = model.value == value
        return AidenSettingsRow(title: "\(title)", subtitle: "\(detail)", action: canWrite ? {
            guard !isSelected else { return }
            haptics?.play(.selection)
            Task { await model.pick(value) }
        } : nil) {
            // Beside the words it keeps its place; under them, at the largest sizes, it would leave a gap.
            if isSelected || !dynamicTypeSize.isAccessibilitySize {
                Image(systemName: "checkmark")
                    .aidenType(.rowTitle)
                    .foregroundStyle(palette.foreground)
                    .opacity(isSelected ? 1 : 0)
                    .aidenAnimation(.choose, value: isSelected)
                    .accessibilityHidden(true)
            }
        }
        .accessibilityAddTraits(isSelected ? .isSelected : [])
    }
}

/// A small chat replaying one scripted turn. It holds its still frame under Reduce Motion,
/// and stops while the app is inactive or the preview is scrolled out of view.
struct AidenBotChatActivityPreviewView: View {
    let level: AidenBotChatActivityLevel
    let wording: AidenBotChatActivityWording

    @Environment(\.aidenPalette) private var palette
    @Environment(\.accessibilityReduceMotion) private var systemReduceMotion
    @Environment(\.aidenReduceMotion) private var appReduceMotion
    @Environment(\.scenePhase) private var scenePhase
    @State private var onScreen = true
    @ScaledMetric(relativeTo: .caption) private var markSize: CGFloat = 14

    /// The mark is the page's one moving thing, as it is in the chat.
    private var marks: Bool { !systemReduceMotion && !appReduceMotion && scenePhase == .active && onScreen }

    var body: some View {
        content(AidenBotChatActivityPreview.frame(index: AidenBotChatActivityPreview.stillIndex(for: level), level: level))
            .padding(.vertical, AidenSpacing.s)
            .onAppear { onScreen = true }
            .onDisappear { onScreen = false }
            .accessibilityHidden(true)
    }

    @ViewBuilder
    private func content(_ frame: AidenBotChatActivityPreview.Frame) -> some View {
        VStack(alignment: .leading, spacing: AidenSpacing.s) {
            Text(AidenBotChatActivityPreview.prompt)
                .aidenType(.control)
                .foregroundStyle(palette.foreground)
                .padding(.horizontal, AidenSpacing.m)
                .padding(.vertical, AidenSpacing.s)
                .background(palette.raised, in: RoundedRectangle(cornerRadius: AidenRadius.control, style: .continuous))
                .frame(maxWidth: .infinity, alignment: .trailing)
            if let recap = frame.recap {
                HStack(alignment: .firstTextBaseline, spacing: AidenSpacing.xs) {
                    Image(systemName: frame.recapOpen ? "chevron.down" : "chevron.right")
                        .aidenType(.footnote)
                    Text(recap).fixedSize(horizontal: false, vertical: true)
                }
                .aidenType(.footnote)
                .foregroundStyle(palette.secondary)
            }
            ForEach(frame.steps, id: \.self) { step in
                Text(step).aidenType(.footnote).foregroundStyle(palette.secondary).padding(.leading, AidenSpacing.l)
            }
            if let running = frame.running {
                Text(running).aidenType(.footnote).foregroundStyle(palette.foreground).padding(.leading, AidenSpacing.l)
            }
            if let phase = frame.phase {
                let shown = AidenBotActivityPhase.display(phase: phase, wording: wording, app: nil)
                HStack(spacing: AidenSpacing.s) {
                    AidenActivityMark(mark: shown.mark, size: markSize, active: marks, color: palette.secondary)
                    Text(shown.word).aidenType(.control)
                }
                .foregroundStyle(palette.secondary)
            } else {
                Text(AidenBotChatActivityPreview.reply).aidenType(.control).foregroundStyle(palette.foreground)
            }
        }
        .frame(maxWidth: .infinity, alignment: .leading)
    }
}

/// Bot messaging, one state for each paired machine. The Bots list and every
/// Advanced page share it, whatever machine they're on: a page reads and writes
/// its own machine's state, so one machine's read or save never blanks or drops
/// another's. A selected and an owner context for the same pairing share state;
/// a new pairing of the machine starts over.
@MainActor
@Observable
final class AidenBotMessagingModel {
    private struct Pairing: Hashable {
        let instanceId: String
        let deviceId: String
        let hostGeneration: Int

        init(_ context: AidenRemoteRequestContext) {
            instanceId = context.instanceId
            deviceId = context.deviceId
            hostGeneration = context.hostGeneration
        }
    }

    private struct MachineState {
        let pairing: Pairing
        var machine: AidenBotMessagingMachine
    }

    /// Keyed by machine, so a new pairing replaces the old one's state.
    private var machines: [String: MachineState] = [:]

    private func state(for context: AidenRemoteRequestContext?) -> MachineState? {
        guard let context, let state = machines[context.instanceId],
              state.pairing == Pairing(context) else { return nil }
        return state
    }

    func value(for context: AidenRemoteRequestContext?) -> AidenBotMessagingSettings? {
        state(for: context)?.machine.settings
    }

    func isSaving(for context: AidenRemoteRequestContext?) -> Bool {
        state(for: context)?.machine.isSaving == true
    }

    func error(for context: AidenRemoteRequestContext?) -> String? {
        state(for: context)?.machine.error
    }

    /// Taken before a read, so a read that started before a save can't replace its result.
    func generation(for context: AidenRemoteRequestContext?) -> Int {
        state(for: context)?.machine.generation ?? 0
    }

    func adopt(_ value: AidenBotMessagingSettings?, context: AidenRemoteRequestContext, generation: Int? = nil) {
        guard state(for: context) != nil else {
            // A machine read for the first time, or paired again.
            let previous = machines[context.instanceId]?.machine.generation ?? 0
            if let generation, generation != 0, generation != previous { return }
            machines[context.instanceId] = MachineState(
                pairing: Pairing(context), machine: AidenBotMessagingMachine(settings: value, generation: previous &+ 1)
            )
            return
        }
        send(.read(value, generation), for: context)
    }

    @discardableResult
    private func send(_ event: AidenBotMessagingMachine.Event, for context: AidenRemoteRequestContext) -> [AidenBotMessagingMachine.Effect] {
        // The machine may have been paired again while a save was out.
        guard let state = state(for: context) else { return [] }
        var machine = state.machine
        let effects = machine.handle(event)
        if machine != state.machine { machines[context.instanceId]?.machine = machine }
        return effects
    }

    func save(
        enabled: Bool,
        context: AidenRemoteRequestContext,
        send: @escaping @MainActor () async throws -> AidenBotMessagingSettings,
        read: @escaping @MainActor () async throws -> AidenBotMessagingSettings?,
        isCurrent: @MainActor () -> Bool
    ) async {
        guard isCurrent(), value(for: context) != nil, !isSaving(for: context) else { return }
        for case .save(let enabled, let generation) in self.send(.switched(enabled), for: context) {
            let outcome: AidenBotMessagingMachine.Event
            do {
                let call = AidenBotMainActorCall(send)
                outcome = .saved(generation, try await aidenBotWithin(.seconds(12)) { try await call.call() })
            } catch {
                let call = AidenBotMainActorCall(read)
                let held = try? await aidenBotWithin(.seconds(12)) { try await call.call() }
                outcome = .failed(generation, held: held ?? nil, message: AidenBotIdentitySaver.failedMessage)
            }
            self.send(isCurrent() ? outcome : .lapsed(generation), for: context)
        }
    }
}

func aidenBotMessagingControlsEnabled(settings: AidenBotMessagingSettings?, canWrite: Bool, saving: Bool) -> Bool {
    settings?.enabled == true && canWrite && !saving
}

struct AidenBotMessagingSection: View {
    @Bindable var coordinator: AidenRemoteCoordinator
    let machine: String?
    let bot: AidenBotDetail
    let locked: Bool
    let onSaved: (AidenBotDetail) -> Void

    @Environment(\.aidenPalette) private var palette
    @Environment(AidenHapticCenter.self) private var haptics: AidenHapticCenter?
    @State private var saving = AidenBotMessagingSwitchMachine()

    private var enabled: Bool {
        coordinator.botMessaging.value(for: try? coordinator.botContext(on: machine))?.enabled == true
    }

    private var footer: LocalizedStringKey? {
        if coordinator.botMessaging.value(for: try? coordinator.botContext(on: machine))?.enabled == false { return "Turned off for all Bots" }
        if !enabled { return "Connect to check Bot messaging." }
        return locked ? "Save or cancel your changes first." : nil
    }

    var body: some View {
        VStack(alignment: .leading, spacing: AidenSpacing.s) {
            AidenSettingsSection(footer: footer) {
                if let value = saving.optimistic ?? bot.botMessaging {
                    if coordinator.botInstallation(on: machine)?.offersBotUX == true {
                        // Revision 61: one switch, as on the Mac. It reads on only when
                        // both stored directions are on, and writes both.
                        AidenSettingsRow(title: "Can message other Bots", accessory: .toggle(Binding(
                            get: { aidenBotMessagingSingleSwitch(value) }, set: { save(receive: $0, send: $0) }
                        )))
                    } else {
                        AidenSettingsRow(title: "Other Bots can message \(bot.name)", accessory: .toggle(Binding(
                            get: { value.receive }, set: { save(receive: $0) }
                        )))
                        AidenSettingsRow(title: "\(bot.name) can message other Bots", accessory: .toggle(Binding(
                            get: { value.send }, set: { save(send: $0) }
                        )))
                    }
                }
            }
            if let message = saving.message {
                Text(verbatim: message)
                    .aidenType(.footnote)
                    .foregroundStyle(palette.dangerText)
                    .padding(.horizontal, AidenSettingsTokens.captionHPadding)
                    .transition(.opacity)
            }
        }
        .aidenAnimation(.fade, value: saving.message)
        .disabled(!aidenBotMessagingControlsEnabled(
            settings: coordinator.botMessaging.value(for: try? coordinator.botContext(on: machine)),
            canWrite: !locked, saving: saving.isSaving || coordinator.botMessaging.isSaving(for: try? coordinator.botContext(on: machine))
        ))
        .task(id: try? coordinator.botContext(on: machine)) {
            guard let context = try? coordinator.botContext(on: machine),
                  let client = try? coordinator.remoteClient(for: context) else { return }
            let generation = coordinator.botMessaging.generation(for: context)
            do {
                let list = try await client.bots()
                guard coordinator.holds(context) else { return }
                coordinator.botMessaging.adopt(list.messaging, context: context, generation: generation)
                _ = saving.handle(.checked)
            } catch where aidenIsCancellation(error) {
                return
            } catch {
                _ = saving.handle(.checkFailed)
            }
        }
    }

    private func save(receive: Bool? = nil, send: Bool? = nil) {
        guard !locked, enabled, !saving.isSaving, let previous = bot.botMessaging,
              let context = try? coordinator.botContext(on: machine),
              let client = try? coordinator.remoteClient(for: context),
              let patch = try? AidenBotIdentityPatch(botMessaging: AidenBotMessagingPatch(receive: receive, send: send)) else { return }
        guard let value = patch.botMessaging?.applying(to: previous) else { return }
        for case .save(let token) in saving.handle(.switched(value)) {
            Task { @MainActor in
                let saver = AidenBotIdentitySaver(
                    send: { patch, revision in try await client.updateBotIdentity(id: bot.id, revision: revision, patch: patch) },
                    refresh: { try await client.bot(id: bot.id) }
                )
                saver.adopt(bot)
                let result = await saver.save(patch)
                guard coordinator.holds(context) else {
                    _ = saving.handle(.lapsed(token))
                    return
                }
                switch result {
                case .saved(let saved):
                    onSaved(saved)
                    _ = saving.handle(.saved(token))
                case .failed(let authoritative):
                    if let authoritative { onSaved(authoritative) }
                    _ = saving.handle(.failed(token))
                    haptics?.play(.error)
                }
            }
        }
    }
}

/// Revision 61: the single Can message other Bots switch reads on only when
/// the Bot both receives and sends.
func aidenBotMessagingSingleSwitch(_ value: AidenBotMessaging) -> Bool {
    value.receive && value.send
}
