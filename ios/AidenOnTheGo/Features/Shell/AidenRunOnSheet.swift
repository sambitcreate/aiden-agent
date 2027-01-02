import SwiftUI

// MARK: Model

/// One computer as the Run on sheet lists it: what it is, whether it can take
/// work now, and the one line that says so.
struct AidenRunOnComputer: Identifiable, Equatable {
    /// What the phone can tell about a computer. It can't tell asleep from
    /// off, so every unreachable computer is offline.
    enum Power: Equatable {
        case online, connecting, offline, needsPairing, revoked
    }

    let id: String
    let name: String
    let power: Power
    let kind: AidenMachineKind
    let finish: AidenMachineFinish
    let isSelected: Bool
    /// "Online · 3 Bots running", "Offline · last seen 2 hr. ago", with the
    /// platform first when it isn't a Mac running the app: "Linux · Online".
    let status: String
    let tone: AidenStatusTone
    /// The computer runs the headless `aiden serve` (revision 71): the row
    /// draws the server glyph, and VoiceOver says so.
    var isServer = false

    /// Revoked or unpaired: it has to be paired again before it takes work.
    var canBeChosen: Bool { power != .revoked && power != .needsPairing }

    /// The outline glyph an `aiden serve` row draws in place of the machine's
    /// pixel art. Nil for a computer, which draws its kind in its finish.
    var serverSystemImage: String? { isServer ? "server.rack" : nil }

    var accessibilityLabel: String {
        isServer
            ? String(localized: "\(name), Aiden Server, \(status)")
            : String(localized: "\(name), \(status)")
    }
}

/// Turns the Computers page's rows into the sheet's, with how much is running
/// on each. Pure, so the sheet only lays it out.
enum AidenRunOnResolver {
    struct Activity: Equatable {
        /// Nil when the Inbox can't read the machine: no count is shown.
        var runningBots: Int?
        var runningChats = 0
    }

    static func computers(
        rows: [AidenMachineRow],
        activity: [String: Activity],
        excluding excluded: Set<String> = [],
        now: Date = Date()
    ) -> [AidenRunOnComputer] {
        rows.filter { !excluded.contains($0.id) }.map { row in
            let power = power(of: row.status)
            return AidenRunOnComputer(
                id: row.id,
                name: row.name,
                power: power,
                kind: row.kind,
                finish: row.finish,
                isSelected: row.isSelected,
                status: [
                    platformLabel(for: row.host),
                    status(
                        power: power,
                        activity: activity[row.id] ?? Activity(),
                        lastConnectedAt: row.lastConnectedAt,
                        now: now
                    ),
                ].compactMap(\.self).joined(separator: " · "),
                tone: tone(of: power),
                isServer: row.host?.kind == .server
            )
        }
    }

    /// The platform, when the computer says and it isn't the default. A Mac
    /// running the Aiden app is what most people pair, so it gets no label;
    /// the row's own art already reads as that Mac. Linux is named, and so
    /// is a Mac running `aiden serve`, which the server glyph marks (concept
    /// 12 reads "Linux · online"). A host older than revision 71 says
    /// nothing, and nothing is guessed.
    static func platformLabel(for host: AidenServerHost?) -> String? {
        guard let host else { return nil }
        switch (host.kind, host.platform) {
        case (_, .linux): return String(localized: "Linux")
        case (.server, .darwin): return String(localized: "Mac")
        case (.server, .other), (.desktop, .darwin), (.desktop, .other): return nil
        }
    }

    static func power(of status: AidenMachineStatus) -> AidenRunOnComputer.Power {
        switch status {
        case .online: .online
        case .connecting: .connecting
        case .needsPairing: .needsPairing
        case .revoked: .revoked
        case .offline: .offline
        }
    }

    static func status(
        power: AidenRunOnComputer.Power,
        activity: Activity,
        lastConnectedAt: Date?,
        now: Date
    ) -> String {
        switch power {
        case .online:
            let base = String(localized: "Online")
            guard let running = running(activity) else { return base }
            return "\(base) · \(running)"
        case .connecting:
            return String(localized: "Connecting…")
        case .offline:
            guard let lastConnectedAt else { return String(localized: "Offline") }
            let formatter = RelativeDateTimeFormatter()
            formatter.unitsStyle = .short
            let ago = formatter.localizedString(for: min(lastConnectedAt, now), relativeTo: now)
            return String(localized: "Offline · last seen \(ago)")
        case .needsPairing:
            return String(localized: "Needs pairing")
        case .revoked:
            return String(localized: "Access revoked")
        }
    }

    /// "3 Bots running", "1 chat running", "2 Bots, 1 chat running", or nil
    /// for nothing running.
    static func running(_ activity: Activity) -> String? {
        let bots = activity.runningBots ?? 0
        let chats = activity.runningChats
        switch (bots, chats) {
        case (0, 0): return nil
        case (_, 0): return bots == 1 ? String(localized: "1 Bot running") : String(localized: "\(bots) Bots running")
        case (0, _):
            return chats == 1 ? String(localized: "1 chat running") : String(localized: "\(chats) chats running")
        default:
            let botPart = bots == 1 ? String(localized: "1 Bot") : String(localized: "\(bots) Bots")
            let chatPart = chats == 1 ? String(localized: "1 chat") : String(localized: "\(chats) chats")
            return String(localized: "\(botPart), \(chatPart) running")
        }
    }

    static func tone(of power: AidenRunOnComputer.Power) -> AidenStatusTone {
        switch power {
        case .online: .success
        case .connecting, .needsPairing: .warning
        case .revoked: .danger
        case .offline: .neutral
        }
    }

    /// Computers the sheet leaves out. A Bot computer is a VM its Bot owns on
    /// a Mac, never a paired host, so a real phone has none to list (the plan
    /// drops concept 12's Bot computer row for that reason). Only the demo
    /// fleet pairs one as if it were a host; leaving it out keeps the demo's
    /// sheet the same as a real one. Empty outside the fleet.
    static func launchExclusions(arguments: [String] = ProcessInfo.processInfo.arguments) -> Set<String> {
        #if DEBUG
            guard AidenDemoScenario.requested(in: arguments) == .fleet else { return [] }
            return Set(AidenDemoFleet.computers.filter { $0.kind == .botComputer }.map(\.id))
        #else
            return []
        #endif
    }
}

// MARK: Sheet

/// The Run on sheet (concept 12): every paired computer with whether it's up
/// and what's running on it. Choosing one makes it where new chats and Bots
/// start; pairing another starts here, and the Computers page is a row away.
struct AidenRunOnSheet: View {
    let coordinator: AidenRemoteCoordinator
    let inboxStore: AidenUnifiedInboxStore
    let onClose: () -> Void
    /// Closes the sheet and pushes the Computers page.
    let onManage: () -> Void

    @Environment(\.aidenPalette) private var palette
    @Environment(\.aidenReduceMotion) private var reduceMotion
    @State private var model: AidenMachinesModel
    @State private var excluded: Set<String> = []
    /// The try to reach a chosen computer that's down. It ends with the sheet.
    @State private var reaching: Task<Void, Never>?
    /// Counts each choice, so an older choice's answer can't undo a newer one.
    @State private var choice = 0
    @State private var failure: String?
    @State private var showsPairing = false
    @State private var hapticScope = UUID()

    init(
        coordinator: AidenRemoteCoordinator,
        inboxStore: AidenUnifiedInboxStore,
        onClose: @escaping () -> Void,
        onManage: @escaping () -> Void
    ) {
        self.coordinator = coordinator
        self.inboxStore = inboxStore
        self.onClose = onClose
        self.onManage = onManage
        _model = State(initialValue: AidenMachinesModel(coordinator: coordinator, preferences: .shared))
    }

    private var computers: [AidenRunOnComputer] {
        let rows = model.rows
        let activity = Dictionary(
            uniqueKeysWithValues: rows.map { row in
                (
                    row.id,
                    AidenRunOnResolver.Activity(
                        runningBots: inboxStore.runningBotCount(on: row.id),
                        runningChats: inboxStore.runningChatCount(on: row.id)
                    )
                )
            })
        return AidenRunOnResolver.computers(rows: rows, activity: activity, excluding: excluded)
    }

    var body: some View {
        ScrollView {
            VStack(alignment: .leading, spacing: AidenSpacing.l) {
                header
                VStack(spacing: AidenSpacing.xs) {
                    if model.hasNoMachines {
                        Text("No computers paired yet.")
                            .font(.subheadline)
                            .foregroundStyle(palette.secondary)
                            .frame(maxWidth: .infinity, alignment: .leading)
                            .padding(.horizontal, AidenSpacing.m)
                    } else if model.rows.isEmpty {
                        // Appearances settle on the first frame; the rows follow.
                        AidenChatListSkeleton(
                            rowCount: max(1, model.machineIDs.count), accessibilityText: "Loading computers")
                    } else {
                        ForEach(computers) { computer in
                            AidenRunOnRow(computer: computer) { choose(computer) }
                        }
                    }
                    // The shell holds its error alert while this sheet is up
                    // (an alert would take the sheet down), so a reason the
                    // coordinator gives shows here instead.
                    if let failure = failure ?? coordinator.presentedError {
                        Text(failure)
                            .font(.footnote)
                            .foregroundStyle(palette.secondary)
                            .frame(maxWidth: .infinity, alignment: .leading)
                            .padding(.horizontal, AidenSpacing.m)
                            .transition(.opacity)
                    }
                    Divider()
                        .overlay(palette.foreground.opacity(0.08))
                        .padding(.horizontal, AidenSpacing.m)
                        .padding(.vertical, AidenSpacing.xs)
                    AidenRunOnActionRow(
                        systemImage: "qrcode",
                        title: String(localized: "Add a computer"),
                        subtitle: String(localized: "Scan the code in Aiden on your computer")
                    ) { showsPairing = true }
                    .accessibilityIdentifier("aiden.runOn.add")
                    if !model.hasNoMachines {
                        AidenRunOnActionRow(
                            systemImage: "slider.horizontal.3",
                            title: String(localized: "Manage computers"),
                            subtitle: nil,
                            action: onManage
                        )
                        .accessibilityIdentifier("aiden.runOn.manage")
                    }
                }
            }
            .padding(.horizontal, AidenSpacing.l)
            .padding(.top, AidenSpacing.xl)
            .padding(.bottom, AidenSpacing.l)
        }
        .scrollBounceBehavior(.basedOnSize)
        .background(palette.canvas.ignoresSafeArea())
        .foregroundStyle(palette.foreground)
        .presentationDetents([.medium, .large])
        .presentationDragIndicator(.visible)
        .animation(reduceMotion ? nil : .snappy(duration: 0.25), value: computers)
        .task(id: model.machineIDs) {
            excluded = AidenRunOnResolver.launchExclusions()
            model.register()
        }
        .onAppear { model.activateHaptics(scope: hapticScope) }
        .onDisappear {
            reaching?.cancel()
            reaching = nil
            // Shown here already; the shell's alert shouldn't repeat it.
            coordinator.presentedError = nil
            model.deactivateHaptics(scope: hapticScope)
        }
        .accessibilityAction(.escape, onClose)
        .sheet(isPresented: $showsPairing) {
            AidenPairingView(
                coordinator: coordinator,
                showsDesktopCheck: model.hasNoMachines,
                onClose: { showsPairing = false },
                onPaired: { showsPairing = false }
            )
        }
    }

    private var header: some View {
        VStack(alignment: .leading, spacing: AidenSpacing.xs) {
            HStack(alignment: .firstTextBaseline) {
                Text("Run on")
                    .font(.title2.bold())
                    .accessibilityAddTraits(.isHeader)
                    .frame(maxWidth: .infinity, alignment: .leading)
                Button(action: onClose) {
                    Label("Close", systemImage: "xmark")
                        .labelStyle(.iconOnly)
                        .font(.body.weight(.semibold))
                        .foregroundStyle(palette.secondary)
                        .frame(width: 36, height: 36)
                        .background(Circle().fill(palette.foreground.opacity(0.06)))
                        .frame(width: 44, height: 44)
                        .contentShape(Circle())
                }
                .buttonStyle(.plain)
            }
            Text("New chats and Bots start on the computer you choose. You can pick another each time.")
                .font(.subheadline)
                .foregroundStyle(palette.secondary)
                .fixedSize(horizontal: false, vertical: true)
        }
        .padding(.horizontal, AidenSpacing.xs)
    }

    /// Shows the choice at once. The default moves before the sheet closes, so
    /// a choice that can't be saved stays here and says why. A computer that's
    /// down stays chosen while it's tried, and the sheet says if it didn't
    /// answer; the try ends with the sheet.
    private func choose(_ computer: AidenRunOnComputer) {
        guard computer.canBeChosen, !model.isBusy else { return }
        choice += 1
        let mine = choice
        reaching?.cancel()
        reaching = nil
        failure = nil
        model.playHaptic(.selection, scope: hapticScope, key: "run-on:\(mine)")
        let outcome = coordinator.setDefaultMachine(computer.id)
        guard case .success = outcome else {
            failure = model.failureMessage(
                for: outcome,
                fallback: String(localized: "Couldn’t switch to \(computer.name). Try again in a moment.")
            )
            return
        }
        guard model.needsAnswer(computer.id) else {
            onClose()
            return
        }
        reaching = Task {
            let answered = await model.tryToReach(computer.id)
            guard !Task.isCancelled, mine == choice else { return }
            reaching = nil
            if answered {
                onClose()
            } else {
                // The connect's own error says the same thing less plainly.
                coordinator.presentedError = nil
                failure = String(
                    localized: "\(computer.name) didn’t answer. New work still starts there once it’s back.")
            }
        }
    }
}

/// One computer: its pixel art (the server glyph for `aiden serve`), the name, a soft status dot and line, and
/// a checkmark when it's the one new work starts on. The chosen row takes an
/// inset fill; no row has a border.
private struct AidenRunOnRow: View {
    let computer: AidenRunOnComputer
    let action: () -> Void

    @Environment(\.aidenPalette) private var palette
    @ScaledMetric(relativeTo: .body) private var iconWidth: CGFloat = 28

    var body: some View {
        Button(action: action) {
            HStack(spacing: AidenSpacing.m) {
                Group {
                    if let server = computer.serverSystemImage {
                        Image(systemName: server)
                            .font(.body)
                            .foregroundStyle(palette.foreground)
                    } else {
                        AidenMachineChipImage(
                            kind: computer.kind,
                            finish: computer.finish,
                            size: min(iconWidth, 44)
                        )
                    }
                }
                .frame(width: min(iconWidth, 44))
                .accessibilityHidden(true)
                VStack(alignment: .leading, spacing: 2) {
                    Text(computer.name)
                        .font(.body.weight(.semibold))
                        .foregroundStyle(computer.canBeChosen ? palette.foreground : palette.secondary)
                    HStack(alignment: .firstTextBaseline, spacing: AidenSpacing.xs) {
                        Circle()
                            .fill(Color(aidenHex: computer.tone.fillHex(palette)))
                            .frame(width: 7, height: 7)
                            .accessibilityHidden(true)
                        // Secondary text on the chosen row's fill falls short of
                        // the contrast it has on the canvas, so that line takes
                        // the foreground.
                        Text(computer.status)
                            .font(.footnote)
                            .foregroundStyle(computer.isSelected ? palette.foreground : palette.secondary)
                    }
                }
                .frame(maxWidth: .infinity, alignment: .leading)
                Image(systemName: "checkmark")
                    .font(.body.weight(.semibold))
                    .foregroundStyle(palette.foreground)
                    .opacity(computer.isSelected ? 1 : 0)
                    .accessibilityHidden(true)
            }
            .padding(.horizontal, AidenSpacing.m)
            .padding(.vertical, AidenSpacing.s)
            .frame(minHeight: 56)
            .background {
                RoundedRectangle(cornerRadius: AidenRadius.control, style: .continuous)
                    .fill(computer.isSelected ? palette.foreground.opacity(0.06) : Color.clear)
            }
            .contentShape(RoundedRectangle(cornerRadius: AidenRadius.control, style: .continuous))
        }
        .buttonStyle(AidenRunOnRowButtonStyle())
        .accessibilityElement(children: .ignore)
        .accessibilityLabel(computer.accessibilityLabel)
        .accessibilityAddTraits(computer.isSelected ? [.isButton, .isSelected] : .isButton)
        .accessibilityHint(computer.canBeChosen ? "" : String(localized: "Pair it again from Manage computers."))
        .accessibilityIdentifier("aiden.runOn.\(computer.id)")
    }
}

/// A row that does something rather than choose: Add a computer, Manage computers.
private struct AidenRunOnActionRow: View {
    let systemImage: String
    let title: String
    let subtitle: String?
    let action: () -> Void

    @Environment(\.aidenPalette) private var palette
    @ScaledMetric(relativeTo: .body) private var iconWidth: CGFloat = 28

    var body: some View {
        Button(action: action) {
            HStack(spacing: AidenSpacing.m) {
                Image(systemName: systemImage)
                    .font(.body)
                    .foregroundStyle(palette.foreground)
                    .frame(width: min(iconWidth, 44))
                    .accessibilityHidden(true)
                VStack(alignment: .leading, spacing: 2) {
                    Text(title)
                        .font(.body.weight(.semibold))
                    if let subtitle {
                        Text(subtitle)
                            .font(.footnote)
                            .foregroundStyle(palette.secondary)
                    }
                }
                .frame(maxWidth: .infinity, alignment: .leading)
            }
            .padding(.horizontal, AidenSpacing.m)
            .padding(.vertical, AidenSpacing.s)
            .frame(minHeight: 52)
            .contentShape(Rectangle())
        }
        .buttonStyle(AidenRunOnRowButtonStyle())
        .accessibilityElement(children: .combine)
        .accessibilityAddTraits(.isButton)
    }
}

/// The press fill, inset and rounded like the chosen row's.
private struct AidenRunOnRowButtonStyle: ButtonStyle {
    @Environment(\.aidenPalette) private var palette

    func makeBody(configuration: Configuration) -> some View {
        configuration.label
            .background(
                configuration.isPressed ? AidenSettingsTokens.pressedFill(palette) : Color.clear,
                in: RoundedRectangle(cornerRadius: AidenRadius.control, style: .continuous)
            )
    }
}
