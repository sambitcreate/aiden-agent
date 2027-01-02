import SwiftUI

struct AidenBotPeersView: View {
    @Bindable var coordinator: AidenRemoteCoordinator
    /// The Bot's own machine; nil follows the selected one.
    let machine: String?
    let botID: String; let botName: String
    @Environment(\.scenePhase) private var scenePhase
    @State private var visible = false
    @State private var model: AidenBotPeersModel?
    @State private var context: AidenRemoteRequestContext?
    @State private var resourceOwner: String?
    @Environment(\.aidenPalette) private var palette
    var body: some View {
        Group {
            if let model, model.botID == botID, context.map(coordinator.holds) == true, coordinator.botServer(on: machine)?.supportsBotPeers == true {
                AidenBotPeersForm(model: model, botName: botName) { exchange in
                    AidenBotPeerExchangeView(coordinator: coordinator, machine: machine, botID: botID, exchangeID: exchange.id)
                }
            } else {
                ContentUnavailableView("Other Bots unavailable", systemImage: "bubble.left.and.bubble.right",
                    description: Text("Connect to a computer that lets its Bots ask each other for help and grants access to this Bot."))
            }
        }
        .navigationTitle("Other Bots")
        .onAppear { visible = true; updateActive() }
        .onDisappear { visible = false; updateActive() }
        .onChange(of: scenePhase) { _, _ in updateActive(); if scenePhase == .active { Task { await model?.load() } } }
        .task(id: "\(coordinator.botInstallation(on: machine)?.id ?? "")|\(botID)") {
            resourceOwner = botID
            guard coordinator.botServer(on: machine)?.supportsBotPeers == true, let current = try? coordinator.botContext(on: machine), let client = try? coordinator.remoteClient(for: current) else { return }
            context = current
            model = AidenBotPeersModel(botID: botID, transport: client,
                isCurrent: { resourceOwner == botID && visible && UIApplication.shared.applicationState == .active && coordinator.holds(current) && coordinator.botConnectionState(on: machine) == .connected && coordinator.botServer(on: machine)?.supportsBotPeers == true },
                mayWrite: { coordinator.botInstallation(on: machine)?.canWriteBots == true },
                mayReadExchanges: { coordinator.botServer(on: machine)?.supportsBotPeerExchanges == true },
                store: .shared, scope: .init(instanceID: current.instanceId, deviceID: current.deviceId, botID: botID))
            updateActive(); await model?.load()
        }
        .onChange(of: coordinator.botConnectionState(on: machine) == .connected) { _, connected in
            updateActive(); if connected, scenePhase == .active, visible { Task { await model?.load() } }
        }
        .onChange(of: coordinator.botServer(on: machine)?.supportsBotPeers == true) { _, supported in updateActive(); if supported, visible, scenePhase == .active { Task { await model?.load() } } }
        .background(AidenSettingsTokens.pageBackground(palette).ignoresSafeArea())
    }
    private func updateActive() { model?.setActive(visible && scenePhase == .active && coordinator.botConnectionState(on: machine) == .connected && coordinator.botServer(on: machine)?.supportsBotPeers == true) }
}

struct AidenBotPeersForm<ExchangeDestination: View>: View {
    @Bindable var model: AidenBotPeersModel
    let botName: String
    let destination: (AidenPeerExchangeSummary) -> ExchangeDestination
    @Environment(\.aidenPalette) private var palette
    @Environment(\.scenePhase) private var scenePhase
    @Environment(AidenHapticCenter.self) private var haptics: AidenHapticCenter?
    @State private var approval: Approval?
    @State private var revocation: Revocation?
    private struct Approval { let bot: AidenPeerCatalog.Bot; let catalogRevision: String; let visit: Int }
    private struct Revocation { let pair: AidenPeerPair; let visit: Int }

    var body: some View {
        ScrollView {
            VStack(alignment: .leading, spacing: AidenSpacing.xxl) {
                Text("Approve a named pair so these Bots can request help in both directions. Each Bot keeps its own rules, access and spending limits. Approval doesn’t authorize protected actions or share unrelated history.")
                    .aidenType(.footnote)
                    .foregroundStyle(palette.secondary)
                    .fixedSize(horizontal: false, vertical: true)
                    .padding(.horizontal, AidenSettingsTokens.captionHPadding)

                if model.loading {
                    AidenGroupedCard {
                        HStack(spacing: AidenSpacing.m) {
                            ProgressView()
                            Text("Loading other Bots")
                                .aidenType(.rowTitle)
                                .foregroundStyle(palette.secondary)
                        }
                        .padding(.horizontal, AidenSettingsTokens.rowHPadding)
                        .padding(.vertical, AidenSettingsTokens.rowVPadding)
                        .frame(maxWidth: .infinity, minHeight: AidenSettingsTokens.rowMinHeight, alignment: .leading)
                    }
                }

                if let message = model.message {
                    AidenGroupedCard {
                        Text(message)
                            .aidenType(.control)
                            .foregroundStyle(palette.secondary)
                            .fixedSize(horizontal: false, vertical: true)
                            .padding(.horizontal, AidenSettingsTokens.rowHPadding)
                            .padding(.vertical, AidenSpacing.m)
                            .frame(maxWidth: .infinity, alignment: .leading)
                    }
                }

                if model.pending != nil {
                    AidenSettingsSection("Waiting for confirmation") {
                        VStack(alignment: .leading, spacing: AidenSpacing.m) {
                            Text("The computer may have saved this change. Its exact request is kept; other changes wait until the outcome is known.")
                                .aidenType(.control)
                                .foregroundStyle(palette.secondary)
                                .fixedSize(horizontal: false, vertical: true)
                            ViewThatFits(in: .horizontal) {
                                HStack(spacing: AidenSpacing.s) { pendingActions }
                                VStack(alignment: .leading, spacing: AidenSpacing.s) { pendingActions }
                            }
                        }
                        .padding(AidenSpacing.l)
                        .frame(maxWidth: .infinity, alignment: .leading)
                        .accessibilityIdentifier("bot_peers_pending_section")
                    }
                }

                if model.needsReview {
                    AidenSettingsSection("Changed on your computer") {
                        VStack(alignment: .leading, spacing: AidenSpacing.m) {
                            if let settings = model.settings {
                                Text(settings.routingDescription.isEmpty ? "No saved routing description" : settings.routingDescription)
                                    .aidenType(.rowTitle)
                                    .foregroundStyle(palette.foreground)
                                    .fixedSize(horizontal: false, vertical: true)
                            }
                            Text("Refresh and review the current pairs and description before saving your retained draft.")
                                .aidenType(.control)
                                .foregroundStyle(palette.secondary)
                                .fixedSize(horizontal: false, vertical: true)
                            ViewThatFits(in: .horizontal) {
                                HStack(spacing: AidenSpacing.s) { reviewActions }
                                VStack(alignment: .leading, spacing: AidenSpacing.s) { reviewActions }
                            }
                        }
                        .padding(AidenSpacing.l)
                        .frame(maxWidth: .infinity, alignment: .leading)
                    }
                }

                if model.settings != nil {
                    AidenSettingsSection(
                        "Routing description",
                        footer: "Shared only with approved peers. Describe the help this Bot offers; leave out secrets and unrelated instructions. Up to 1,000 Unicode characters and 2 KB."
                    ) {
                        VStack(alignment: .leading, spacing: AidenSpacing.m) {
                            TextField("How approved peers should use this Bot", text: $model.draft, axis: .vertical)
                                .aidenType(.rowTitle)
                                .lineLimit(3...8)
                                .disabled(!model.canEdit)
                                .accessibilityLabel("Routing description")
                            Button("Save description") {
                                haptics?.play(.selection)
                                Task { await model.describe() }
                            }
                            .buttonStyle(AidenCapsuleButtonStyle(kind: .primary))
                            .disabled(!model.canSaveDescription)
                        }
                        .padding(AidenSpacing.l)
                        .frame(maxWidth: .infinity, alignment: .leading)
                    }

                    AidenSettingsSection("Approved pairs") {
                        if model.settings?.pairs.isEmpty == true {
                            AidenSettingsRow(title: "No approved peers yet", accessory: .none)
                        } else {
                            ForEach(model.settings?.pairs ?? []) { pair in
                                VStack(alignment: .leading, spacing: AidenSpacing.s) {
                                    Text(pair.peer.name)
                                        .aidenType(.rowTitle)
                                        .foregroundStyle(palette.foreground)
                                    Text("Requests allowed in both directions")
                                        .aidenType(.footnote)
                                        .foregroundStyle(palette.secondary)
                                    Button("Revoke pair", role: .destructive) {
                                        haptics?.play(.soft)
                                        revocation = .init(pair: pair, visit: model.visitToken)
                                    }
                                    .buttonStyle(AidenCapsuleButtonStyle(kind: .softDanger))
                                    .disabled(!model.canEdit || model.needsReview)
                                    .accessibilityLabel("Revoke pair with \(pair.peer.name)")
                                }
                                .padding(.horizontal, AidenSettingsTokens.rowHPadding)
                                .padding(.vertical, AidenSpacing.m)
                                .frame(maxWidth: .infinity, alignment: .leading)
                            }
                        }
                    }

                    AidenSettingsSection("Approve another Bot") {
                        let bots = model.catalog?.bots ?? []
                        if bots.isEmpty {
                            AidenSettingsRow(title: "No other Bots are available on this computer.")
                        } else {
                            ForEach(bots) { bot in
                                let paired = model.settings?.pairs.contains(where: { $0.peer.botId == bot.botId }) == true
                                let subtitle: LocalizedStringKey? = !bot.available ? "Unavailable" : (paired ? "Already approved" : nil)
                                AidenSettingsRow(
                                    title: "\(bot.name)",
                                    subtitle: subtitle,
                                    accessory: model.canApprove(bot) ? .chevron : .none,
                                    action: {
                                        guard let revision = model.catalog?.revision else { return }
                                        haptics?.play(.selection)
                                        approval = .init(bot: bot, catalogRevision: revision, visit: model.visitToken)
                                    }
                                )
                                .disabled(!model.canApprove(bot))
                                .accessibilityHint("Review and approve a pair in both directions")
                            }
                        }
                    }
                }

                AidenSettingsSection("Exchanges") {
                    if !model.canReadExchanges {
                        Text("Bot and chat read access are needed to inspect exchanges.")
                            .aidenType(.control)
                            .foregroundStyle(palette.secondary)
                            .padding(.horizontal, AidenSettingsTokens.rowHPadding)
                            .padding(.vertical, AidenSpacing.m)
                            .frame(maxWidth: .infinity, alignment: .leading)
                    } else if model.exchanges.isEmpty {
                        AidenSettingsRow(title: "No peer exchanges yet")
                    } else {
                        ForEach(model.exchanges) { exchange in
                            NavigationLink {
                                destination(exchange)
                            } label: {
                                AidenSettingsRow(
                                    title: "\(exchange.title)",
                                    subtitle: "\(exchange.direction == .sent ? "To \(exchange.recipient.name)" : "From \(exchange.sender.name)") · \(peerTitle(exchange.state.rawValue))",
                                    accessory: .chevron
                                )
                            }
                            .buttonStyle(AidenSettingsRowButtonStyle())
                        }
                    }
                }

                Button("Refresh") {
                    haptics?.play(.selection)
                    Task { await model.load() }
                }
                .buttonStyle(AidenCapsuleButtonStyle(kind: .soft, fullWidth: true))
                .disabled(model.loading || model.busy)
            }
            .padding(.horizontal, AidenSpacing.l)
            .padding(.vertical, AidenSpacing.m)
            .aidenReadableColumn()
        }
        .scrollContentBackground(.hidden)
        .background(AidenSettingsTokens.pageBackground(palette).ignoresSafeArea())
        .alert("Approve \(botName) and \(approval?.bot.name ?? "peer")?", isPresented: Binding(get: { approval != nil }, set: { if !$0 { approval = nil } })) {
            if let captured = approval {
                Button("Approve both directions") { Task { await model.approve(captured.bot, catalogRevision: captured.catalogRevision, visit: captured.visit) } }
            }
            Button("Cancel", role: .cancel) { approval = nil }
        } message: { Text("\(botName) and \(approval?.bot.name ?? "this peer") can request help from each other. Each keeps its own rules, access and spending limits. Neither Bot gains fresh approval for protected actions.") }
        .confirmationDialog("Revoke \(botName) and \(revocation?.pair.peer.name ?? "peer")?", isPresented: Binding(get: { revocation != nil }, set: { if !$0 { revocation = nil } }), titleVisibility: .visible) {
            if let captured = revocation { Button("Revoke both directions", role: .destructive) { Task { await model.revoke(captured.pair, visit: captured.visit) } } }
            Button("Cancel", role: .cancel) { revocation = nil }
        } message: { Text("New requests will be refused. Already admitted effects may remain; inspect active exchanges for their current outcome.") }
        .onDisappear { approval = nil; revocation = nil }
        .onChange(of: scenePhase) { _, phase in if phase != .active { approval = nil; revocation = nil } }
    }

    @ViewBuilder
    private var pendingActions: some View {
        Button("Refresh peer settings") {
            haptics?.play(.selection)
            Task { await model.load() }
        }
        .buttonStyle(AidenCapsuleButtonStyle(kind: .soft))
        .disabled(model.loading || !model.canWrite)
        Button("Retry same request") {
            haptics?.play(.selection)
            Task { await model.retry() }
        }
        .buttonStyle(AidenCapsuleButtonStyle(kind: .primary))
        .disabled(!model.canWrite || model.busy)
    }

    @ViewBuilder
    private var reviewActions: some View {
        Button("Keep draft with current revision") {
            haptics?.play(.selection)
            model.keepDraft()
        }
        .buttonStyle(AidenCapsuleButtonStyle(kind: .primary))
        .disabled(!model.canEdit)
        Button("Use saved description") {
            haptics?.play(.soft)
            model.useSaved()
        }
        .buttonStyle(AidenCapsuleButtonStyle(kind: .soft))
        .disabled(!model.canEdit)
    }
}

struct AidenBotPeerExchangeView: View {
    @Bindable var coordinator: AidenRemoteCoordinator
    /// The Bot's own machine; nil follows the selected one.
    let machine: String?
    let botID: String; let exchangeID: String
    @Environment(\.scenePhase) private var scenePhase
    @Environment(\.aidenPalette) private var palette
    @State private var visible = false
    @State private var model: AidenBotPeerExchangeModel?
    @State private var context: AidenRemoteRequestContext?
    @State private var resourceOwner: String?
    var body: some View {
        Group {
            if let model, model.botID == botID, model.exchangeID == exchangeID, context.map(coordinator.holds) == true, coordinator.botServer(on: machine)?.supportsBotPeerExchanges == true {
                AidenBotPeerExchangeForm(model: model)
            } else { ContentUnavailableView("Exchange unavailable", systemImage: "bubble.left.and.bubble.right", description: Text("Connect to the computer that owns it with Bot, chat and peer access.")) }
        }
        .navigationTitle("Peer exchange").navigationBarTitleDisplayMode(.inline)
        .background(AidenSettingsTokens.pageBackground(palette).ignoresSafeArea())
        .onAppear { visible = true; updateActive() }
        .onDisappear { visible = false; updateActive() }
        .onChange(of: scenePhase) { _, phase in updateActive(); if phase == .active { Task { await model?.load() } } }
        .task(id: "\(coordinator.botInstallation(on: machine)?.id ?? "")|\(botID)|\(exchangeID)") {
            resourceOwner = "\(botID)|\(exchangeID)"
            guard coordinator.botServer(on: machine)?.supportsBotPeerExchanges == true, let current = try? coordinator.botContext(on: machine), let client = try? coordinator.remoteClient(for: current) else { return }
            context = current
            model = AidenBotPeerExchangeModel(botID: botID, exchangeID: exchangeID, transport: client,
                isCurrent: { resourceOwner == "\(botID)|\(exchangeID)" && visible && UIApplication.shared.applicationState == .active && coordinator.holds(current) && coordinator.botConnectionState(on: machine) == .connected && coordinator.botServer(on: machine)?.supportsBotPeerExchanges == true },
                mayWrite: { coordinator.botInstallation(on: machine)?.canWriteBots == true },
                store: .shared, scope: .init(instanceID: current.instanceId, deviceID: current.deviceId, botID: botID, exchangeID: exchangeID))
            updateActive(); await model?.load()
        }
        .onChange(of: coordinator.botServer(on: machine)?.supportsBotPeerExchanges == true) { _, supported in updateActive(); if supported, visible, scenePhase == .active { Task { await model?.load() } } }
        .onChange(of: coordinator.botConnectionState(on: machine) == .connected) { _, connected in updateActive(); if connected, visible, scenePhase == .active { Task { await model?.load() } } }
    }
    private func updateActive() { model?.setActive(visible && scenePhase == .active && coordinator.botConnectionState(on: machine) == .connected && coordinator.botServer(on: machine)?.supportsBotPeerExchanges == true) }
}

struct AidenBotPeerExchangeForm: View {
    @Bindable var model: AidenBotPeerExchangeModel
    @Environment(\.aidenPalette) private var palette
    @Environment(AidenHapticCenter.self) private var haptics: AidenHapticCenter?

    var body: some View {
        ScrollView {
            VStack(alignment: .leading, spacing: AidenSpacing.xxl) {
                if model.loading {
                    AidenGroupedCard {
                        HStack(spacing: AidenSpacing.m) {
                            ProgressView()
                            Text("Loading exchange")
                                .aidenType(.rowTitle)
                                .foregroundStyle(palette.secondary)
                        }
                        .padding(.horizontal, AidenSettingsTokens.rowHPadding)
                        .padding(.vertical, AidenSettingsTokens.rowVPadding)
                        .frame(maxWidth: .infinity, minHeight: AidenSettingsTokens.rowMinHeight, alignment: .leading)
                    }
                }
                if let message = model.message {
                    AidenGroupedCard {
                        Text(message)
                            .aidenType(.control)
                            .foregroundStyle(palette.secondary)
                            .fixedSize(horizontal: false, vertical: true)
                            .padding(.horizontal, AidenSettingsTokens.rowHPadding)
                            .padding(.vertical, AidenSpacing.m)
                            .frame(maxWidth: .infinity, alignment: .leading)
                    }
                }
                if let detail = model.detail {
                    AidenSettingsSection("\(detail.summary.title)") {
                        AidenSettingsRow(title: "From", accessory: .value("\(detail.summary.sender.name)"))
                        AidenSettingsRow(title: "To", accessory: .value("\(detail.summary.recipient.name)"))
                        AidenSettingsRow(title: "Kind", accessory: .value("\(peerTitle(detail.summary.kind.rawValue))"))
                        AidenSettingsRow(title: "Status", accessory: .value("\(peerTitle(detail.summary.state.rawValue))"))
                        AidenSettingsRow(title: "Return", accessory: .value("\(peerTitle(detail.summary.returnState.rawValue))"))
                        if let reason = detail.summary.blockedReason {
                            AidenSettingsRow(title: "Blocked", subtitle: "\(reason)")
                        }
                        if let stop = detail.summary.lastStop {
                            AidenSettingsRow(
                                title: "Stop",
                                subtitle: stop.reason.map { "\(peerTitle($0.rawValue))" },
                                accessory: .value("\(peerTitle(stop.state.rawValue))")
                            )
                        }
                    }

                    AidenSettingsSection("Request") {
                        Text(detail.request.text)
                            .aidenType(.rowTitle)
                            .foregroundStyle(palette.foreground)
                            .textSelection(.enabled)
                            .fixedSize(horizontal: false, vertical: true)
                            .padding(AidenSpacing.l)
                            .frame(maxWidth: .infinity, alignment: .leading)
                    }

                    if let result = detail.result {
                        AidenSettingsSection(
                            "Result · \(peerTitle(result.outcome.rawValue))",
                            footer: result.truncated ? "This result was truncated by the computer." : nil
                        ) {
                            Text(result.text)
                                .aidenType(.rowTitle)
                                .foregroundStyle(palette.foreground)
                                .textSelection(.enabled)
                                .fixedSize(horizontal: false, vertical: true)
                                .padding(AidenSpacing.l)
                                .frame(maxWidth: .infinity, alignment: .leading)
                        }
                    }

                    AidenSettingsSection("Evidence") {
                        AidenSettingsRow(title: "Read source evidence", accessory: .chevron) {
                            Task { await model.loadEvidence(.source) }
                        }
                        AidenSettingsRow(title: "Read result evidence", accessory: .chevron) {
                            Task { await model.loadEvidence(.result) }
                        }
                    }

                    AidenSettingsSection("Timing") {
                        AidenSettingsRow(title: "Created", accessory: .value("\(peerDate(detail.summary.createdAt))"))
                        AidenSettingsRow(title: "Updated", accessory: .value("\(peerDate(detail.summary.updatedAt))"))
                        AidenSettingsRow(title: "Expires", accessory: .value("\(peerDate(detail.summary.expiresAt))"))
                    }

                    AidenSettingsSection(
                        footer: "Stop applies only to this linked exchange. It cannot undo earlier effects and doesn’t stop unrelated Bot work."
                    ) {
                        VStack(alignment: .leading, spacing: AidenSpacing.m) {
                            if model.pending != nil {
                                Text("Stop may already be accepted. The original request is retained until the linked work acknowledges its outcome.")
                                    .aidenType(.control)
                                    .foregroundStyle(palette.secondary)
                                    .fixedSize(horizontal: false, vertical: true)
                                Button("Check same Stop") {
                                    haptics?.play(.selection)
                                    Task { await model.retry() }
                                }
                                .buttonStyle(AidenCapsuleButtonStyle(kind: .primary))
                                .disabled(!model.canWrite || model.busy)
                            } else if model.hasHostPendingStop {
                                Text("A Stop is already pending on the computer. Refresh to check its acknowledgement.")
                                    .aidenType(.control)
                                    .foregroundStyle(palette.secondary)
                                    .fixedSize(horizontal: false, vertical: true)
                            } else {
                                Button("Stop linked exchange", role: .destructive) {
                                    haptics?.play(.soft)
                                    Task { await model.stop() }
                                }
                                .buttonStyle(AidenCapsuleButtonStyle(kind: .softDanger))
                                .disabled(!model.canStop)
                            }
                        }
                        .padding(AidenSpacing.l)
                        .frame(maxWidth: .infinity, alignment: .leading)
                    }
                }

                Button("Refresh exchange") {
                    haptics?.play(.selection)
                    Task { await model.load() }
                }
                .buttonStyle(AidenCapsuleButtonStyle(kind: .soft, fullWidth: true))
                .disabled(model.loading || model.busy)
            }
            .padding(.horizontal, AidenSpacing.l)
            .padding(.vertical, AidenSpacing.m)
            .aidenReadableColumn()
        }
        .scrollContentBackground(.hidden)
        .background(AidenSettingsTokens.pageBackground(palette).ignoresSafeArea())
        .sheet(isPresented: Binding(get: { model.evidence != nil }, set: { if !$0 { model.clearEvidence() } })) {
            NavigationStack {
                if let evidence = model.evidence {
                    ScrollView {
                        VStack(alignment: .leading, spacing: AidenSpacing.l) {
                            Text(evidence.text).textSelection(.enabled)
                            if evidence.truncated {
                                Text("This evidence was truncated by the computer.")
                                    .aidenType(.footnote)
                                    .foregroundStyle(palette.secondary)
                            }
                        }
                        .padding(AidenSpacing.l)
                        .frame(maxWidth: .infinity, alignment: .leading)
                    }
                    .background(palette.canvas.ignoresSafeArea())
                    .navigationTitle(evidence.title).navigationBarTitleDisplayMode(.inline)
                    .toolbar { ToolbarItem(placement: .confirmationAction) { Button("Done") { model.clearEvidence() } } }
                }
            }
        }
    }
}
private func peerTitle(_ raw: String) -> String { raw == "fyi" ? "FYI" : raw.replacingOccurrences(of: "_", with: " ").capitalized }
private func peerDate(_ ms: Int) -> String { Date(timeIntervalSince1970: Double(ms) / 1000).formatted(date: .abbreviated, time: .shortened) }

/// Quiet metadata only; exchange content is fetched after explicit inspection.
struct AidenBotPeerTranscriptRow: View {
    let peer: AidenBotPeerEntry
    let open: () -> Void

    @Environment(\.aidenPalette) private var palette
    @Environment(\.dynamicTypeSize) private var dynamicTypeSize

    private var captionText: String {
        peer.isFinal ? "\(peer.caption) · Final update" : peer.caption
    }

    var body: some View {
        Group {
            if dynamicTypeSize.isAccessibilitySize {
                VStack(alignment: .leading, spacing: AidenSpacing.xs) {
                    captionLabel
                    openButton
                }
            } else {
                HStack(alignment: .firstTextBaseline, spacing: AidenSpacing.s) {
                    captionLabel
                    Spacer(minLength: AidenSpacing.s)
                    openButton
                }
            }
        }
        .frame(maxWidth: .infinity, alignment: .leading)
        .padding(.vertical, AidenSpacing.xs)
        .accessibilityElement(children: .contain)
    }

    private var captionLabel: some View {
        Label {
            Text(captionText)
                .fixedSize(horizontal: false, vertical: true)
        } icon: {
            Image(systemName: "bubble.left.and.bubble.right")
        }
        .aidenType(.footnote)
        .foregroundStyle(palette.secondary)
    }

    private var openButton: some View {
        Button(action: open) {
            Text("View exchange")
                .aidenType(.footnote)
                .fontWeight(.semibold)
                .foregroundStyle(palette.accent)
                .frame(minHeight: AidenSettingsTokens.minimumHitSize)
                .contentShape(.rect)
        }
        .buttonStyle(.plain)
        .padding(.vertical, -AidenSpacing.s)
        .accessibilityLabel("View exchange with \(peer.peerName)")
        .accessibilityHint(captionText)
    }
}
