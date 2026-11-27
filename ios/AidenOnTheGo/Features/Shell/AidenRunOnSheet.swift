import SwiftUI

// MARK: Model

/// One computer as the Run on sheet lists it: what it is, whether it can take
/// work now, and the one line that says so.
struct AidenRunOnComputer: Identifiable, Equatable {
    enum Kind: Equatable {
        case mac, laptop, server
        /// A Bot's own computer. Only the demo fleet names one today: the
        /// phone can't tell one from a Mac until the server says what it is.
        case botComputer
    }

    enum Power: Equatable {
        case online, connecting, offline, needsPairing, revoked
        /// Only from a hint (the demo fleet). A phone can't tell a sleeping
        /// computer from one that's offline.
        case asleep, off
    }

    let id: String
    let name: String
    let kind: Kind
    let power: Power
    let symbol: AidenMachineSymbol
    let color: AidenMachineColor
    let isSelected: Bool
    /// "Online · 3 Bots running", "Offline · last seen 2 hr. ago".
    let status: String
    let tone: AidenStatusTone

    /// Revoked or unpaired: it has to be paired again before it takes work.
    var canBeChosen: Bool { power != .revoked && power != .needsPairing }

    /// The outline symbol the row draws. A hint's kind wins over the
    /// person's chosen symbol only where the person couldn't have chosen it.
    var systemImage: String {
        switch kind {
        case .botComputer: "macwindow.on.rectangle"
        case .server where symbol == .desktop: AidenMachineSymbol.server.systemName
        case .mac, .laptop, .server: symbol.systemName
        }
    }

    var accessibilityLabel: String { String(localized: "\(name), \(status)") }
}

/// What a computer is known to be beyond what the phone sees: the demo
/// fleet's server, sleeping laptop and Bot computer. Nil everywhere else.
struct AidenRunOnHint: Equatable {
    let kind: AidenRunOnComputer.Kind
    /// Asleep or off, in place of "Offline". Ignored while the computer is
    /// reachable, so a hint never hides a computer that answers.
    let power: AidenRunOnComputer.Power?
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
        hints: [String: AidenRunOnHint] = [:],
        selection: String? = nil,
        now: Date = Date()
    ) -> [AidenRunOnComputer] {
        rows.map { row in
            let hint = hints[row.id]
            let kind = hint?.kind ?? kind(for: row.symbol)
            let power = power(of: row.status, hint: hint)
            return AidenRunOnComputer(
                id: row.id,
                name: row.name,
                kind: kind,
                power: power,
                symbol: row.symbol,
                color: row.color,
                isSelected: selection.map { $0 == row.id } ?? row.isSelected,
                status: status(
                    power: power,
                    kind: kind,
                    activity: activity[row.id] ?? Activity(),
                    lastConnectedAt: row.lastConnectedAt,
                    now: now
                ),
                tone: tone(of: power)
            )
        }
    }

    static func kind(for symbol: AidenMachineSymbol) -> AidenRunOnComputer.Kind {
        switch symbol {
        case .server: .server
        case .laptop: .laptop
        default: .mac
        }
    }

    static func power(of status: AidenMachineStatus, hint: AidenRunOnHint?) -> AidenRunOnComputer.Power {
        switch status {
        case .online: .online
        case .connecting: .connecting
        case .needsPairing: .needsPairing
        case .revoked: .revoked
        case .offline: hint?.power ?? .offline
        }
    }

    static func status(
        power: AidenRunOnComputer.Power,
        kind: AidenRunOnComputer.Kind,
        activity: Activity,
        lastConnectedAt: Date?,
        now: Date
    ) -> String {
        switch power {
        case .online:
            let base = kind == .botComputer ? String(localized: "Bot computer · online") : String(localized: "Online")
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
        case .asleep:
            return String(localized: "Asleep")
        case .off:
            return kind == .botComputer ? String(localized: "Bot computer · off") : String(localized: "Off")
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
        case (0, _): return chats == 1 ? String(localized: "1 chat running") : String(localized: "\(chats) chats running")
        default:
            let botPart = bots == 1 ? String(localized: "1 Bot") : String(localized: "\(bots) Bots")
            let chatPart = chats == 1 ? String(localized: "1 chat") : String(localized: "\(chats) chats")
            return String(localized: "\(botPart), \(chatPart) running")
        }
    }

    static func tone(of power: AidenRunOnComputer.Power) -> AidenStatusTone {
        switch power {
        case .online: .success
        case .asleep, .connecting, .needsPairing: .warning
        case .revoked: .danger
        case .offline, .off: .neutral
        }
    }

    /// The demo fleet's computers, by instance id. Empty outside a demo launch.
    static func launchHints(arguments: [String] = ProcessInfo.processInfo.arguments) -> [String: AidenRunOnHint] {
        #if DEBUG
        // Only the fleet has a server and a Bot computer; other demos reuse
        // its ids (a "build" Mac in `four`) for plain Macs.
        guard AidenDemoScenario.requested(in: arguments) == .fleet else { return [:] }
        return Dictionary(uniqueKeysWithValues: AidenDemoFleet.computers.map { computer in
            let kind: AidenRunOnComputer.Kind = switch computer.kind {
            case .mac: .mac
            case .server: .server
            case .botComputer: .botComputer
            }
            let power: AidenRunOnComputer.Power? = switch computer.power {
            case .online: nil
            case .asleep: .asleep
            case .off: .off
            }
            return (computer.id, AidenRunOnHint(kind: kind, power: power))
        })
        #else
        return [:]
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
    @State private var hints: [String: AidenRunOnHint] = [:]
    /// The row just chosen, shown chosen before the coordinator says so.
    @State private var pending: String?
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
        let activity = Dictionary(uniqueKeysWithValues: rows.map { row in
            (row.id, AidenRunOnResolver.Activity(
                runningBots: inboxStore.runningBotCount(on: row.id),
                runningChats: inboxStore.runningChatCount(on: row.id)
            ))
        })
        return AidenRunOnResolver.computers(rows: rows, activity: activity, hints: hints, selection: pending)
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
                        AidenChatListSkeleton(rowCount: max(1, model.machineIDs.count), accessibilityText: "Loading computers")
                    } else {
                        ForEach(computers) { computer in
                            AidenRunOnRow(computer: computer) { choose(computer) }
                        }
                    }
                    if let failure {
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
            hints = AidenRunOnResolver.launchHints()
            model.register()
        }
        // The coordinator caught up with the choice, or something else moved it.
        .onChange(of: coordinator.defaultInstanceId) { _, _ in pending = nil }
        .onAppear { model.activateHaptics(scope: hapticScope) }
        .onDisappear { model.deactivateHaptics(scope: hapticScope) }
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

    /// Shows the choice at once. A computer that answers closes the sheet; one
    /// that's down stays chosen while it's tried, and says if it didn't answer.
    private func choose(_ computer: AidenRunOnComputer) {
        guard computer.canBeChosen, !model.isBusy else { return }
        choice += 1
        let mine = choice
        failure = nil
        pending = computer.id
        model.playHaptic(.selection, scope: hapticScope, key: "run-on:\(mine)")
        let closesNow = computer.power == .online
        Task {
            let outcome = await model.select(computer.id)
            guard mine == choice else { return }
            pending = nil
            switch outcome {
            case .success:
                if !closesNow { onClose() }
            case .failure, .busy, .cancelled, .stale:
                failure = model.failureMessage(
                    for: outcome,
                    fallback: String(localized: "\(computer.name) didn’t answer. New work still starts there once it’s back.")
                )
            }
        }
        if closesNow { onClose() }
    }
}

/// One computer: an outline symbol, the name, a soft status dot and line, and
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
                Image(systemName: computer.systemImage)
                    .font(.body)
                    .foregroundStyle(palette.foreground)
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
                        Text(computer.status)
                            .font(.footnote)
                            .foregroundStyle(palette.secondary)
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
