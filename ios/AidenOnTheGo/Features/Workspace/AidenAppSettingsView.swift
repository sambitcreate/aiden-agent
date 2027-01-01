import SwiftUI

/// Settings: what this iPhone does on its own, what the selected computer
/// does, and About. A row's value says where it stands, so most questions end
/// here; anything that needs explaining is on the page the row opens.
struct AidenAppSettingsView: View {
    @Environment(\.aidenPalette) private var palette
    @Environment(\.scenePhase) private var scenePhase
    @Bindable var coordinator: AidenRemoteCoordinator
    @Bindable var appearance: AidenAppearanceStore

    @State private var readAloud = AidenComputerReadingModel<AidenReadAloudStatus>()
    @State private var readAloudRefresh = 0
    @State private var notifications: AidenNotificationPermissionRow?
    @State private var memory = AidenMemorySettingsModel()
    @State private var slider = AidenComputerReadingModel<AidenModelCatalog>()
    @AppStorage(AidenWorkspaceDefaultApplication.permissionKey) private var defaultWorkspacePermissionRaw = AidenWorkspacePermission.ask.rawValue
    @AppStorage(AidenVoiceInputMode.defaultsKey) private var voiceInputModeRaw = AidenVoiceInputMode.onDevice.rawValue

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

    private var voiceInputMode: AidenVoiceInputMode {
        AidenVoiceInputMode(rawValue: voiceInputModeRaw) ?? .onDevice
    }

    var body: some View {
        AidenLargeTitlePage("Settings") {
            phoneCard
            VStack(alignment: .leading, spacing: AidenSpacing.s) {
                computerSection
                if let memoryError = memory.errorMessage {
                    Text(memoryError)
                        .aidenType(.footnote)
                        .foregroundStyle(palette.dangerText)
                        .padding(.horizontal, AidenSettingsTokens.captionHPadding)
                        .transition(.opacity)
                }
            }
            .aidenAnimation(.change, value: memory.errorMessage)
            AidenGroupedCard {
                AidenSettingsLinkRow(
                    icon: "info.circle",
                    title: "About Aiden",
                    value: AidenSettingsSummary.versionValue(info: Bundle.main.infoDictionary)
                ) {
                    AidenAboutPage()
                }
            }
        }
        .task(id: scenePhase) {
            guard scenePhase == .active else { return }
            notifications = await .current()
        }
        .task(id: SliderKey(instanceId: coordinator.server?.instanceId, offered: offersAgentSlider)) {
            await loadAgentSlider()
        }
        .task(id: MemoryKey(defaultInstanceId: coordinator.defaultInstanceId, serverInstanceId: coordinator.server?.instanceId)) {
            await memory.load(computerId: coordinator.defaultInstanceId, transport: memoryTransport())
        }
        .task(id: ReadAloudKey(
            instanceId: coordinator.server?.instanceId,
            isActive: scenePhase == .active,
            refresh: readAloudRefresh
        )) {
            await loadReadAloudStatus()
        }
    }

    // MARK: This iPhone

    private var phoneCard: some View {
        AidenGroupedCard(footer: "\(AidenSettingsSummary.voiceFooter(voiceInputMode))") {
            AidenNavigationRow(
                route: .appearance,
                icon: "circle.lefthalf.filled",
                title: "Appearance",
                value: "\(appearance.mode.title)"
            )
            .accessibilityIdentifier("settings.appearance")
            AidenSettingsLinkRow(icon: "bell", title: "Notifications", value: notificationsValue) {
                AidenNotificationSettingsView()
            }
            AidenSettingsMenuRow(
                icon: "mic",
                title: "Voice input",
                selection: $voiceInputModeRaw,
                options: AidenVoiceInputMode.allCases.map(\.rawValue),
                label: { AidenSettingsSummary.voiceInputValue(AidenVoiceInputMode(rawValue: $0) ?? .onDevice) }
            )
            AidenNavigationRow(
                route: .machines,
                icon: "desktopcomputer",
                title: "Computers",
                value: "\(machinesValue)"
            )
            AidenSettingsMenuRow(
                icon: "folder",
                title: "New workspaces",
                selection: $defaultWorkspacePermissionRaw,
                options: AidenWorkspacePermission.allCases.map(\.rawValue),
                label: { AidenWorkspacePermission(rawValue: $0)?.title ?? $0 }
            )
            .accessibilityHint("The access a workspace you add starts with. Each workspace keeps its own in its menu.")
        }
    }

    private var notificationsValue: String? {
        switch notifications {
        case .on: String(localized: "On")
        case .off: String(localized: "Off")
        case nil: nil
        }
    }

    /// "3 of 4 online", read from the connections, so it never writes anything.
    private var machinesValue: String {
        AidenSettingsSummary.machinesValue(coordinator.hosts.ordered.map {
            (isRevoked: $0.isRevoked, isConnected: $0.connectionState == .connected)
        })
    }

    // MARK: The selected computer

    /// What the rows under it are about: the computer new work starts on.
    private var computerCaption: LocalizedStringKey {
        let name = AidenNewWorkPicker.defaultMachineChoices(coordinator: coordinator)
            .first { $0.id == coordinator.defaultInstanceId }?.label.name
        return name.map { "On \($0)" } ?? "On your computer"
    }

    private var computerSection: some View {
        AidenSettingsSection(
            computerCaption,
            footer: "Memory off stops recall, saving and indexing on your computer, and keeps what it already knows."
        ) {
            if offersApprovalSettings, let client = try? coordinator.remoteClient() {
                AidenSettingsLinkRow(icon: "checkmark.shield", title: "Approvals") {
                    AidenApprovalSettingsView(model: AidenApprovalSettingsModel(transport: client))
                }
            }
            AidenSettingsLinkRow(icon: "key", title: "Providers") {
                AidenProvidersView(coordinator: coordinator)
            }
            if offersAgentSlider { agentSliderRow }
            if voiceInputMode == .pairedMac {
                AidenSettingsLinkRow(icon: "waveform", title: "Computer speech model") {
                    AidenMacTranscriptionSettingsView(coordinator: coordinator)
                }
            }
            readAloudRow
            memoryRow
        }
    }

    private var agentSliderRow: some View {
        let value = AidenSettingsSummary.agentSliderValue(catalog: slider.value, failed: slider.failure != nil && !slider.isLoading)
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
        .aidenSeparatorInset(hasIcon: true)
        .accessibilityIdentifier("aiden.settings.agentSlider")
    }

    @ViewBuilder
    private var memoryRow: some View {
        if let isOn = memory.isOn {
            AidenSettingsRow(
                icon: "sdcard",
                title: "Memory",
                accessory: .toggle(Binding(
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

    /// Read aloud's state; its page says what it sends where, and asks again.
    private var readAloudRow: some View {
        let value = AidenSettingsSummary.readAloudValue(ready: readAloud.value?.ready, failed: readAloud.failure != nil)
        return NavigationLink {
            AidenReadAloudSettingsView(reading: readAloud) { readAloudRefresh += 1 }
        } label: {
            AidenSettingsRow(
                icon: "speaker.wave.2",
                title: "Read aloud",
                accessory: value.map { .valueChevron("\($0)") } ?? .chevron
            ) {
                if value == nil { AidenSettingsValueSkeleton() }
            }
        }
        .buttonStyle(AidenSettingsRowButtonStyle())
        .aidenSeparatorInset(hasIcon: true)
    }

    // MARK: Loading

    private func loadAgentSlider() async {
        guard offersAgentSlider else { return }
        await slider.load(
            from: coordinator.server?.instanceId,
            coordinator.reader { try await $0.modelCatalog() }
        )
    }

    /// The selected computer's client, or nil when it can't be asked.
    private func memoryTransport() -> (any AidenMemorySettingsTransport)? {
        guard let context = try? coordinator.requestContext() else { return nil }
        return try? coordinator.remoteClient(for: context)
    }

    // TODO: mobile configuration is deferred; only the desktop may enable TTS.
    private func loadReadAloudStatus() async {
        guard scenePhase == .active else { return }
        await readAloud.load(
            from: coordinator.server?.instanceId,
            coordinator.reader { try await $0.readAloudStatus() }
        )
    }
}

/// Settings → Read aloud: whether the computer can do it, and what it sends
/// where when it does.
private struct AidenReadAloudSettingsView: View {
    let reading: AidenComputerReadingModel<AidenReadAloudStatus>
    let checkAgain: () -> Void

    var body: some View {
        let ready = reading.value?.ready
        let failed = reading.failure != nil
        AidenLargeTitlePage("Read aloud") {
            AidenGroupedCard(footer: "\(AidenSettingsSummary.readAloudFooter(ready: ready == true && !failed))") {
                let value = AidenSettingsSummary.readAloudValue(ready: ready, failed: failed)
                AidenSettingsRow(title: "Status", accessory: value.map { .value("\($0)") } ?? .none) {
                    if value == nil { AidenSettingsValueSkeleton() }
                }
                AidenSettingsRow(title: "Check again", action: checkAgain) {
                    if reading.isLoading {
                        ProgressView()
                            .controlSize(.small)
                            .accessibilityLabel("Checking")
                    }
                }
                .disabled(reading.isLoading)
            }
        }
    }
}

/// Settings → About Aiden.
private struct AidenAboutPage: View {
    @Environment(\.openURL) private var openURL

    var body: some View {
        AidenLargeTitlePage("About Aiden") {
            AidenGroupedCard {
                if let version = AidenSettingsSummary.versionValue(info: Bundle.main.infoDictionary) {
                    AidenSettingsRow(title: "Version", accessory: .value("\(version)"))
                }
                AidenSettingsRow(title: "License", accessory: .value("MIT"))
            }
            AidenGroupedCard {
                AidenSettingsRow(title: "Privacy policy", action: { openURL(AppConfig.privacyPolicyURL) })
                    .accessibilityAddTraits(.isLink)
                AidenSettingsRow(title: "Support", action: { openURL(AppConfig.supportURL) })
                    .accessibilityAddTraits(.isLink)
            }
        }
    }
}
