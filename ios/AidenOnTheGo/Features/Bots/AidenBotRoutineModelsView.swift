import SwiftUI

/// One routine's model settings, read from and saved to the computer that was
/// connected when they were opened.
@MainActor
struct AidenBotRoutineModelsSession {
    let context: AidenRemoteRequestContext
    let model: AidenBotRoutineModelsModel

    /// Nil where the computer doesn't serve them. `isOpen` is false once the
    /// page that asked is gone, which answers no more questions.
    init?(
        coordinator: AidenRemoteCoordinator, machine: String?, botID: String, routineID: String,
        isOpen: @escaping @MainActor () -> Bool = { true }
    ) {
        guard coordinator.botServer(on: machine)?.supportsBotRoutineModels == true,
              let context = try? coordinator.botContext(on: machine),
              let client = try? coordinator.remoteClient(for: context) else { return nil }
        self.context = context
        model = AidenBotRoutineModelsModel(
            botID: botID, routineID: routineID, transport: client,
            isCurrent: {
                isOpen() && coordinator.holds(context)
                    && coordinator.botServer(on: machine)?.supportsBotRoutineModels == true
            },
            mayWrite: {
                UIApplication.shared.applicationState == .active
                    && coordinator.botConnectionState(on: machine) == .connected
                    && coordinator.botInstallation(on: machine)?.canWriteBots == true
            },
            store: .shared,
            scope: .init(instanceID: context.instanceId, deviceID: context.deviceId, botID: botID, routineID: routineID)
        )
    }
}

extension AidenBotRoutineModelsModel {
    /// The saved choice as a row's value, once it is known.
    func choice(botName: String) -> String? {
        switch settings?.selection {
        case nil: nil
        case .inherit?: String(localized: "Same as \(botName)")
        case .selected(let primary, _)?: catalog?.modelLabel(primary) ?? String(localized: "Its own")
        }
    }
}

/// A routine's or watch's model on its own, in a sheet.
struct AidenBotRoutineModelsView: View {
    @Bindable var coordinator: AidenRemoteCoordinator
    /// The Bot's own machine; nil follows the selected one.
    let machine: String?
    let botID: String
    let botName: String
    let routineID: String

    @Environment(\.dismiss) private var dismiss
    @Environment(\.aidenPalette) private var palette
    @Environment(\.scenePhase) private var scenePhase
    @State private var isVisible = false
    @State private var session: AidenBotRoutineModelsSession?

    private var isOffered: Bool { coordinator.botServer(on: machine)?.supportsBotRoutineModels == true }

    var body: some View {
        NavigationStack {
            Group {
                if let session, coordinator.holds(session.context), isOffered {
                    AidenRoutineModelForm(model: session.model, botName: botName)
                } else {
                    AidenPlainNotice(
                        "Routine models unavailable",
                        message: "Connect to a computer that supports routine models and grants Bot and chat access."
                    )
                    .frame(maxHeight: .infinity)
                    .background(AidenSettingsTokens.pageBackground(palette).ignoresSafeArea())
                    .navigationTitle("Model")
                    .navigationBarTitleDisplayMode(.inline)
                }
            }
            .toolbar {
                ToolbarItem(placement: .cancellationAction) {
                    Button("Close") { dismiss() }
                        .aidenBotBarButton()
                }
            }
        }
        .onAppear { isVisible = true }
        .onDisappear { isVisible = false }
        .task(id: scenePhase) {
            guard scenePhase == .active else { return }
            if session == nil {
                session = AidenBotRoutineModelsSession(
                    coordinator: coordinator, machine: machine, botID: botID, routineID: routineID, isOpen: { isVisible }
                )
            }
            await session?.model.load()
        }
        .onChange(of: coordinator.botConnectionState(on: machine) == .connected) { _, connected in
            if connected, scenePhase == .active { Task { await session?.model.load() } }
        }
    }
}

/// The model a routine runs on: the Bot's, or its own with an optional fallback.
/// What was picked is kept until it is saved, so Back never loses it.
struct AidenRoutineModelForm: View {
    @Bindable var model: AidenBotRoutineModelsModel
    let botName: String
    var showsRuns = true

    @Environment(\.aidenReduceMotion) private var reduceMotion
    @Environment(AidenHapticCenter.self) private var haptics: AidenHapticCenter?
    @State private var isPickingFirst = false

    var body: some View {
        AidenLargeTitlePage("Model") {
            if let message = model.message {
                AidenBotPageNote(message)
                    .transition(.aidenArrive(reduceMotion: reduceMotion))
            }
            if model.pending != nil { pending }
            if model.needsReview { review }
            if let selection = model.draft {
                choice(selection)
                if selection.primary != nil { own(selection) }
            } else if model.loading {
                AidenGroupedCard {
                    AidenSkeletonRow(showsIcon: false, titleWidth: 0.4, showsSubtitle: false)
                    AidenSkeletonRow(showsIcon: false, titleWidth: 0.55, showsSubtitle: false)
                }
                .accessibilityElement(children: .ignore)
                .accessibilityLabel("Loading routine models")
            } else {
                Button("Try Again") { Task { await model.load() } }
                    .buttonStyle(AidenCapsuleButtonStyle(kind: .soft))
                    .frame(maxWidth: .infinity)
            }
            if showsRuns, !model.runs.isEmpty {
                AidenSettingsSection("Runs so far") { AidenRoutineRunRows(runs: model.runs) }
            }
        }
        .aidenAnimation(.settle, value: model.draft?.primary == nil)
        .aidenAnimation(.change, value: model.pending == nil)
        .aidenAnimation(.change, value: model.needsReview)
        .aidenAnimation(.fade, value: model.message)
        .refreshable { await model.load() }
        .navigationDestination(isPresented: $isPickingFirst) { AidenRoutineModelPicker(model: model, fallback: false) }
        .toolbar {
            ToolbarItem(placement: .confirmationAction) {
                if model.busy {
                    ProgressView().accessibilityLabel("Saving")
                } else {
                    Button("Save") { Task { await save() } }
                        .aidenBotBarButton()
                        .disabled(!model.canSave)
                        .accessibilityIdentifier("routine-model.save")
                }
            }
        }
    }

    private func save() async {
        await model.save()
        settled()
    }

    /// Saved, or said why not.
    private func settled() {
        guard model.pending == nil, !model.needsReview, model.draft == model.settings?.selection else {
            haptics?.play(.error)
            return
        }
        haptics?.play(.success)
    }

    private func choice(_ selection: AidenRoutineModelSelection) -> some View {
        AidenGroupedCard(
            footer: "Choose models for future runs of this routine. Saving authorizes only these routine choices under the Bot’s rules and spending limits. Its default model stays the same."
        ) {
            AidenRadioListRow(title: "Same as \(botName)", isSelected: selection == .inherit) { model.inherit() }
            AidenRadioListRow(title: "Its own model", isSelected: selection.primary != nil) {
                if selection.primary == nil { isPickingFirst = true }
            }
            .disabled(model.catalog == nil)
        }
        .disabled(!model.canEdit)
    }

    private func own(_ selection: AidenRoutineModelSelection) -> some View {
        AidenGroupedCard(
            footer: "An unavailable explicit model stops with Needs you. Another model runs only when you configure a fallback here; access and spending limits still apply."
        ) {
            if let primary = selection.primary { row("Model", primary, fallback: false) }
            if let fallback = selection.fallback {
                row("Fallback", fallback, fallback: true)
                AidenSettingsRow(title: "Remove fallback", action: {
                    haptics?.play(.selection)
                    model.clearFallback()
                })
            } else {
                row("Fallback", nil, fallback: true)
            }
        }
        .aidenAnimation(.settle, value: selection.fallback == nil)
        .disabled(!model.canEdit)
        .transition(.opacity)
    }

    private func row(_ title: LocalizedStringKey, _ choice: AidenRoutineModelChoice?, fallback: Bool) -> some View {
        NavigationLink {
            AidenRoutineModelPicker(model: model, fallback: fallback)
        } label: {
            AidenSettingsRow(
                title: title,
                subtitle: choice.map { detail($0) },
                accessory: .valueChevron(choice.map { "\(model.catalog?.modelLabel($0) ?? "Saved model")" } ?? "None")
            )
        }
        .buttonStyle(AidenSettingsRowButtonStyle())
        .disabled(model.catalog == nil)
        .aidenSeparatorInset(hasIcon: false)
    }

    private func detail(_ choice: AidenRoutineModelChoice) -> LocalizedStringKey {
        if let catalog = model.catalog, !catalog.admits(choice) {
            return "Thinking: \(choice.thinkingLevel.title) · Unavailable. It is kept until you choose another."
        }
        return "Thinking: \(choice.thinkingLevel.title)"
    }

    private var pending: some View {
        AidenBotPendingCard(
            title: "Waiting for confirmation",
            detail: "The computer may have saved this selection. Other changes wait until its outcome is known.",
            checkTitle: "Refresh saved selection",
            retryTitle: "Retry same request",
            canRetry: model.canWrite && !model.busy,
            check: { Task { await model.load() } },
            retry: {
                Task {
                    await model.retry()
                    settled()
                }
            }
        )
    }

    private var review: some View {
        AidenSettingsSection(
            "Changed on your computer",
            footer: "Review the current selection before saving your retained draft."
        ) {
            if let saved = model.settings?.selection { summary(saved) }
            AidenSettingsRow(title: "Keep draft and use current revision", action: {
                haptics?.play(.soft)
                model.keepDraft()
            })
            AidenSettingsRow(title: "Use saved selection", action: {
                haptics?.play(.soft)
                model.useSaved()
            })
        }
        .disabled(!model.canEdit)
        .transition(.opacity)
    }

    @ViewBuilder
    private func summary(_ selection: AidenRoutineModelSelection) -> some View {
        if let primary = selection.primary {
            saved("Model", primary)
            if let fallback = selection.fallback { saved("Fallback", fallback) }
        } else {
            AidenSettingsRow(title: "Same as \(botName)")
        }
    }

    private func saved(_ title: LocalizedStringKey, _ choice: AidenRoutineModelChoice) -> some View {
        AidenSettingsRow(
            title: title,
            accessory: .value("\(model.catalog?.label(choice) ?? "Saved model") · \(choice.thinkingLevel.title)")
        )
    }
}

/// The computer's models, one section per service. A model opens its thinking
/// levels in place, and a level picks both.
struct AidenRoutineModelPicker: View {
    @Bindable var model: AidenBotRoutineModelsModel
    let fallback: Bool

    @Environment(\.dismiss) private var dismiss
    @Environment(\.aidenPalette) private var palette
    @Environment(AidenHapticCenter.self) private var haptics: AidenHapticCenter?
    @Environment(\.aidenReduceMotion) private var reduceMotion
    /// The model whose levels show; the chosen one's to begin with.
    @State private var opened: String?
    @State private var query = ""

    private var chosen: AidenRoutineModelChoice? { fallback ? model.draft?.fallback : model.draft?.primary }

    var body: some View {
        List {
            ForEach(model.catalog?.providers ?? []) { provider in
                let models = provider.models.filter { matches($0, in: provider) }
                if !models.isEmpty {
                    Section {
                        ForEach(models) { option in
                            rows(option, of: provider, isLast: option.id == models.last?.id)
                        }
                    } header: {
                        AidenBotListCaption(verbatim: provider.available ? provider.label : "\(provider.label) · Not set up")
                    }
                }
            }
        }
        .scrollContentBackground(.hidden)
        .background(AidenSettingsTokens.pageBackground(palette).ignoresSafeArea())
        .searchable(text: $query, prompt: "Search models")
        .navigationTitle(fallback ? "Fallback" : "Model")
        .navigationBarTitleDisplayMode(.inline)
        .onAppear { opened = opened ?? chosen.map { "\($0.providerId)/\($0.modelId)" } }
    }

    private func matches(_ option: AidenRoutineModelOption, in provider: AidenRoutineModelProvider) -> Bool {
        let needle = query.trimmingCharacters(in: .whitespacesAndNewlines)
        return needle.isEmpty || [option.label, provider.label].contains { $0.localizedCaseInsensitiveContains(needle) }
    }

    @ViewBuilder
    private func rows(_ option: AidenRoutineModelOption, of provider: AidenRoutineModelProvider, isLast: Bool) -> some View {
        let isAvailable = provider.available && option.available
        let id = "\(provider.id)/\(option.id)"
        let level = chosen?.providerId == provider.id && chosen?.modelId == option.id ? chosen?.thinkingLevel : nil
        Button {
            withAidenMotion(.settle, reduceMotion: reduceMotion) { opened = opened == id ? nil : id }
        } label: {
            line(option.label, detail(option, isUsable: isAvailable), isSelected: level != nil)
        }
        .disabled(!isAvailable || option.thinkingLevels.isEmpty)
        .accessibilityValue(opened == id ? "Expanded" : "Collapsed")
        .aidenBotListCardRow(isLast: isLast && opened != id)
        if opened == id {
            ForEach(option.thinkingLevels) { thinking in
                Button {
                    if level != thinking { haptics?.play(.selection) }
                    model.select(.init(providerId: provider.id, modelId: option.id, thinkingLevel: thinking), fallback: fallback)
                    dismiss()
                } label: {
                    line("Thinking: \(thinking.title)", nil, isSelected: level == thinking)
                        .padding(.leading, AidenSpacing.l)
                }
                .disabled(!model.canEdit)
                .aidenBotListCardRow(isLast: isLast && thinking == option.thinkingLevels.last)
            }
        }
    }

    private func detail(_ option: AidenRoutineModelOption, isUsable: Bool) -> String {
        if !isUsable { return "Unavailable" }
        if option.thinkingLevels.isEmpty { return "No supported thinking level" }
        return option.supportsImages ? "Reads images" : "Text only"
    }

    private func line(_ title: String, _ detail: String?, isSelected: Bool) -> some View {
        HStack {
            VStack(alignment: .leading, spacing: AidenSpacing.xs) {
                Text(title)
                    .aidenType(.rowTitle)
                    .foregroundStyle(palette.foreground)
                if let detail {
                    Text(detail)
                        .aidenType(.footnote)
                        .foregroundStyle(palette.secondary)
                }
            }
            Spacer(minLength: AidenSpacing.s)
            if isSelected {
                Image(systemName: "checkmark").foregroundStyle(palette.accent).accessibilityLabel("Selected")
            }
        }
        .contentShape(Rectangle())
    }
}

/// Every run the computer still has the model of.
struct AidenRoutineRunsView: View {
    let runs: [AidenRoutineModelRun]

    var body: some View {
        AidenLargeTitlePage("Runs so far") {
            AidenGroupedCard(footer: "When each run started, and the model it ran on.") { AidenRoutineRunRows(runs: runs) }
        }
    }
}

private struct AidenRoutineRunRows: View {
    let runs: [AidenRoutineModelRun]

    var body: some View {
        ForEach(runs) { run in
            NavigationLink {
                AidenRoutineModelRunView(run: run)
            } label: {
                AidenSettingsRow(title: "\(day(run.admittedAt))", subtitle: detail(run), accessory: .chevron)
            }
            .buttonStyle(AidenSettingsRowButtonStyle())
        }
    }

    private func detail(_ run: AidenRoutineModelRun) -> LocalizedStringKey {
        run.model.fallbackReason == nil ? "\(run.model.modelLabel)" : "\(run.model.modelLabel) · Configured fallback used"
    }
}

struct AidenRoutineModelRunView: View {
    let run: AidenRoutineModelRun

    var body: some View {
        AidenLargeTitlePage("Run") {
            AidenSettingsSection("Model it ran on", footer: fallback) {
                row("Service", run.model.providerLabel)
                row("Model", run.model.modelLabel)
                row("Thinking", run.model.actual.thinkingLevel.title)
            }
            if run.model.chosen != run.model.actual {
                AidenSettingsSection("Model you chose") {
                    row("Service", run.model.chosenProviderLabel)
                    row("Model", run.model.chosenModelLabel)
                    row("Thinking", run.model.chosen.thinkingLevel.title)
                }
            }
            AidenSettingsSection("Timing") {
                row("Started by", trigger)
                row("Asked for", date(run.admittedAt))
                row("Started", run.startedAt.map { date($0) } ?? "Not started yet")
                if let scheduled = run.scheduledFor {
                    row("Scheduled for", date(scheduled, timezone: run.timezone))
                    if let timezone = run.timezone { row("Time zone", timezone) }
                    if let started = run.startedAt, started > scheduled {
                        row("Started late", Duration.seconds(Double(started - scheduled) / 1000)
                            .formatted(.units(allowed: [.hours, .minutes, .seconds], width: .wide)))
                    }
                }
            }
        }
    }

    private var fallback: LocalizedStringKey? {
        switch run.model.fallbackReason {
        case nil: nil
        case .modelUnavailable: "Configured fallback used because the chosen model was unavailable."
        default: "Configured fallback used because the chosen provider credentials were unavailable."
        }
    }

    private var trigger: String { run.triggerKind.rawValue.replacingOccurrences(of: "_", with: " ").capitalized }

    private func row(_ title: LocalizedStringKey, _ value: String) -> some View {
        AidenSettingsRow(title: title, accessory: .value("\(value)"))
    }
}

private func day(_ ms: Int) -> String {
    Date(timeIntervalSince1970: Double(ms) / 1000).formatted(.dateTime.weekday(.wide).month().day().hour().minute())
}

private func date(_ ms: Int, timezone: String? = nil) -> String {
    var style = Date.FormatStyle(date: .abbreviated, time: .standard)
    if let timezone, let resolved = TimeZone(identifier: timezone) {
        style.timeZone = resolved
    }
    return Date(timeIntervalSince1970: Double(ms) / 1000).formatted(style)
}
