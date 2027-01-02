import SwiftUI

/// The Bot's cards that sit under its transcript.
enum AidenBotFooterKind: Equatable, CaseIterable {
    case handoff, spending, needsModel, paused, interrupted

    /// Several can show at once. This is the one that decides what the dock is
    /// doing: the card that holds the Bot back the most.
    static func leading(
        needsModel: Bool = false,
        isPaused: Bool = false,
        isInterrupted: Bool = false,
        hasHandoff: Bool = false,
        hasSpendingNotice: Bool = false
    ) -> Self? {
        if needsModel { return .needsModel }
        if isPaused { return .paused }
        if isInterrupted { return .interrupted }
        if hasHandoff { return .handoff }
        return hasSpendingNotice ? .spending : nil
    }
}

/// What the dock decides from. Nothing here may change with each token: the
/// conversation's screen reads it, and the transcript sits on that screen.
struct AidenDockInput: Equatable {
    /// False once the machine is known to be down. A machine still connecting
    /// counts as online, so the composer doesn't flash away as a chat opens.
    var isOnline: Bool
    /// A Bot conversation with an outbox, so it can take messages offline.
    var isBot: Bool
    var isBusy: Bool
    var hasOpenQuestion: Bool
    var isScheduledTask: Bool = false
    var cannotRespondReason: String? = nil
    var botFooter: AidenBotFooterKind? = nil

    /// Reads the machine that owns the conversation, which may not be the
    /// selected one.
    @MainActor
    static func isOnline(_ connection: AidenHostConnection?) -> Bool {
        guard let connection else { return true }
        return !connection.isKnownOffline && connection.connectionState != .needsPairing
    }

    /// True once this phone's pairing with the machine has ended.
    @MainActor
    static func isRevoked(_ connection: AidenHostConnection?) -> Bool {
        connection?.isRevoked == true || connection?.connectionState == .needsPairing
    }
}

enum AidenDockCopy {
    static let offline = String(localized: "This computer is offline. You can read this chat until it’s back.")
    static let machineRevoked = String(localized: "This phone is no longer paired with this computer. Pair it again to send messages.")
    static let noRunInput = String(localized: "This computer can’t take messages during a run. Stop it, or wait for it to finish.")
    static let cannotMessageBot = String(localized: "This phone can read this Bot’s messages but can’t reply.")
    static let scheduledTask = String(localized: "Review the scheduled task above before Aiden saves it.")
}

/// What sits under a conversation's transcript.
enum AidenDockContent: Equatable {
    case composer(busy: Bool)
    case question                         // replaces the composer
    case scheduledTask
    case cannotRespond(String)
    case offlineReadOnly
    case botFooter(AidenBotFooterKind)    // handoff, spending, needsModel, paused, interrupted

    static func resolve(_ input: AidenDockInput) -> Self {
        // Without a model there is nothing to ask or tell.
        if input.isBot, input.botFooter == .needsModel { return .botFooter(.needsModel) }
        if let reason = input.cannotRespondReason { return .cannotRespond(reason) }
        // An offline chat can't take a message either way, so its question stays
        // in view. An offline Bot still can, and its outbox outranks a card it
        // can't answer yet.
        if input.hasOpenQuestion, input.isOnline || !input.isBot { return .question }
        if !input.isOnline, !input.isBot { return .offlineReadOnly }
        if let footer = input.botFooter { return .botFooter(footer) }
        if input.isScheduledTask { return .scheduledTask }
        return .composer(busy: input.isBusy)
    }

    /// False when something else takes the composer's place. Input state lives
    /// in the session, so it survives either way.
    var keepsComposer: Bool {
        switch self {
        case .question, .offlineReadOnly, .botFooter(.needsModel): false
        default: true
        }
    }

    /// The line that explains this state, shown above the composer or in its place.
    var notice: AidenDockNotice? {
        switch self {
        case .scheduledTask: AidenDockNotice(text: AidenDockCopy.scheduledTask, symbol: "calendar.badge.clock")
        case .cannotRespond(let reason): AidenDockNotice(text: reason, symbol: "lock.fill")
        case .offlineReadOnly: AidenDockNotice(text: AidenDockCopy.offline, symbol: "wifi.slash")
        default: nil
        }
    }

    /// What VoiceOver says on arriving here, or nil when nothing new needs the
    /// person. A run starting or ending says nothing: the status line covers it.
    func announcement(from previous: Self) -> String? {
        guard self != previous else { return nil }
        switch self {
        case .composer: return nil
        case .question: return String(localized: "Aiden needs your input")
        case .scheduledTask: return AidenDockCopy.scheduledTask
        case .cannotRespond(let reason): return reason
        case .offlineReadOnly: return AidenDockCopy.offline
        case .botFooter(.handoff): return String(localized: "A step needs you")
        case .botFooter(.spending): return String(localized: "This Bot reached its spending limit")
        case .botFooter(.needsModel): return String(localized: "This Bot needs a model")
        case .botFooter(.paused): return String(localized: "This Bot is paused")
        case .botFooter(.interrupted): return String(localized: "The reply was interrupted")
        }
    }
}

struct AidenDockNotice: Equatable {
    let text: String
    let symbol: String
}

/// Quiet 2-second grace policy before surfacing a transient reconnect banner.
/// Uses monotonic uptime (`ProcessInfo.processInfo.systemUptime`) so wall-clock
/// or NTP jumps never stretch or truncate the quiet window. Manual retries
/// ("Try Again") and terminal offline / needs-pairing states bypass the grace.
struct AidenReconnectGracePolicy: Equatable, Sendable {
    static let defaultGraceDuration: TimeInterval = 2.0

    let graceDuration: TimeInterval
    private(set) var connectingSince: TimeInterval?
    private(set) var isManualRetry = false

    init(graceDuration: TimeInterval = defaultGraceDuration) {
        self.graceDuration = max(0, graceDuration)
    }

    mutating func update(
        for state: AidenRemoteConnectionState,
        at now: TimeInterval = ProcessInfo.processInfo.systemUptime,
        manualRetry: Bool = false
    ) {
        switch state {
        case .connected:
            connectingSince = nil
            isManualRetry = false
        case .connecting:
            if connectingSince == nil {
                connectingSince = now
            }
            if manualRetry {
                isManualRetry = true
            }
        case .offline, .needsPairing:
            connectingSince = nil
            isManualRetry = false
        }
    }

    func shouldShowBanner(
        for state: AidenRemoteConnectionState,
        at now: TimeInterval = ProcessInfo.processInfo.systemUptime
    ) -> Bool {
        switch state {
        case .connected:
            return false
        case .offline, .needsPairing:
            return true
        case .connecting:
            if isManualRetry { return true }
            guard let since = connectingSince else { return false }
            return max(0, now - since) >= graceDuration
        }
    }

    /// How long remains in the quiet grace window while `.connecting`, clamped
    /// to `0...graceDuration`, or `nil` when the banner is already eligible or
    /// no timer is needed.
    func remainingGrace(
        for state: AidenRemoteConnectionState,
        at now: TimeInterval = ProcessInfo.processInfo.systemUptime
    ) -> TimeInterval? {
        guard state == .connecting, !isManualRetry else { return nil }
        guard let since = connectingSince else { return graceDuration > 0 ? graceDuration : nil }
        let elapsed = max(0, now - since)
        let remaining = min(graceDuration, graceDuration - elapsed)
        return remaining > 0 ? remaining : nil
    }
}

/// Connection/status pill displayed above the composer in `AidenChatDock`.
struct AidenDockBannerModel: Equatable, Sendable {
    enum Kind: Equatable, Sendable {
        case reconnecting
        case failed
        case signInFailed
    }

    enum Action: Equatable, Sendable {
        case retry
        case pairAgain
    }

    let kind: Kind
    let machineName: String
    let detail: String?

    init(kind: Kind, machineName: String, detail: String? = nil) {
        self.kind = kind
        self.machineName = machineName
        self.detail = Self.sanitizedDetail(detail)
    }

    /// Builds a banner from a host connection state once `gracePolicy` allows it,
    /// returning `nil` while connected or still inside the quiet reconnect grace.
    init?(
        state: AidenRemoteConnectionState,
        machineName: String,
        gracePolicy: AidenReconnectGracePolicy,
        now: TimeInterval = ProcessInfo.processInfo.systemUptime
    ) {
        guard gracePolicy.shouldShowBanner(for: state, at: now) else { return nil }
        self.machineName = machineName
        switch state {
        case .connected:
            return nil
        case .connecting:
            self.kind = .reconnecting
            self.detail = nil
        case .offline(let message):
            self.kind = .failed
            self.detail = Self.sanitizedDetail(message)
        case .needsPairing:
            self.kind = .signInFailed
            self.detail = nil
        }
    }

    var title: String {
        switch kind {
        case .reconnecting: String(localized: "Reconnecting to \(machineName)…")
        case .failed: String(localized: "Couldn’t connect to \(machineName)")
        case .signInFailed: String(localized: "Couldn’t sign in to \(machineName)")
        }
    }

    var actionTitle: String? {
        switch kind {
        case .reconnecting: nil
        case .failed: String(localized: "Try Again")
        case .signInFailed: String(localized: "Pair Again")
        }
    }

    var primaryAction: Action? {
        switch kind {
        case .reconnecting: nil
        case .failed: .retry
        case .signInFailed: .pairAgain
        }
    }

    var systemImage: String {
        switch kind {
        case .reconnecting: "arrow.triangle.2.circlepath"
        case .failed: "exclamationmark.circle.fill"
        case .signInFailed: "key.fill"
        }
    }

    /// Strips internal Apple/Cocoa/CFError prefixes and drops raw domain/HTTP
    /// strings so only calm plain-English detail appears in the dock pill.
    static func sanitizedDetail(_ raw: String?) -> String? {
        guard var candidate = raw?.trimmingCharacters(in: .whitespacesAndNewlines),
              !candidate.isEmpty
        else {
            return nil
        }

        let strippedPrefixes = [
            "The operation couldn’t be completed.",
            "The operation couldn't be completed.",
            "The operation couldn’t be completed:",
            "The operation couldn't be completed:",
        ]
        for prefix in strippedPrefixes {
            if let range = candidate.range(of: prefix, options: [.anchored, .caseInsensitive]) {
                candidate = String(candidate[range.upperBound...])
                    .trimmingCharacters(in: .whitespacesAndNewlines)
                break
            }
        }
        guard !candidate.isEmpty else { return nil }

        // Reject raw error domains, OSStatus/Cocoa/NWError codes, HTTP status lines,
        // and prefixes that duplicate the banner title.
        let lowercased = candidate.lowercased()
        let rejectedSubstrings = [
            "nserror",
            "errordomain",
            "kcferrordomain",
            "cferrordomain",
            "nsurlerrordomain",
            "nsposixerrordomain",
            "osstatus error",
            "cocoa error",
            "nwerror",
            "aidenremoteclienterror",
            "the operation couldn",
        ]
        if rejectedSubstrings.contains(where: { lowercased.contains($0) }) {
            return nil
        }
        if lowercased.hasPrefix("couldn’t")
            || lowercased.hasPrefix("couldn't")
            || lowercased.hasPrefix("the server returned http ")
            || lowercased.hasPrefix("http 4")
            || lowercased.hasPrefix("http 5") {
            return nil
        }
        return candidate
    }
}

/// Reusable high-contrast 44pt Liquid Glass (and Reduce Transparency safe)
/// status pill displayed above the composer for transient reconnects, offline
/// errors, or pairing recovery. Stacks vertically without truncation at AX sizes.
struct AidenDockBannerPill: View {
    @Environment(\.aidenPalette) private var palette
    @Environment(\.dynamicTypeSize) private var dynamicTypeSize
    let banner: AidenDockBannerModel
    var onAction: ((AidenDockBannerModel.Action) -> Void)? = nil

    private var iconTint: Color {
        switch banner.kind {
        case .reconnecting: palette.secondary
        case .failed: palette.dangerText
        case .signInFailed: palette.warningText
        }
    }

    private var isInteractive: Bool {
        banner.primaryAction != nil && onAction != nil
    }

    private var isStackedAccessibility: Bool {
        dynamicTypeSize.isAccessibilitySize
    }

    var body: some View {
        Group {
            if let action = banner.primaryAction, let onAction {
                Button {
                    onAction(action)
                } label: {
                    pillSurface
                }
                .buttonStyle(AidenPressStyle(scale: 0.98))
                .accessibilityElement(children: .combine)
                .accessibilityLabel(banner.title)
                .accessibilityValue(banner.detail ?? "")
                .accessibilityHint(banner.actionTitle ?? "")
                .accessibilityIdentifier("aiden.dock.banner")
            } else {
                pillSurface
                    .accessibilityElement(children: .contain)
                    .accessibilityIdentifier("aiden.dock.banner")
            }
        }
    }

    @ViewBuilder
    private var pillSurface: some View {
        if isStackedAccessibility {
            let shape = RoundedRectangle(cornerRadius: AidenRadius.composer, style: .continuous)
            VStack(alignment: .leading, spacing: AidenSpacing.xs) {
                HStack(alignment: .firstTextBaseline, spacing: AidenSpacing.s) {
                    leadingGlyph
                    VStack(alignment: .leading, spacing: 2) {
                        Text(banner.title)
                            .font(.subheadline.weight(.medium))
                            .foregroundStyle(palette.foreground)
                            .fixedSize(horizontal: false, vertical: true)
                        if let detail = banner.detail {
                            Text(detail)
                                .font(.caption)
                                .foregroundStyle(palette.secondary)
                                .fixedSize(horizontal: false, vertical: true)
                        }
                    }
                    .accessibilityElement(children: .combine)
                    .accessibilityLabel(banner.title)
                    .accessibilityValue(banner.detail ?? "")
                    Spacer(minLength: 0)
                }
                if let actionTitle = banner.actionTitle, isInteractive {
                    Text(actionTitle)
                        .font(.subheadline.weight(.semibold))
                        .foregroundStyle(palette.accent)
                        .fixedSize(horizontal: false, vertical: true)
                }
            }
            .padding(.horizontal, AidenSpacing.l)
            .padding(.vertical, AidenSpacing.m)
            .frame(minHeight: AidenSettingsTokens.minimumHitSize, alignment: .leading)
            .background(palette.raised, in: shape)
            .overlay(shape.stroke(palette.foreground.opacity(0.14), lineWidth: 0.5))
            .shadow(color: palette.foreground.opacity(0.08), radius: 6, y: 2)
            .contentShape(shape)
        } else {
            HStack(spacing: AidenSpacing.s) {
                leadingGlyph

                VStack(alignment: .leading, spacing: 1) {
                    Text(banner.title)
                        .font(.subheadline.weight(.medium))
                        .foregroundStyle(palette.foreground)
                        .lineLimit(1)
                    if let detail = banner.detail {
                        Text(detail)
                            .font(.caption)
                            .foregroundStyle(palette.secondary)
                            .lineLimit(1)
                    }
                }
                .accessibilityElement(children: .combine)
                .accessibilityLabel(banner.title)
                .accessibilityValue(banner.detail ?? "")

                if let actionTitle = banner.actionTitle, isInteractive {
                    Spacer(minLength: AidenSpacing.s)
                    Text(actionTitle)
                        .font(.subheadline.weight(.semibold))
                        .foregroundStyle(palette.accent)
                        .lineLimit(1)
                }
            }
            .padding(.horizontal, AidenSpacing.l)
            .padding(.vertical, AidenSpacing.s)
            .frame(minHeight: AidenSettingsTokens.minimumHitSize)
            .background(palette.raised, in: Capsule())
            .overlay(Capsule().stroke(palette.foreground.opacity(0.14), lineWidth: 0.5))
            .shadow(color: palette.foreground.opacity(0.08), radius: 6, y: 2)
            .contentShape(Capsule())
        }
    }

    @ViewBuilder
    private var leadingGlyph: some View {
        if banner.kind == .reconnecting {
            ProgressView()
                .controlSize(.small)
                .tint(palette.foreground)
                .frame(width: 18)
                .accessibilityHidden(true)
        } else {
            Image(systemName: banner.systemImage)
                .font(.subheadline)
                .foregroundStyle(iconTint)
                .frame(width: 18)
                .accessibilityHidden(true)
        }
    }
}

/// What a chat says while its machine has revoked this phone. The machine's chats
/// stay until nothing shows them, so leaving is what removes them.
struct AidenRevokedMachineNotice: Equatable {
    let machineName: String

    var text: String {
        String(localized: "Closing this chat removes \(machineName)’s chats from this phone.")
    }
}

/// Says what leaving will do, and offers it. The reason the chat can't be
/// answered is already above, in the dock.
struct AidenRevokedMachineNoticeRow: View {
    let notice: AidenRevokedMachineNotice
    let onClose: () -> Void

    @Environment(\.aidenPalette) private var palette

    var body: some View {
        HStack(spacing: 12) {
            Text(notice.text)
                .font(.footnote)
                .foregroundStyle(palette.secondary)
                .frame(maxWidth: .infinity, alignment: .leading)
            Button("Close chat", action: onClose)
                .font(.footnote.weight(.semibold))
                .frame(minHeight: 44)
        }
        .padding(.horizontal, 16)
        .accessibilityElement(children: .contain)
    }
}

struct AidenDockActions {
    var onSend: () -> Void = {}
    /// Non-nil while a run can be stopped.
    var stop: AidenDockStop? = nil
}

/// What only one kind of conversation has. Each is read by the dock's own body,
/// so what it depends on updates the dock and leaves the transcript alone.
struct AidenDockSlots {
    let above: () -> AnyView
    let footer: () -> AnyView
    let question: (AidenDockStop?) -> AnyView
    /// Nil uses the plain shared surface.
    let composer: ((AidenComposerConfig) -> AnyView)?

    init() {
        self.init(above: { EmptyView() })
    }

    init<Above: View, Footer: View, Question: View>(
        @ViewBuilder above: @escaping () -> Above = { EmptyView() },
        @ViewBuilder footer: @escaping () -> Footer = { EmptyView() },
        @ViewBuilder question: @escaping (AidenDockStop?) -> Question = { _ in EmptyView() }
    ) {
        self.above = { AnyView(above()) }
        self.footer = { AnyView(footer()) }
        self.question = { AnyView(question($0)) }
        composer = nil
    }

    init<Above: View, Footer: View, Question: View, Composer: View>(
        @ViewBuilder above: @escaping () -> Above = { EmptyView() },
        @ViewBuilder footer: @escaping () -> Footer = { EmptyView() },
        @ViewBuilder question: @escaping (AidenDockStop?) -> Question = { _ in EmptyView() },
        @ViewBuilder composer: @escaping (AidenComposerConfig) -> Composer
    ) {
        self.above = { AnyView(above()) }
        self.footer = { AnyView(footer()) }
        self.question = { AnyView(question($0)) }
        self.composer = { AnyView(composer($0)) }
    }
}

/// The one bottom dock chats and Bots share. Notices and Bot cards stack above
/// whatever holds the composer's place.
struct AidenChatDock: View {
    private let content: AidenDockContent
    private let session: AidenComposerSession
    private let config: AidenComposerConfig
    private let actions: AidenDockActions
    private let banner: AidenDockBannerModel?
    private let onBannerAction: ((AidenDockBannerModel.Action) -> Void)?
    @Environment(\.aidenReduceMotion) private var reduceMotion
    private let slots: AidenDockSlots

    init(
        content: AidenDockContent,
        session: AidenComposerSession,
        config: AidenComposerConfig,
        actions: AidenDockActions,
        slots: AidenDockSlots = AidenDockSlots(),
        banner: AidenDockBannerModel? = nil,
        onBannerAction: ((AidenDockBannerModel.Action) -> Void)? = nil
    ) {
        self.content = content
        self.session = session
        self.config = config
        self.actions = actions
        self.slots = slots
        self.banner = banner
        self.onBannerAction = onBannerAction
    }

    var body: some View {
        VStack(spacing: AidenSpacing.s) {
            if let banner {
                AidenDockBannerPill(banner: banner, onAction: onBannerAction)
                    .transition(.aidenArrive(reduceMotion: reduceMotion))
            }
            slots.above()
            slots.footer()
            if content.keepsComposer, let notice = content.notice {
                AidenDockNoticeRow(notice: notice)
            }
            // One branch for every state that shows the composer, so moving
            // between them keeps the field and its keyboard.
            if content.keepsComposer {
                composer
                    .transition(.aidenArrive(reduceMotion: reduceMotion))
            } else {
                replacement
                    .transition(.aidenArrive(reduceMotion: reduceMotion))
            }
        }
        .aidenAnimation(.change, value: content.keepsComposer)
        .aidenAnimation(.fade, value: banner)
        .padding(.horizontal, AidenSpacing.l)
        .padding(.vertical, AidenSpacing.s)
        .onChange(of: content) { previous, current in
            if let text = current.announcement(from: previous) {
                AccessibilityNotification.Announcement(text).post()
            }
        }
    }

    @ViewBuilder
    private var composer: some View {
        if let build = slots.composer {
            build(config)
        } else {
            AidenComposerSurface(
                session: session,
                config: config,
                controls: AidenComposerControls(
                    canStop: actions.stop?.isEnabled ?? false,
                    stopLabel: actions.stop?.label ?? String(localized: "Stop response")
                ),
                onSend: actions.onSend,
                onStop: actions.stop?.action
            )
        }
    }

    /// A recording keeps running with the composer away, so its stop stays here.
    @ViewBuilder
    private var replacement: some View {
        if content == .question {
            AidenDecisionDock(session: session) { slots.question(actions.stop) }
        } else {
            AidenComposerListeningBar(session: session)
            if let notice = content.notice { AidenDockNoticeRow(notice: notice) }
        }
    }
}

/// A plain line on the composer's surface, readable over the transcript passing
/// under it.
private struct AidenDockNoticeRow: View {
    @Environment(\.aidenPalette) private var palette
    let notice: AidenDockNotice

    var body: some View {
        HStack(alignment: .firstTextBaseline, spacing: AidenSpacing.s) {
            Image(systemName: notice.symbol)
                .accessibilityHidden(true)
            Text(notice.text)
                .fixedSize(horizontal: false, vertical: true)
            Spacer(minLength: 0)
        }
        .font(.footnote)
        .foregroundStyle(palette.secondary)
        .padding(.horizontal, AidenSpacing.l)
        .padding(.vertical, AidenSpacing.m)
        .frame(minHeight: 44)
        .aidenComposerGlass()
        .accessibilityElement(children: .combine)
    }
}

extension AidenChatViewModel {
    /// Every part comes from the machine that owns this chat, and none of it
    /// moves with a token.
    var dockInput: AidenDockInput {
        let connection = ownerHostConnection
        return AidenDockInput(
            isOnline: AidenDockInput.isOnline(connection),
            // A Bot chat opened here has no outbox, so offline it reads like any chat.
            isBot: false,
            isBusy: isStreaming,
            hasOpenQuestion: pendingQuestion != nil,
            isScheduledTask: pendingApproval?.kind == .scheduledTask,
            cannotRespondReason: cannotRespondReason(connection)
        )
    }

    var isOwnerRevoked: Bool { AidenDockInput.isRevoked(ownerHostConnection) }

    /// Nil unless leaving this chat is what's holding up its machine's purge.
    var revokedMachineNotice: AidenRevokedMachineNotice? {
        guard let connection = ownerHostConnection, connection.isPurgePending else { return nil }
        return AidenRevokedMachineNotice(machineName: connection.installation.name)
    }

    var ownerConnectionState: AidenRemoteConnectionState? { ownerHostConnection?.connectionState }

    var ownerWorkspace: AidenWorkspace? {
        ownerHostConnection?.workspaces.first { $0.id == chat.workspaceId }
    }

    /// The run-changes card trusts the workspace list's uncommitted count,
    /// which a run that just settled may have made stale: a tree the list saw
    /// clean can hold edits now. So the owner's list is read again when a run
    /// in a folder workspace on a Mac that shares Git ends.
    func refreshOwnerWorkspacesAfterRun() async {
        guard !isReadOnlyFixture, chat.botId == nil, ownerWorkspace?.hasFolder == true,
              ownerServer?.capabilities.contains(.gitRead) == true else { return }
        try? await ownerHostConnection?.refreshWorkspacesForPoll()
    }

    /// Safe to read from a view's body, unlike `simulatorsClient`.
    var offersSimulators: Bool {
        !isReadOnlyFixture && ownerHostConnection?.isRevoked != true
            && ownerServer?.supportsMobileSimulators == true
            && ownerInstallation?.hasNegotiatedAccess(to: .simulatorsMobile) == true
    }

    /// Nil unless the owner offers simulators to this phone. The owner's, for the
    /// same reason as `spendingTransport`.
    var simulatorsClient: AidenRemoteClient? {
        offersSimulators ? try? coordinator.remoteClient(for: owner) : nil
    }

    /// Revision 49: a Workspace chat's background jobs, once this phone holds
    /// `chat:jobs`. The owner's, for the same reason as `spendingTransport`.
    var backgroundJobsTransport: AidenBackgroundJobTransport? {
        guard !isReadOnlyFixture, !chat.isBotChat,
              ownerServer?.capabilities.contains(.chatJobs) == true else { return nil }
        return try? coordinator.remoteClient(for: owner)
    }

    /// The owner's, since this chat can stay on screen across a machine switch.
    var spendingTransport: AidenSpendingTransport? {
        guard !isReadOnlyFixture, ownerServer?.supportsSpendingLimits == true else { return nil }
        return try? coordinator.remoteClient(for: owner)
    }

    /// A read-only fixture has no machine behind it.
    private var ownerHostConnection: AidenHostConnection? {
        isReadOnlyFixture ? nil : coordinator.hosts.connection(for: owner.instanceId)
    }

    private func cannotRespondReason(_ connection: AidenHostConnection?) -> String? {
        if AidenDockInput.isRevoked(connection) { return AidenDockCopy.machineRevoked }
        // A machine that hasn't answered yet may still take run input. An open
        // question is its own way in, and an answer isn't run input.
        if pendingQuestion == nil, isStreaming, let server = connection?.server, !server.supportsChatRunInput {
            return AidenDockCopy.noRunInput
        }
        return nil
    }
}

extension AidenBotSessionModel {
    /// `connection` is the owner's: a Bot's machine may not be the selected one.
    func dockInput(connection: AidenHostConnection?, hasSpendingNotice: Bool) -> AidenDockInput {
        AidenDockInput(
            isOnline: AidenDockInput.isOnline(connection),
            isBot: true,
            isBusy: isRunning,
            hasOpenQuestion: question != nil,
            cannotRespondReason: cannotRespondReason(connection),
            botFooter: .leading(
                needsModel: needsModel,
                isPaused: isPaused,
                isInterrupted: isInterrupted,
                hasHandoff: handoff != nil,
                hasSpendingNotice: hasSpendingNotice
            )
        )
    }

    private func cannotRespondReason(_ connection: AidenHostConnection?) -> String? {
        if AidenDockInput.isRevoked(connection) { return AidenDockCopy.machineRevoked }
        if connection?.installation.canWriteBots == false { return AidenDockCopy.cannotMessageBot }
        return nil
    }
}
