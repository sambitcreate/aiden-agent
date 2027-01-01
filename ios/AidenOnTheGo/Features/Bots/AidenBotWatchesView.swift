import SwiftUI

/// Profile destination. A frozen host/device context prevents responses from
/// another pairing from entering this page; reconnect keeps the editor alive.
struct AidenBotWatchesView: View {
    @Bindable var coordinator: AidenRemoteCoordinator
    /// The Bot's own machine; nil follows the selected one.
    let machine: String?
    let botID: String
    let botName: String
    @Environment(\.aidenPalette) private var palette
    @Environment(\.scenePhase) private var scenePhase
    @State private var model: AidenBotWatchModel?
    @State private var capturedContext: AidenRemoteRequestContext?
    @State private var modelRoutineID: String?

    private var isOffered: Bool { coordinator.botServer(on: machine)?.supportsBotWatches == true }
    private var offersModels: Bool { coordinator.botServer(on: machine)?.supportsBotRoutineModels == true }

    var body: some View {
        Group {
            if let model, capturedContext.map(coordinator.holds) == true, isOffered {
                AidenBotWatchListView(
                    model: model,
                    botName: botName,
                    computer: coordinator.botInstallation(on: machine)?.name,
                    onModel: offersModels ? { modelRoutineID = $0 } : nil
                )
            } else {
                AidenPlainNotice("Watches unavailable", message: "Connect to a paired computer that supports Bot watches.")
                    .frame(maxHeight: .infinity)
                    .background(AidenSettingsTokens.pageBackground(palette).ignoresSafeArea())
                    .navigationTitle("Watches")
                    .navigationBarTitleDisplayMode(.inline)
            }
        }
        .sheet(isPresented: Binding(get: { modelRoutineID != nil }, set: { if !$0 { modelRoutineID = nil } })) {
            if let modelRoutineID {
                AidenBotRoutineModelsView(
                    coordinator: coordinator, machine: machine, botID: botID, botName: botName, routineID: modelRoutineID
                )
            }
        }
        .task {
            guard model == nil, coordinator.botServer(on: machine)?.supportsBotWatches == true,
                  let context = try? coordinator.botContext(on: machine),
                  let client = try? coordinator.remoteClient(for: context) else { return }
            capturedContext = context
            model = AidenBotWatchModel(botID: botID, transport: client, isCurrent: {
                coordinator.holds(context) && coordinator.botServer(on: machine)?.supportsBotWatches == true
            }, mayWrite: {
                coordinator.botConnectionState(on: machine) == .connected
                    && coordinator.botInstallation(on: machine)?.canWriteBots == true
            }, draftStore: .shared, draftScope: .init(instanceID: context.instanceId, deviceID: context.deviceId, botID: botID))
            await model?.load()
        }
        .task(id: scenePhase) {
            // Cache reads only. The host owns connector polling, even when this page closes.
            guard scenePhase == .active else { return }
            while !Task.isCancelled {
                try? await Task.sleep(for: .seconds(15))
                guard !Task.isCancelled else { return }
                await model?.load()
            }
        }
        .onChange(of: coordinator.botConnectionState(on: machine) == .connected) { _, connected in
            if connected { Task { await model?.load() } }
        }
    }
}

struct AidenBotWatchListView: View {
    @Bindable var model: AidenBotWatchModel
    let botName: String
    /// The computer that does the checking, once its name is known.
    var computer: String?
    var onModel: ((String) -> Void)?

    @Environment(\.aidenPalette) private var palette
    @Environment(\.aidenReduceMotion) private var reduceMotion
    @State private var showingEditor = false
    @State private var deleting: AidenBotWatch?
    @State private var running: AidenBotWatch?

    var body: some View {
        AidenLargeTitlePage("Watches") {
            if let error = model.loadError {
                AidenBotPageTrouble(text: error, isAlone: model.list == nil) { Task { await model.load() } }
                    .transition(.aidenArrive(reduceMotion: reduceMotion))
            }
            if model.uncertain {
                AidenBotPendingCard(
                    title: "Waiting for confirmation",
                    detail: "A previous request may have reached your computer. Other changes wait until its outcome is known.",
                    checkTitle: "Check computer",
                    retryTitle: "Retry same request",
                    canRetry: model.canWrite && !model.isBusy,
                    check: { Task { await model.load() } },
                    retry: { Task { await model.retryPending() } }
                )
            }
            if let list = model.list {
                watches(list)
            } else if model.isLoading {
                AidenBotRowsSkeleton(label: "Loading watches")
            }
            if let result = model.testResult, !showingEditor {
                AidenBotWatchTestSection(result: result)
                    .transition(.aidenArrive(reduceMotion: reduceMotion))
            }
        }
        .aidenAnimation(.settle, value: model.list?.watches.map(\.id))
        .aidenAnimation(.fade, value: model.list == nil)
        .aidenAnimation(.change, value: model.uncertain)
        .aidenAnimation(.change, value: model.confirmation)
        .aidenAnimation(.change, value: model.testResult)
        .refreshable { await model.load() }
        .toolbar {
            ToolbarItem(placement: .primaryAction) {
                Button(model.draft == nil ? "Add watch" : "Continue draft", systemImage: model.draft == nil ? "plus" : "pencil") {
                    if model.draft == nil { model.begin() }
                    showingEditor = true
                }
                .disabled(!model.canWrite || model.isBusy || model.uncertain)
            }
        }
        .navigationDestination(isPresented: $showingEditor) { AidenBotWatchEditorView(model: model, botName: botName) }
        .onChange(of: showingEditor) { _, showing in if !showing { model.leave() } }
        .aidenConfirmCover(isPresented: deleting != nil, onDismiss: { deleting = nil }) {
            AidenBotWatchDeleteCard(onCancel: { deleting = nil }) {
                if let deleting { Task { await model.remove(deleting) } }
                deleting = nil
            }
        }
        .aidenConfirmCover(isPresented: running != nil, onDismiss: { running = nil }) {
            AidenConfirmCard(
                title: "Run this watch now?",
                message: "This asks your paired computer to run the Bot under its current access and limits.",
                confirmTitle: "Run now",
                isDestructive: false,
                onCancel: { running = nil },
                onConfirm: {
                    if let running { Task { await model.run(running) } }
                    running = nil
                }
            )
        }
        .alert("Watches", isPresented: Binding(get: { model.message != nil && !showingEditor }, set: { if !$0 { model.message = nil } })) {
            Button("OK", role: .cancel) { model.message = nil }
        } message: {
            Text(model.message ?? "")
        }
        .aidenBotControlFeedback(problem: model.message, confirmation: model.confirmation)
    }

    @ViewBuilder
    private func watches(_ list: AidenBotWatchList) -> some View {
        if !list.supported {
            AidenPlainNotice(
                "Watches unavailable", message: list.unavailableReason ?? "Watches aren’t available on this computer."
            )
            .padding(.top, AidenSpacing.xxxl)
        } else if list.watches.isEmpty {
            AidenPlainNotice("No watches yet", message: "Choose a source and tell \(botName) what to do when it changes. \(footer)")
                .padding(.top, AidenSpacing.xxxl)
        } else {
            VStack(alignment: .leading, spacing: AidenSpacing.s) {
                AidenGroupedCard {
                    ForEach(list.watches) { watch in
                        row(watch).transition(.opacity)
                    }
                }
                if let said = model.confirmation, said.showsWords {
                    AidenBotPageNote(said.words)
                        .transition(.aidenArrive(reduceMotion: reduceMotion))
                }
                AidenBotPageNote(footer)
            }
        }
    }

    private var footer: String {
        "\(computer ?? "Your computer") checks while Aiden is open and it is awake, even when this phone is away."
    }

    private func row(_ watch: AidenBotWatch) -> some View {
        AidenSettingsRow(
            title: "\(watch.name)",
            subtitle: secondLine(watch),
            accessory: .chevron,
            action: { showingEditor = model.open(watch) }
        )
        .accessibilityHint("Opens watch settings")
        .contextMenu { menu(watch) }
        .accessibilityActions { menu(watch) }
        .disabled(model.isBusy || model.uncertain)
    }

    private func secondLine(_ watch: AidenBotWatch) -> LocalizedStringKey {
        if let problem = watch.lastError { return "\(Text(verbatim: problem).foregroundStyle(palette.dangerText))" }
        let state = Text(verbatim: watch.state.label)
            .foregroundStyle(watch.state == .error ? palette.dangerText : palette.secondary)
        return "\(state) · every \(watch.everyMinutes) minutes"
    }

    @ViewBuilder
    private func menu(_ watch: AidenBotWatch) -> some View {
        if model.canWrite {
            Button(watch.enabled ? "Pause" : "Resume", systemImage: watch.enabled ? "pause" : "play") {
                Task { await model.setEnabled(watch, !watch.enabled) }
            }
            if let onModel {
                Button("Model", systemImage: "slider.horizontal.3") { onModel(watch.id) }
            }
            Button("Test check", systemImage: "checkmark.circle") { Task { await model.testSaved(watch) } }
            Button("Run now", systemImage: "play.circle") { running = watch }
            Button("Delete watch", systemImage: "trash", role: .destructive) { deleting = watch }
        }
    }
}

struct AidenBotWatchDeleteCard: View {
    let onCancel: () -> Void
    let onConfirm: () -> Void

    var body: some View {
        AidenConfirmCard(
            title: "Delete this watch?",
            message: "This stops future checks. Work already admitted on your computer may still finish.",
            confirmTitle: "Delete watch",
            onCancel: onCancel,
            onConfirm: onConfirm
        )
    }
}

struct AidenBotWatchTestSection: View {
    let result: AidenBotWatchTestResult

    var body: some View {
        AidenSettingsSection(
            "Test check", footer: "Preview only. This doesn’t run the Bot or advance the saved baseline."
        ) {
            AidenSettingsRow(title: "\(summary)", subtitle: "\(result.result.rawValue.capitalized)")
            ForEach(Array(result.preview.enumerated()), id: \.offset) { _, label in AidenSettingsRow(title: "\(label)") }
        }
    }

    private var summary: String {
        let items = result.itemCount == 1 ? "1 matching item" : "\(result.itemCount) matching items"
        return "\(items), \(result.changeCount == 1 ? "1 change" : "\(result.changeCount) changes")"
    }
}
