import SwiftUI

// MARK: Machine page facts

extension AidenMachineStatus {
    /// The dot beside the status word. The word says the same thing, so the
    /// colour is never the only signal.
    var tone: AidenStatusTone {
        switch self {
        case .online: .success
        case .connecting: .warning
        case .offline: .neutral
        case .needsPairing, .revoked: .danger
        }
    }
}

/// One line of a computer's details card.
struct AidenMachineFact: Equatable, Identifiable {
    let title: String
    let value: String
    var id: String { title }
}

/// What a computer's page says about it, worked out from its row so the page
/// only lays it out.
enum AidenMachineDetailFacts {
    /// The line under the name: its status, and when it was last reached if it
    /// isn't online now.
    static func statusLine(for row: AidenMachineRow, now: Date = Date()) -> String {
        switch row.status {
        case .online, .connecting:
            row.status.title
        case .offline, .needsPairing, .revoked:
            "\(row.status.title) · \(AidenInstallationPresentation.lastConnection(row.lastConnectedAt, now: now))"
        }
    }

    /// Connection, workspaces and, once the Inbox has counted them, open chats.
    static func facts(for row: AidenMachineRow, openChats: Int?) -> [AidenMachineFact] {
        var facts = [
            AidenMachineFact(title: String(localized: "Connection"), value: row.transport),
            AidenMachineFact(title: String(localized: "Workspaces"), value: row.workspaceCount.formatted()),
        ]
        if let openChats {
            facts.append(AidenMachineFact(title: String(localized: "Open chats"), value: openChats.formatted()))
        }
        return facts
    }

    /// The name to save from the edit sheet: nil when it is the computer's own,
    /// so a later rename on the computer still shows here.
    static func nameOverride(saving name: String, for row: AidenMachineRow) -> String? {
        name == row.ownName ? nil : name
    }
}

// MARK: Machine page

/// One computer: its status, how it's reached, whether it shows in the Inbox,
/// and Forget, the only destructive action, at the bottom. The name, device
/// and finish change in the edit sheet behind the ••• menu.
struct AidenMachineDetailView: View {
    let instanceId: String
    let coordinator: AidenRemoteCoordinator
    let preferences: AidenMachinePreferencesStore

    @Environment(\.dismiss) private var dismiss
    @Environment(\.aidenPalette) private var palette
    @Environment(\.aidenReduceMotion) private var reduceMotion
    /// Nil where nothing put an Inbox store in the environment, such as a preview.
    @Environment(AidenUnifiedInboxStore.self) private var inboxStore: AidenUnifiedInboxStore?
    @State private var model: AidenMachinesModel
    @State private var editing = false
    @State private var showsForget = false
    @State private var failure: String?
    @State private var hapticScope = UUID()
    @State private var keepAwake: AidenKeepAwakeModel

    init(
        instanceId: String,
        coordinator: AidenRemoteCoordinator,
        preferences: AidenMachinePreferencesStore
    ) {
        self.instanceId = instanceId
        self.coordinator = coordinator
        self.preferences = preferences
        _model = State(initialValue: AidenMachinesModel(coordinator: coordinator, preferences: preferences))
        _keepAwake = State(initialValue: AidenKeepAwakeModel(snapshotCache: coordinator.readSnapshotCache))
    }

    var body: some View {
        Group {
            if let row = model.row(instanceId) {
                page(for: row)
            } else if model.isLoading(instanceId) {
                ProgressView()
                    .frame(maxWidth: .infinity, maxHeight: .infinity)
                    .background(AidenSettingsTokens.pageBackground(palette).ignoresSafeArea())
                    // Large, as the page it becomes: a bar pushed inline stays inline.
                    .navigationBarTitleDisplayMode(.large)
            } else {
                ContentUnavailableView(
                    "Computer not found",
                    systemImage: "desktopcomputer",
                    description: Text("This computer is no longer paired.")
                )
                .navigationTitle("Computer")
                .navigationBarTitleDisplayMode(.inline)
            }
        }
        .task(id: model.machineIDs) { model.register() }
        .task(id: keepAwakeKey(model.row(instanceId))) {
            // Offline keeps what was read; only a reachable computer is asked again.
            guard model.row(instanceId)?.status == .online || keepAwake.status == nil else { return }
            let deviceId = coordinator.hosts.connection(for: instanceId)?.installation.deviceId
            await keepAwake.load(computerId: instanceId, deviceId: deviceId, transport: keepAwakeTransport())
        }
        .animation(reduceMotion ? nil : .snappy(duration: 0.22), value: keepAwake.showsRow)
        .onAppear { model.activateHaptics(scope: hapticScope) }
        .onDisappear { model.deactivateHaptics(scope: hapticScope) }
    }

    private func page(for row: AidenMachineRow) -> some View {
        AidenLargeTitlePage("\(row.name)") {
            statusLine(row)

            AidenGroupedCard {
                ForEach(AidenMachineDetailFacts.facts(for: row, openChats: inboxStore?.openChatCount(on: instanceId))) {
                    fact in
                    AidenSettingsRow(title: "\(fact.title)", accessory: .value("\(fact.value)"))
                }
                if row.offersReconnectNow {
                    AidenSettingsRow(title: "Reconnect", action: { Task { await model.reconnect(instanceId) } }) {
                        if row.isReconnecting {
                            ProgressView()
                                .controlSize(.small)
                                .accessibilityLabel("Reconnecting")
                        }
                    }
                    .disabled(!row.canReconnect)
                }
            }

            AidenSettingsSection(
                footer:
                    "A hidden computer stays paired. Its chats, approvals and questions leave Chats and the Inbox; open it any time from Computers."
            ) {
                AidenSettingsRow(
                    title: "Hide from Inbox",
                    accessory: .toggle(
                        Binding(
                            get: { row.isHidden },
                            set: { model.setHidden(instanceId, $0) }
                        )))
            }

            keepAwakeSlot(row)

            // Last on the page, where a slip of the thumb won't reach it.
            Button {
                showsForget = true
            } label: {
                Text("Forget this computer")
                    .aidenType(.rowTitle)
                    .foregroundStyle(palette.dangerText)
                    .frame(maxWidth: .infinity, minHeight: AidenSettingsTokens.minimumHitSize)
                    .contentShape(Rectangle())
            }
            .buttonStyle(.plain)
            .disabled(model.isBusy)
        }
        .toolbar {
            ToolbarItem(placement: .topBarTrailing) { moreMenu(row) }
        }
        .sheet(isPresented: $editing) {
            AidenMachineEditSheet(
                name: row.name,
                ownName: row.ownName,
                look: AidenMachineLook(kind: row.kind, finish: row.finish),
                onSave: { name, look in save(name: name, look: look, for: row) },
                onCancel: { editing = false }
            )
        }
        .aidenConfirmOverlay(isPresented: showsForget, onDismiss: { showsForget = false }) {
            AidenConfirmCard(
                title: "Forget \(row.name)?",
                message: "\(model.forgetMessage(for: instanceId))",
                confirmTitle: "Forget",
                onCancel: { showsForget = false },
                onConfirm: {
                    showsForget = false
                    Task { await forget() }
                }
            )
        }
        .alert(
            "Could not complete that",
            isPresented: Binding(get: { failure != nil }, set: { if !$0 { failure = nil } })
        ) {
            Button("OK", role: .cancel) {}
        } message: {
            Text(failure ?? "")
        }
    }

    /// One dot and one word, read as one phrase.
    private func statusLine(_ row: AidenMachineRow) -> some View {
        HStack(spacing: AidenSpacing.s) {
            Circle()
                .fill(Color(aidenHex: row.status.tone.fillHex(palette)))
                .frame(width: 8, height: 8)
                .accessibilityHidden(true)
            Text(AidenMachineDetailFacts.statusLine(for: row))
                .aidenType(.footnote)
                .foregroundStyle(palette.secondary)
        }
        // Shares the large title's leading edge, as the page's content does.
        .accessibilityElement(children: .combine)
    }

    private func moreMenu(_ row: AidenMachineRow) -> some View {
        Menu {
            Button {
                editing = true
            } label: {
                Label("Edit", systemImage: "pencil")
            }
            if row.isSelected {
                Label("Default computer", systemImage: "checkmark")
            } else {
                Button {
                    Task { await switchToMachine() }
                } label: {
                    Label("Make default", systemImage: "arrow.left.arrow.right")
                }
                .disabled(model.isBusy || coordinator.connectionState == .connecting)
            }
        } label: {
            Image(systemName: "ellipsis")
                .frame(minWidth: AidenSettingsTokens.minimumHitSize, minHeight: AidenSettingsTokens.minimumHitSize)
                .contentShape(Rectangle())
        }
        .accessibilityLabel("More")
    }

    /// Keep this computer awake while Aiden works (revision 71). Shown only
    /// where the computer can keep itself awake: a host older than 71 and
    /// `aiden serve` have no switch, and the row stays out. It moves at once
    /// and goes back only if the computer refuses.
    @ViewBuilder
    private func keepAwakeSlot(_ row: AidenMachineRow) -> some View {
        if keepAwake.showsRow {
            AidenSettingsSection(footer: "\(keepAwakeFooter)") {
                AidenSettingsRow(
                    title: "Keep awake while Aiden works",
                    accessory: keepAwakeAccessory,
                    disabledReason: keepAwakeDisabledReason(row).map { "\($0)" }
                )
            }
            .transition(.opacity)
        }
    }

    private var keepAwakeAccessory: AidenSettingsAccessory {
        guard let isOn = keepAwake.isOn else { return .loadingToggle }
        return .toggle(
            Binding(
                get: { isOn },
                set: { keepAwake.setEnabled($0, transport: keepAwakeTransport()) }
            ))
    }

    private var keepAwakeFooter: String {
        var lines = [
            String(
                localized:
                    "Stops idle sleep while a chat answers or a check runs, so Bots and chats keep going. The display can still sleep, and closing a laptop's lid still puts it to sleep."
            )
        ]
        if let error = keepAwake.errorMessage {
            lines.append(error)
        } else if keepAwake.isHoldingAwake {
            lines.append(String(localized: "Holding this computer awake now."))
        }
        return lines.joined(separator: " ")
    }

    private func keepAwakeDisabledReason(_ row: AidenMachineRow) -> String? {
        if row.status != .online { return AidenKeepAwakeModel.notConnected }
        if !hasAccess(.scheduleWrite) {
            return String(
                localized: "This phone can read this setting but not change it. Pair it again to allow changes.")
        }
        return nil
    }

    private func hasAccess(_ capability: AidenRemoteCapability) -> Bool {
        coordinator.hosts.connection(for: instanceId)?.installation.hasNegotiatedAccess(to: capability) == true
    }

    /// What decides whether the computer is asked, so a reconnect or a
    /// newer host asks again.
    private func keepAwakeKey(_ row: AidenMachineRow?) -> String {
        let host = row?.host.map { "\($0.platform.rawValue)-\($0.kind.rawValue)" } ?? "none"
        return "\(instanceId)|\(row?.status == .online)|\(host)|\(hasAccess(.scheduleRead))"
    }

    /// This computer's keep-awake route, or nil where it has none: offline,
    /// older than revision 71 (no `host`), or `aiden serve`, which answers 404.
    private func keepAwakeTransport() -> (any AidenKeepAwakeTransport)? {
        guard let row = model.row(instanceId), row.status == .online,
            let host = row.host, !host.isHeadlessServer, hasAccess(.scheduleRead)
        else { return nil }
        return try? coordinator.remoteClient(for: coordinator.ownerContext(for: instanceId))
    }

    // MARK: Actions

    private func save(name: String, look: AidenMachineLook?, for row: AidenMachineRow) {
        editing = false
        model.setName(instanceId, AidenMachineDetailFacts.nameOverride(saving: name, for: row))
        if let look {
            if look.kind != row.kind { model.setKind(instanceId, look.kind) }
            if look.finish != row.finish { model.setFinish(instanceId, look.finish) }
        }
    }

    private func switchToMachine() async {
        let key = "machine-switch:\(UUID().uuidString)"
        let outcome = await model.select(instanceId)
        switch outcome {
        case .success:
            model.playHaptic(.success, scope: hapticScope, key: key)
        case .failure:
            model.playHaptic(.error, scope: hapticScope, key: key)
        case .busy, .cancelled, .stale:
            break
        }
        // A switch that could not save says why through the coordinator; the machine
        // only "did not answer" when the selection itself went through.
        failure = model.failureMessage(
            for: outcome,
            fallback: String(
                localized:
                    "The computer did not answer. It is now the default computer, and you can reconnect from here.")
        )
    }

    private func forget() async {
        let key = "machine-forget:\(UUID().uuidString)"
        let outcome = await model.forget(instanceId)
        switch outcome {
        case .success:
            model.playHaptic(.success, scope: hapticScope, key: key)
            dismiss()
        case .failure:
            model.playHaptic(.error, scope: hapticScope, key: key)
        case .busy, .cancelled, .stale:
            break
        }
        failure = model.failureMessage(
            for: outcome, fallback: String(localized: "The computer is still paired. Try again in a moment."))
    }
}
