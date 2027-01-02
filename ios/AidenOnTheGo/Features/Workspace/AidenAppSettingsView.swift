import SwiftUI

/// Settings: the Agent Slider on top, then the rows people open most
/// (Computers, Appearance, Providers, Memory, Voice input), the defaults
/// this iPhone sends to its computers, what this iPhone does on its own, and
/// About. Rows that open a page end in a chevron; switches change at once.
struct AidenAppSettingsView: View {
    @Environment(AidenHapticCenter.self) private var haptics
    @Environment(\.aidenPalette) private var palette
    @Environment(\.openURL) private var openURL
    @Environment(\.scenePhase) private var scenePhase
    @Bindable var coordinator: AidenRemoteCoordinator
    @Bindable var appearance: AidenAppearanceStore

    @State private var readAloudStatus: AidenReadAloudStatus?
    @State private var readAloudFailed = false
    @State private var readAloudRefresh = 0
    @State private var readAloudInstanceId: String?
    @State private var memory = AidenMemorySettingsModel()
    @State private var sliderCatalog: AidenModelCatalog?
    @State private var sliderFailed = false
    @State private var sliderInstanceId: String?
    @AppStorage(AidenWorkspaceDefaultApplication.permissionKey) private var defaultWorkspacePermissionRaw =
        AidenWorkspacePermission.ask.rawValue
    @AppStorage(AidenVoiceInputMode.defaultsKey) private var voiceInputModeRaw = AidenVoiceInputMode.onDevice.rawValue
    @AppStorage(AidenToolActivityPreference.defaultsKey) private var showToolActivity = false

    private struct ReadAloudKey: Hashable {
        let instanceId: String?
        let isActive: Bool
        let refresh: Int
    }

    private struct SliderKey: Hashable {
        let instanceId: String?
        let offered: Bool
    }

    /// The selected computer, and its connection's answer, so a switch of
    /// Default computer or a reconnect reads Memory again.
    private struct MemoryKey: Hashable {
        let defaultInstanceId: String?
        let serverInstanceId: String?
    }

    /// Revision 61 (`approvals:settings`): the Mac's approval mode and rules.
    private var offersApprovalSettings: Bool {
        coordinator.installationStore.activeInstallation?.hasNegotiatedAccess(to: .approvalsSettings) == true
            && coordinator.installationStore.activeInstallation?.hasNegotiatedAccess(to: .approvalRespond) == true
    }

    /// Revision 70 (`chat:agent-slider`): the Mac's slider stops, read-only.
    private var offersAgentSlider: Bool {
        coordinator.installationStore.activeInstallation?.hasNegotiatedAccess(to: .chatAgentSlider) == true
    }

    /// Revision 61: the Mac offers the new cards, so Show tool activity applies.
    private var offersBotUX: Bool {
        coordinator.installationStore.activeInstallation?.offersBotUX == true
    }

    private var voiceInputMode: AidenVoiceInputMode {
        AidenVoiceInputMode(rawValue: voiceInputModeRaw) ?? .onDevice
    }

    var body: some View {
        AidenLargeTitlePage("Settings") {
            if offersAgentSlider {
                AidenGroupedCard { agentSliderRow }
            }
            mainCard
            if let memoryError = memory.errorMessage {
                Text(memoryError)
                    .aidenType(.footnote)
                    .foregroundStyle(palette.dangerText)
                    .padding(.horizontal, AidenSettingsTokens.rowHPadding)
                    .padding(.top, -AidenSpacing.l)
            }
            computersSection
            readAloudSection
            iPhoneSection
            aboutCard
        }
        .task(id: SliderKey(instanceId: coordinator.server?.instanceId, offered: offersAgentSlider)) {
            await loadAgentSlider()
        }
        .task(
            id: MemoryKey(
                defaultInstanceId: coordinator.defaultInstanceId, serverInstanceId: coordinator.server?.instanceId)
        ) {
            await memory.load(computerId: coordinator.defaultInstanceId, transport: memoryTransport())
        }
        .task(
            id: ReadAloudKey(
                instanceId: coordinator.server?.instanceId,
                isActive: scenePhase == .active,
                refresh: readAloudRefresh
            )
        ) {
            await loadReadAloudStatus()
        }
    }

    // MARK: Cards

    private var agentSliderRow: some View {
        let value = AidenSettingsSummary.agentSliderValue(catalog: sliderCatalog, failed: sliderFailed)
        return NavigationLink {
            AidenAgentSliderSettingsView(coordinator: coordinator)
        } label: {
            AidenSettingsRow(
                icon: "slider.horizontal.3",
                title: "Agent Slider",
                accessory: value.text.map { .valueChevron("\($0)") } ?? .chevron
            ) {
                if value == .loading { AidenSettingsValueSkeleton() }
            }
        }
        .buttonStyle(AidenSettingsRowButtonStyle())
        .accessibilityIdentifier("aiden.settings.agentSlider")
    }

    private var mainCard: some View {
        AidenGroupedCard(footer: "\(AidenSettingsSummary.mainFooter(voiceInput: voiceInputMode))") {
            AidenNavigationRow(
                route: .machines,
                icon: "desktopcomputer",
                title: "Computers",
                value: "\(machinesValue)"
            )
            AidenNavigationRow(
                route: .appearance,
                icon: "circle.lefthalf.filled",
                title: "Appearance",
                value: "\(appearance.mode.title)"
            )
            .accessibilityIdentifier("settings.appearance")
            AidenSettingsLinkRow(icon: "server.rack", title: "Providers") {
                AidenProvidersView(coordinator: coordinator)
            }
            memoryRow
            AidenSettingsMenuRow(
                icon: "mic",
                title: "Voice input",
                selection: $voiceInputModeRaw,
                options: AidenVoiceInputMode.allCases.map(\.rawValue),
                label: { AidenSettingsSummary.voiceInputValue(AidenVoiceInputMode(rawValue: $0) ?? .onDevice) }
            )
            if voiceInputMode == .pairedMac {
                AidenSettingsLinkRow(icon: "waveform", title: "Computer speech model") {
                    AidenMacTranscriptionSettingsView(coordinator: coordinator)
                }
            }
        }
    }

    @ViewBuilder
    private var memoryRow: some View {
        if let isOn = memory.isOn {
            AidenSettingsRow(
                icon: "sdcard",
                title: "Memory",
                accessory: .toggle(
                    Binding(
                        get: { isOn },
                        set: { memory.setEnabled($0, transport: memoryTransport()) }
                    ))
            )
        } else if memory.errorMessage != nil {
            AidenSettingsRow(icon: "sdcard", title: "Memory", accessory: .value("Unavailable"))
        } else {
            AidenSettingsRow(icon: "sdcard", title: "Memory", accessory: .loadingToggle)
        }
    }

    private var computersSection: some View {
        AidenSettingsSection(
            "Your computers",
            footer: "Defaults for new work. Each workspace keeps its own options in its ••• menu."
        ) {
            if AidenNewWorkPicker.defaultMachineChoices(coordinator: coordinator).count > 1 {
                AidenDefaultMachineMenuRow(coordinator: coordinator)
            }
            AidenSettingsMenuRow(
                icon: "lock.shield",
                title: "New workspace permission",
                selection: $defaultWorkspacePermissionRaw,
                options: AidenWorkspacePermission.allCases.map(\.rawValue),
                label: { AidenWorkspacePermission(rawValue: $0)?.title ?? $0 },
                valueBelowTitle: true
            )
            if offersApprovalSettings, let client = try? coordinator.remoteClient() {
                AidenSettingsLinkRow(icon: "checkmark.shield", title: "Approvals") {
                    AidenApprovalSettingsView(model: AidenApprovalSettingsModel(transport: client))
                }
            }
        }
    }

    /// Read Aloud's state, which a tap checks again, over what it sends where.
    private var readAloudSection: some View {
        AidenGroupedCard(footer: "\(AidenSettingsSummary.readAloudFooter(ready: readAloudStatus?.ready == true))") {
            AidenSettingsRow(
                icon: "speaker.wave.2",
                title: "Read Aloud",
                accessory: .value("\(readAloudValue)"),
                action: { readAloudRefresh += 1 }
            ) {
                Image(systemName: "arrow.clockwise")
                    .aidenType(.footnote)
                    .fontWeight(.semibold)
                    .foregroundStyle(AidenSettingsTokens.chevron(palette))
                    .accessibilityHidden(true)
            }
            .accessibilityHint("Checks your computer again.")
        }
    }

    private var iPhoneSection: some View {
        AidenSettingsSection(
            "This iPhone",
            footer: offersBotUX
                ? "Tool activity shows what a Bot is doing while it works. Off, its status reads Thinking." : nil
        ) {
            AidenSettingsLinkRow(icon: "bell", title: "Notifications") {
                AidenNotificationSettingsView()
            }
            if offersBotUX {
                AidenSettingsRow(
                    icon: "list.bullet.rectangle",
                    title: "Show tool activity",
                    accessory: .toggle($showToolActivity)
                )
            }
            AidenSettingsRow(
                icon: "hand.tap",
                title: "Interaction haptics",
                accessory: .toggle(Binding(get: { haptics.isEnabled }, set: { haptics.isEnabled = $0 })),
                disabledReason: haptics.supportsHaptics ? nil : "Not available on this device."
            )
        }
    }

    private var aboutCard: some View {
        AidenGroupedCard {
            AidenSettingsRow(
                icon: "hand.raised", title: "Privacy policy", action: { openURL(AppConfig.privacyPolicyURL) }
            )
            .accessibilityAddTraits(.isLink)
            AidenSettingsRow(icon: "questionmark.circle", title: "Support", action: { openURL(AppConfig.supportURL) })
                .accessibilityAddTraits(.isLink)
            AidenSettingsRow(icon: "doc.text", title: "License", accessory: .value("MIT"))
            if let version = AidenSettingsSummary.versionValue(info: Bundle.main.infoDictionary) {
                AidenSettingsRow(icon: "info.circle", title: "Version", accessory: .value("\(version)"))
            }
        }
    }

    // MARK: Values

    /// "3 of 4 online", read from the connections, so it never writes anything.
    private var machinesValue: String {
        AidenSettingsSummary.machinesValue(
            coordinator.hosts.ordered.map {
                (isRevoked: $0.isRevoked, isConnected: $0.connectionState == .connected)
            })
    }

    private var readAloudValue: String {
        if readAloudStatus?.ready == true { return String(localized: "Ready") }
        if readAloudFailed { return String(localized: "Unavailable") }
        return String(localized: "Set up on computer")
    }

    // MARK: Loading

    private func loadAgentSlider() async {
        guard offersAgentSlider, let context = try? coordinator.requestContext() else {
            sliderCatalog = nil
            sliderFailed = offersAgentSlider
            return
        }
        // Another computer's slider starts from the skeleton; the same
        // computer keeps its value on screen while it is read again.
        let instanceId = coordinator.server?.instanceId
        if sliderInstanceId != instanceId {
            sliderCatalog = nil
            sliderInstanceId = instanceId
        }
        sliderFailed = false
        do {
            let catalog = try await coordinator.remoteClient(for: context).modelCatalog()
            guard coordinator.isCurrent(context), !Task.isCancelled else { return }
            sliderCatalog = catalog
        } catch {
            guard coordinator.isCurrent(context), !Task.isCancelled else { return }
            sliderFailed = sliderCatalog == nil
        }
    }

    /// The selected computer's client, or nil when it can't be asked.
    private func memoryTransport() -> (any AidenMemorySettingsTransport)? {
        guard let context = try? coordinator.requestContext() else { return nil }
        return try? coordinator.remoteClient(for: context)
    }

    // TODO: mobile configuration is deferred; only the desktop may enable TTS.
    private func loadReadAloudStatus() async {
        guard scenePhase == .active else { return }
        let instanceId = coordinator.server?.instanceId
        if readAloudInstanceId != instanceId {
            readAloudStatus = nil
            readAloudFailed = false
            readAloudInstanceId = instanceId
        }
        guard let context = try? coordinator.requestContext() else {
            readAloudStatus = nil
            return
        }
        do {
            let value = try await coordinator.remoteClient(for: context).readAloudStatus()
            guard coordinator.isCurrent(context), !Task.isCancelled else { return }
            readAloudStatus = value
            readAloudFailed = false
        } catch {
            guard coordinator.isCurrent(context), !Task.isCancelled else { return }
            readAloudStatus = nil
            readAloudFailed = true
        }
    }
}

/// Settings → Your computers → Default computer: where new work starts.
/// Shown only with more than one computer to choose from.
private struct AidenDefaultMachineMenuRow: View {
    let coordinator: AidenRemoteCoordinator

    var body: some View {
        let machines = AidenNewWorkPicker.defaultMachineChoices(coordinator: coordinator)
        AidenSettingsMenuRow(
            icon: "star",
            title: "Default computer",
            selection: Binding(
                get: { coordinator.defaultInstanceId ?? "" },
                set: { id in
                    if case .busy = coordinator.setDefaultMachine(id) {
                        coordinator.presentedError = String(
                            localized: "Another change is still running. Try again in a moment.")
                    }
                }
            ),
            options: machines.map(\.id),
            label: { id in machines.first { $0.id == id }?.label.name ?? String(localized: "None") }
        )
        .accessibilityHint("New work starts here. You can pick another computer each time.")
    }
}
