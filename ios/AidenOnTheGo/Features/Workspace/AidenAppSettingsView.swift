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
    @State private var memorySettings: AidenMemorySettings?
    @State private var memoryError: String?
    /// The switch's new value while the computer saves it; the row shows it at once.
    @State private var memoryWrite: MemoryWrite?
    @State private var sliderCatalog: AidenModelCatalog?
    @State private var sliderFailed = false
    @AppStorage(AidenWorkspaceDefaultApplication.permissionKey) private var defaultWorkspacePermissionRaw = AidenWorkspacePermission.ask.rawValue
    @AppStorage(AidenVoiceInputMode.defaultsKey) private var voiceInputModeRaw = AidenVoiceInputMode.onDevice.rawValue
    @AppStorage(AidenToolActivityPreference.defaultsKey) private var showToolActivity = false

    private struct MemoryWrite: Equatable {
        let id = UUID()
        let enabled: Bool
        let previous: AidenMemorySettings
    }

    private struct ReadAloudKey: Hashable {
        let instanceId: String?
        let isActive: Bool
        let refresh: Int
    }

    private struct SliderKey: Hashable {
        let instanceId: String?
        let offered: Bool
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
            if let memoryError {
                Text(memoryError)
                    .aidenType(.footnote)
                    .foregroundStyle(palette.dangerText)
                    .padding(.horizontal, AidenSettingsTokens.rowHPadding)
                    .padding(.top, -AidenSpacing.l)
            }
            computersSection
            iPhoneSection
            aboutCard
        }
        .task(id: SliderKey(instanceId: coordinator.server?.instanceId, offered: offersAgentSlider)) {
            await loadAgentSlider()
        }
        .task { await loadMemorySettings() }
        .task(id: memoryWrite?.id) { await saveMemory() }
        .task(id: ReadAloudKey(
            instanceId: coordinator.server?.instanceId,
            isActive: scenePhase == .active,
            refresh: readAloudRefresh
        )) {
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
                icon: "slider.horizontal.below.rectangle",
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
        AidenGroupedCard {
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
            .accessibilityHint(voiceInputMode == .pairedMac
                ? "Audio goes to your paired computer over Aiden's encrypted connection and isn't kept."
                : "Apple's on-device speech recognition. Audio stays on this iPhone.")
            if voiceInputMode == .pairedMac {
                AidenSettingsLinkRow(icon: "waveform", title: "Computer speech model") {
                    AidenMacTranscriptionSettingsView(coordinator: coordinator)
                }
            }
        }
    }

    @ViewBuilder
    private var memoryRow: some View {
        let hint = Text("Memory on your paired computer. Off stops recall, saving and indexing, and keeps the facts it already has.")
        if let settings = memorySettings {
            AidenSettingsRow(
                icon: "sdcard",
                title: "Memory",
                accessory: .toggle(Binding(
                    get: { memoryWrite?.enabled ?? settings.enabled },
                    set: { enabled in
                        guard memoryWrite == nil else { return }
                        memoryWrite = MemoryWrite(enabled: enabled, previous: settings)
                    }
                ))
            )
            .accessibilityHint(hint)
        } else if memoryError != nil {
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
            AidenSettingsRow(
                icon: "speaker.wave.2",
                title: "Read Aloud",
                accessory: .value("\(readAloudValue)"),
                action: { readAloudRefresh += 1 }
            )
            .accessibilityHint(Text(AidenReadAloudStatus.setupGuidance))
        }
    }

    private var iPhoneSection: some View {
        AidenSettingsSection("This iPhone") {
            AidenSettingsLinkRow(icon: "bell", title: "Notifications") {
                AidenNotificationSettingsView()
            }
            if offersBotUX {
                AidenSettingsRow(
                    icon: "list.bullet.rectangle",
                    title: "Show tool activity",
                    accessory: .toggle($showToolActivity)
                )
                .accessibilityHint("Shows what a Bot is doing while it works. Off, its status reads Thinking.")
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
            AidenSettingsRow(icon: "hand.raised", title: "Privacy policy", action: { openURL(AppConfig.privacyPolicyURL) })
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
        AidenSettingsSummary.machinesValue(coordinator.hosts.ordered.map {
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
        // Another computer's slider starts from the skeleton.
        sliderCatalog = nil
        sliderFailed = false
        do {
            let catalog = try await coordinator.remoteClient(for: context).modelCatalog()
            guard coordinator.isCurrent(context), !Task.isCancelled else { return }
            sliderCatalog = catalog
        } catch {
            guard coordinator.isCurrent(context), !Task.isCancelled else { return }
            sliderFailed = true
        }
    }

    private func loadMemorySettings() async {
        guard let context = try? coordinator.requestContext() else {
            memoryError = String(localized: "Connect to your paired computer to change memory.")
            return
        }
        do {
            let settings = try await coordinator.remoteClient(for: context).memorySettings()
            guard coordinator.isCurrent(context), !Task.isCancelled else { return }
            memorySettings = settings
            memoryError = nil
        } catch {
            guard coordinator.isCurrent(context), !Task.isCancelled else { return }
            memoryError = error.localizedDescription
        }
    }

    /// Saves the switch the row already shows; a refusal puts it back.
    private func saveMemory() async {
        guard let write = memoryWrite else { return }
        defer { if memoryWrite?.id == write.id { memoryWrite = nil } }
        guard let context = try? coordinator.requestContext() else {
            memoryError = String(localized: "Connect to your paired computer to change memory.")
            return
        }
        do {
            let saved = try await coordinator.remoteClient(for: context)
                .updateMemorySettings(revision: write.previous.revision, enabled: write.enabled)
            guard coordinator.isCurrent(context) else { return }
            memorySettings = saved
            memoryError = nil
        } catch {
            guard coordinator.isCurrent(context) else { return }
            memorySettings = write.previous
            memoryError = error.localizedDescription
        }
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
        guard let context = try? coordinator.requestContext() else { readAloudStatus = nil; return }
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
                        coordinator.presentedError = String(localized: "Another change is still running. Try again in a moment.")
                    }
                }
            ),
            options: machines.map(\.id),
            label: { id in machines.first { $0.id == id }?.label.name ?? String(localized: "None") }
        )
        .accessibilityHint("New work starts here. You can pick another computer each time.")
    }
}

/// A menu picker shows its value on one line, which the system cuts in the
/// middle at the accessibility sizes ("Ask…ctions"). There it becomes a row
/// that pushes the list of choices, and the value wraps like any other text.
private struct AidenPickerThatWrapsWhenLarge: ViewModifier {
    @Environment(\.dynamicTypeSize) private var dynamicTypeSize

    func body(content: Content) -> some View {
        if dynamicTypeSize.isAccessibilitySize {
            content.pickerStyle(.navigationLink)
        } else {
            content.pickerStyle(.menu)
        }
    }
}

extension View {
    func aidenPickerThatWrapsWhenLarge() -> some View {
        modifier(AidenPickerThatWrapsWhenLarge())
    }
}
