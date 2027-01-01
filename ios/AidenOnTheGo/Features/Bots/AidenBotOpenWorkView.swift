import SwiftUI

struct AidenBotOpenWorkView: View {
    @Bindable var coordinator: AidenRemoteCoordinator
    /// The Bot's own machine; nil follows the selected one.
    let machine: String?
    let botID: String
    let botName: String
    @Environment(\.aidenPalette) private var palette
    @Environment(\.scenePhase) private var scenePhase
    @State private var model: AidenBotOpenWorkModel?
    @State private var context: AidenRemoteRequestContext?

    var body: some View {
        Group {
            if let model, context.map(coordinator.holds) == true, coordinator.botServer(on: machine)?.supportsBotOpenWork == true {
                AidenOpenWorkListView(coordinator: coordinator, machine: machine, model: model, botName: botName)
            } else {
                AidenPlainNotice(
                    "Open work unavailable",
                    message: "Connect to a paired computer that supports Open work and grants Bot and chat access."
                )
                .frame(maxHeight: .infinity)
                .background(AidenSettingsTokens.pageBackground(palette).ignoresSafeArea())
                .navigationTitle("Open work")
                .navigationBarTitleDisplayMode(.inline)
            }
        }
        .task {
            guard model == nil, coordinator.botServer(on: machine)?.supportsBotOpenWork == true,
                  let current = try? coordinator.botContext(on: machine), let client = try? coordinator.remoteClient(for: current) else { return }
            context = current
            model = AidenBotOpenWorkModel(botID: botID, transport: client, isCurrent: {
                coordinator.holds(current) && coordinator.botServer(on: machine)?.supportsBotOpenWork == true
            }, mayWrite: {
                coordinator.botConnectionState(on: machine) == .connected && coordinator.botInstallation(on: machine)?.canWriteBots == true
            }, store: .shared, scope: .init(instanceID: current.instanceId, deviceID: current.deviceId, botID: botID))
            await model?.load()
        }
        .task(id: scenePhase) {
            guard scenePhase == .active else { return }
            await model?.load()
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

struct AidenOpenWorkListView: View {
    @Bindable var coordinator: AidenRemoteCoordinator
    /// The Bot's own machine; nil follows the selected one.
    let machine: String?
    @Bindable var model: AidenBotOpenWorkModel
    let botName: String

    @Environment(\.aidenPalette) private var palette
    @Environment(\.aidenReduceMotion) private var reduceMotion
    @State private var showingEditor = false
    @State private var selectedID: String?
    /// Finished states show their latest few until asked for the rest.
    @State private var unfolded: Set<AidenOpenWorkState> = []

    private static let latest = 5

    var body: some View {
        AidenLargeTitlePage("Open work") {
            if let error = model.loadError {
                AidenBotPageTrouble(text: error, isAlone: model.snapshot == nil) { Task { await model.load() } }
                    .transition(.aidenArrive(reduceMotion: reduceMotion))
            }
            if model.uncertain { AidenOpenWorkPendingSection(model: model) }
            if let snapshot = model.snapshot {
                work(snapshot)
            } else if model.isLoading {
                AidenBotRowsSkeleton(label: "Loading Open work")
            }
        }
        .aidenAnimation(.settle, value: model.snapshot?.items.map { "\($0.id) \($0.state.rawValue)" })
        .aidenAnimation(.settle, value: unfolded)
        .aidenAnimation(.fade, value: model.snapshot == nil)
        .aidenAnimation(.change, value: model.uncertain)
        .refreshable { await model.load() }
        .toolbar {
            ToolbarItem(placement: .primaryAction) {
                Button(model.draft == nil ? "Add item" : "Continue draft", systemImage: model.draft == nil ? "plus" : "pencil") {
                    if model.draft == nil { model.begin() }
                    showingEditor = true
                }
                .disabled(!model.canMutate)
            }
        }
        .navigationDestination(isPresented: $showingEditor) { AidenOpenWorkEditorView(model: model, botName: botName) }
        .onChange(of: showingEditor) { _, showing in if !showing { model.leave() } }
        .navigationDestination(item: $selectedID) { id in
            AidenOpenWorkDetailView(coordinator: coordinator, machine: machine, model: model, botName: botName, itemID: id)
        }
        .alert("Open work", isPresented: Binding(
            get: { model.message != nil && selectedID == nil && !showingEditor }, set: { if !$0 { model.message = nil } }
        )) {
            Button("OK", role: .cancel) { model.message = nil }
        } message: {
            Text(model.message ?? "")
        }
        .aidenBotControlFeedback(problem: model.message, confirmation: model.confirmation)
    }

    @ViewBuilder
    private func work(_ snapshot: AidenOpenWorkSnapshot) -> some View {
        if snapshot.items.isEmpty {
            AidenPlainNotice(
                "No open work yet", message: "Add a responsibility, or ask \(botName) to keep track of work you give it. \(footer)"
            )
            .padding(.top, AidenSpacing.xxxl)
        } else {
            ForEach(AidenOpenWorkState.allCases) { state in
                let items = snapshot.items.filter { $0.state == state }
                let shown = state.isActive || unfolded.contains(state) ? items : Array(items.prefix(Self.latest))
                if !items.isEmpty {
                    AidenSettingsSection("\(state.title)") {
                        ForEach(shown) { item in
                            row(item).transition(.opacity)
                        }
                        if shown.count < items.count {
                            AidenSettingsRow(title: "Show all \(items.count)", action: { unfolded.insert(state) })
                        }
                    }
                    .transition(.opacity)
                }
            }
            AidenBotPageNote(footer)
            if model.isNearLimit {
                AidenBotPageNote("\(model.countSummary). Your computer keeps up to 64 active items and 128 items in history.")
            }
        }
    }

    private var footer: String {
        "Things \(botName) is keeping track of for you. Adding one doesn’t start a run or schedule work."
    }

    private func row(_ item: AidenOpenWorkItem) -> some View {
        AidenSettingsRow(
            title: "\(item.title)", subtitle: secondLine(item), accessory: .chevron, action: { selectedID = item.id }
        )
        .accessibilityHint("Opens item details and actions")
        .contextMenu { menu(item) }
        .accessibilityActions { menu(item) }
    }

    private func secondLine(_ item: AidenOpenWorkItem) -> LocalizedStringKey? {
        if item.execution.state != .idle {
            let state = Text(verbatim: item.execution.state.rawValue.capitalized).foregroundStyle(palette.activityText)
            return "\(state)\(item.waitingReason.map { " · \($0)" } ?? "")"
        }
        return item.waitingReason.map { "\($0)" }
    }

    @ViewBuilder
    private func menu(_ item: AidenOpenWorkItem) -> some View {
        if model.canMutate, !item.hasPendingStop {
            if item.state.isActive {
                Button("Mark done", systemImage: "checkmark.circle") { Task { await model.setState(item, .done) } }
            } else {
                Button("Reopen", systemImage: "arrow.uturn.backward") { Task { await model.setState(item, .open) } }
            }
        }
    }
}

struct AidenOpenWorkPendingSection: View {
    @Bindable var model: AidenBotOpenWorkModel

    var body: some View {
        AidenBotPendingCard(
            title: model.isCheckingStop ? "Waiting for Stop acknowledgement" : "Waiting for confirmation",
            detail: model.isCheckingStop
                ? "This Stop request hasn’t been confirmed. The item stays unfinished; Stop and dismiss waits for acknowledgement."
                : "A previous request may have reached your computer. Other changes wait until its outcome is known. Your draft is kept.",
            checkTitle: "Refresh from computer",
            retryTitle: model.isCheckingStop ? "Check same Stop request" : "Retry same request",
            canRetry: model.canWrite && !model.isBusy,
            check: { Task { await model.load() } },
            retry: { Task { await model.retryPending() } }
        )
    }
}

private struct AidenOpenWorkEvidenceTarget: Identifiable {
    let item: AidenOpenWorkItem
    let kind: AidenOpenWorkEvidenceKind
    var id: String { "\(item.id):\(kind.rawValue)" }
}

struct AidenOpenWorkDetailView: View {
    @Bindable var coordinator: AidenRemoteCoordinator
    /// The Bot's own machine; nil follows the selected one.
    let machine: String?
    @Bindable var model: AidenBotOpenWorkModel
    let botName: String
    let itemID: String

    @Environment(\.aidenPalette) private var palette
    @State private var editor = false
    @State private var evidenceTarget: AidenOpenWorkEvidenceTarget?
    @State private var confirming: AidenOpenWorkMutation.Action?

    private var item: AidenOpenWorkItem? { model.snapshot?.items.first { $0.id == itemID } }

    var body: some View {
        AidenLargeTitlePage("Open work") {
            if model.uncertain { AidenOpenWorkPendingSection(model: model) }
            if let item {
                facts(item)
                actions(item)
                if showsLinked(item) { linked(item) }
            } else {
                AidenPlainNotice(
                    "Item unavailable", message: "It may have been removed on your computer. Any saved draft is kept."
                )
                .padding(.top, AidenSpacing.xxxl)
            }
        }
        .aidenAnimation(.change, value: item)
        .aidenAnimation(.change, value: model.uncertain)
        .refreshable { await model.load() }
        .toolbar {
            ToolbarItem(placement: .primaryAction) {
                if model.isBusy {
                    ProgressView().accessibilityLabel("Working")
                } else if let item {
                    Button("Edit") { edit(item) }
                        .aidenBotBarButton()
                        .accessibilityLabel("Edit item")
                        .disabled(!model.canMutate || item.hasPendingStop)
                }
            }
        }
        .navigationDestination(isPresented: $editor) { AidenOpenWorkEditorView(model: model, botName: botName) }
        .onChange(of: editor) { _, showing in if !showing { model.leave() } }
        .sheet(item: $evidenceTarget, onDismiss: { model.closeEvidence() }) { target in
            AidenOpenWorkEvidenceView(model: model, item: target.item, kind: target.kind)
        }
        .aidenConfirmCover(isPresented: confirming != nil, onDismiss: { confirming = nil }) {
            AidenConfirmCard(
                title: confirmationTitle,
                message: confirmationMessage,
                confirmTitle: confirmationAction,
                onCancel: { confirming = nil },
                onConfirm: {
                    if let confirming, let item { Task { await model.act(confirming, on: item) } }
                    confirming = nil
                }
            )
        }
        .alert("Open work", isPresented: Binding(
            get: { model.message != nil && !editor && evidenceTarget == nil }, set: { if !$0 { model.message = nil } }
        )) {
            Button("OK", role: .cancel) { model.message = nil }
        } message: {
            Text(model.message ?? "")
        }
    }

    private func edit(_ item: AidenOpenWorkItem) {
        if model.draft == nil { model.begin(item: item) }
        if model.baseline?.id == item.id {
            editor = true
        } else {
            model.message = "Continue or discard your saved draft before editing another item."
        }
    }

    private func facts(_ item: AidenOpenWorkItem) -> some View {
        VStack(alignment: .leading, spacing: AidenSpacing.s) {
            AidenGroupedCard {
                VStack(alignment: .leading, spacing: AidenSpacing.s) {
                    Text(verbatim: item.title)
                        .aidenType(.rowTitle)
                        .fontWeight(.semibold)
                        .foregroundStyle(palette.foreground)
                        .accessibilityAddTraits(.isHeader)
                    if !item.note.isEmpty {
                        Text(verbatim: item.note)
                            .aidenType(.rowTitle)
                            .foregroundStyle(palette.secondary)
                    }
                }
                .textSelection(.enabled)
                .fixedSize(horizontal: false, vertical: true)
                .frame(maxWidth: .infinity, alignment: .leading)
                .padding(.horizontal, AidenSettingsTokens.rowHPadding)
                .padding(.vertical, AidenSpacing.l)
                .aidenSeparatorInset(hasIcon: false)
                AidenSettingsRow(title: "State", accessory: .value("\(item.state.title)"))
                if let reason = item.waitingReason { AidenSettingsRow(title: "Waiting for", subtitle: "\(reason)") }
                if item.execution.state != .idle {
                    AidenSettingsRow(title: "Linked run", accessory: .value("\(item.execution.state.rawValue.capitalized)"))
                }
            }
            if let completion = item.completion {
                AidenBotPageNote(completion.by == .person ? "Marked done by you." : "Marked done by \(botName).")
            }
            if let stop = item.lastStop { AidenBotPageNote(stop.description) }
            if let explanation = item.execution.explanation, item.execution.blockedReason != .notLinked {
                AidenBotPageNote(explanation)
            }
        }
    }

    private func actions(_ item: AidenOpenWorkItem) -> some View {
        let undo = model.snapshot?.undo.first { $0.itemId == itemID }
        return AidenGroupedCard(
            footer: undo == nil ? nil
                : "Undo is available for 24 hours unless the item changes. It restores metadata and doesn’t reverse effects already performed."
        ) {
            if item.state.isActive {
                AidenSettingsRow(title: "Mark done", action: { Task { await model.setState(item, .done) } })
            } else {
                AidenSettingsRow(title: "Reopen", action: { Task { await model.setState(item, .open) } })
            }
            if item.state != .dismissed {
                AidenSettingsRow(title: "Dismiss", action: { confirming = .dismiss })
            }
            if item.execution.canStop {
                AidenSettingsRow(title: "Stop linked run", action: { confirming = .stop })
                AidenSettingsRow(title: "Stop and dismiss", action: { confirming = .stopAndDismiss })
            }
            if let undo {
                AidenSettingsRow(title: "Undo last change", action: { Task { await model.undo(undo) } })
                    .disabled(!undo.isAvailable())
            }
        }
        .disabled(!model.canMutate || item.hasPendingStop)
    }

    private var showsPeers: Bool { coordinator.botServer(on: machine)?.supportsBotPeerExchanges == true }

    private func showsLinked(_ item: AidenOpenWorkItem) -> Bool {
        item.hasSource || item.hasResult || showsPeers && !peerExchangeIDs(item).isEmpty
    }

    private func linked(_ item: AidenOpenWorkItem) -> some View {
        AidenSettingsSection("\(origin(item))") {
            if showsPeers {
                ForEach(peerExchangeIDs(item), id: \.self) { exchangeID in
                    NavigationLink {
                        AidenBotPeerExchangeView(coordinator: coordinator, machine: machine, botID: model.botID, exchangeID: exchangeID)
                    } label: {
                        AidenSettingsRow(title: "View peer exchange", accessory: .chevron)
                    }
                    .buttonStyle(AidenSettingsRowButtonStyle())
                }
            }
            if item.hasSource {
                AidenSettingsRow(title: "View source", accessory: .chevron, action: {
                    evidenceTarget = .init(item: item, kind: .source)
                })
            }
            if item.hasResult {
                AidenSettingsRow(title: "View result", accessory: .chevron, action: {
                    evidenceTarget = .init(item: item, kind: .result)
                })
            }
        }
    }

    private func origin(_ item: AidenOpenWorkItem) -> String {
        switch item.source.kind {
        case .peer: "From another Bot"
        case .person: "From your request"
        case .routine: "From a routine"
        }
    }

    private func peerExchangeIDs(_ item: AidenOpenWorkItem) -> [String] {
        var ids = item.links.filter { $0.kind == .peer }.compactMap(\.exchangeId)
        if let source = item.source.exchangeId { ids.insert(source, at: 0) }
        var seen: Set<String> = []
        return ids.filter { seen.insert($0).inserted }
    }

    private var confirmationTitle: LocalizedStringKey {
        switch confirming {
        case .stop: "Stop the linked run?"
        case .stopAndDismiss: "Stop and dismiss this item?"
        default: "Dismiss this item?"
        }
    }

    private var confirmationAction: LocalizedStringKey {
        switch confirming {
        case .stop: "Stop linked run"
        case .stopAndDismiss: "Stop and dismiss"
        default: "Dismiss"
        }
    }

    private var confirmationMessage: LocalizedStringKey {
        switch confirming {
        case .stop: "The computer stops only the run linked to this item. The item stays unfinished."
        case .stopAndDismiss: "The item is dismissed only after the computer confirms the linked run stopped or had already finished."
        default: "Dismiss keeps history and doesn’t stop a run. Undo won’t reverse external effects."
        }
    }
}

struct AidenOpenWorkEvidenceView: View {
    @Bindable var model: AidenBotOpenWorkModel
    let item: AidenOpenWorkItem
    let kind: AidenOpenWorkEvidenceKind

    @Environment(\.dismiss) private var dismiss
    @Environment(\.aidenPalette) private var palette

    var body: some View {
        NavigationStack {
            ScrollView {
                VStack(alignment: .leading, spacing: AidenSpacing.l) {
                    if let evidence = model.evidence {
                        Text(evidence.title)
                            .aidenType(.rowTitle)
                            .fontWeight(.semibold)
                            .accessibilityAddTraits(.isHeader)
                        Text(evidence.text)
                            .aidenType(.rowTitle)
                            .textSelection(.enabled)
                            .accessibilityIdentifier("open-work.evidence-text")
                        if evidence.truncated { footnote("This is a truncated excerpt.") }
                        footnote("Supporting transcript material. This excerpt does not by itself verify that the task succeeded.")
                    } else if let error = model.evidenceError {
                        AidenPlainNotice("\(error)")
                            .frame(maxWidth: .infinity)
                            .padding(.top, AidenSpacing.xxxl)
                    } else {
                        footnote("Loading \(kind.rawValue)…")
                    }
                }
                .foregroundStyle(palette.foreground)
                .frame(maxWidth: .infinity, alignment: .leading)
                .padding(AidenSpacing.xl)
            }
            .aidenAnimation(.fade, value: model.evidence == nil)
            .background(AidenSettingsTokens.pageBackground(palette).ignoresSafeArea())
            .navigationTitle(kind.title)
            .navigationBarTitleDisplayMode(.inline)
            .toolbar {
                ToolbarItem(placement: .cancellationAction) {
                    Button("Done") { dismiss() }.aidenBotBarButton()
                }
            }
        }
        .task { await model.loadEvidence(item: item, kind: kind) }
        .onDisappear { model.closeEvidence() }
    }

    private func footnote(_ text: String) -> some View {
        Text(verbatim: text)
            .aidenType(.footnote)
            .foregroundStyle(palette.secondary)
    }
}
