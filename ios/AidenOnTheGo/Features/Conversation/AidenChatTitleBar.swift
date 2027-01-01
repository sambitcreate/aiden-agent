import SwiftUI

// A chat's top bar: for Workspace chats, a plain leading title over a coloured
// status word and place; for Bot chats, a glass capsule under the Bot's face.

/// The line under a chat's title: an optional coloured status word followed by
/// an optional secondary place ("Working 45m · Aiden Agent").
struct AidenChatTitleStatus: Equatable {
    enum Tone: Equatable {
        /// Where the chat lives, or what the Bot is for.
        case secondary
        /// Busy: the agent or Bot is working right now.
        case accent
        /// It can't go on without the person, or can't answer at all.
        case warning
        /// The last reply failed.
        case danger
    }

    let word: String?
    let place: String?
    let tone: Tone
    /// True while a live run is active (enables ticking elapsed time when `startedAt` is set).
    let isActive: Bool
    /// When the live run started, so a leaf view ticks elapsed time in place
    /// without invalidating the transcript.
    let startedAt: Date?

    /// The joined status string, read by VoiceOver and tests.
    var text: String {
        switch (word, place) {
        case let (word?, place?): "\(word) · \(place)"
        case let (word?, nil): word
        case let (nil, place?): place
        case (nil, nil): ""
        }
    }

    init(_ text: String, tone: Tone = .secondary, isActive: Bool = false, startedAt: Date? = nil) {
        if tone == .secondary {
            self.word = nil
            self.place = text
        } else {
            self.word = text
            self.place = nil
        }
        self.tone = tone
        self.isActive = isActive
        self.startedAt = startedAt
    }

    init(word: String?, place: String?, tone: Tone = .secondary, isActive: Bool = false, startedAt: Date? = nil) {
        self.word = word
        self.place = place
        self.tone = tone
        self.isActive = isActive
        self.startedAt = startedAt
    }

    /// A new kind of status fades into place; text changing within one kind
    /// does not.
    var kind: String { "\(tone)-\(isActive)" }

    private static func withoutEllipsis(_ text: String) -> String {
        var trimmed = text.trimmingCharacters(in: .whitespaces)
        if trimmed.hasSuffix("…") { trimmed.removeLast() }
        if trimmed.hasSuffix("...") { trimmed.removeLast(3) }
        return trimmed.trimmingCharacters(in: .whitespaces)
    }

    /// A Workspace chat: a calm status word while working, waiting, or failed,
    /// followed by where the chat lives (workspace, and machine when several
    /// are paired or else branch).
    static func workspace(
        isStreaming: Bool,
        streamState: AidenStreamState?,
        hasPendingQuestion: Bool = false,
        lastOutcomeFailed: Bool = false,
        liveStart: Date? = nil,
        runningToolName: String? = nil,
        hasLiveText: Bool = false,
        workspaceName: String?,
        branch: String? = nil,
        machine: String? = nil
    ) -> AidenChatTitleStatus? {
        _ = runningToolName
        _ = hasLiveText
        let parts = [workspaceName, nonEmpty(machine) ?? branch].compactMap(nonEmpty)
        let place = parts.isEmpty ? nil : parts.joined(separator: " · ")

        if hasPendingQuestion {
            return AidenChatTitleStatus(word: String(localized: "Has a question"), place: place, tone: .warning)
        }
        if streamState == .waitingForApproval {
            return AidenChatTitleStatus(word: String(localized: "Needs approval"), place: place, tone: .warning)
        }
        if isStreaming {
            return AidenChatTitleStatus(
                word: String(localized: "Working"),
                place: place,
                tone: .accent,
                isActive: true,
                startedAt: liveStart
            )
        }
        if lastOutcomeFailed {
            return AidenChatTitleStatus(word: String(localized: "Failed"), place: place, tone: .danger)
        }
        guard let place else { return nil }
        return AidenChatTitleStatus(word: nil, place: place, tone: .secondary)
    }

    private static func nonEmpty(_ text: String?) -> String? {
        guard let trimmed = text?.trimmingCharacters(in: .whitespacesAndNewlines), !trimmed.isEmpty else {
            return nil
        }
        return trimmed
    }

    /// A Bot chat: what it is doing while it works, why it can't answer when it
    /// can't, and otherwise what it is for, after the machine when several are
    /// paired.
    static func bot(
        state: AidenBotSessionStateKind?,
        statusWord: String?,
        waitsForYou: Bool,
        purpose: String?,
        machine: String? = nil
    ) -> AidenChatTitleStatus {
        if waitsForYou { return AidenChatTitleStatus("Waiting for you", tone: .warning) }
        switch state {
        case .running:
            // While the reply's words stream the status line hides; up here it says Writing.
            return AidenChatTitleStatus(withoutEllipsis(statusWord ?? "Writing"), tone: .accent, isActive: true)
        case .paused:
            return AidenChatTitleStatus("Paused", tone: .warning)
        case .unavailable:
            return AidenChatTitleStatus("Unavailable", tone: .warning)
        case .needsModel:
            return AidenChatTitleStatus("Needs a model", tone: .warning)
        case .interrupted:
            return AidenChatTitleStatus("Interrupted", tone: .warning)
        case .idle, nil:
            if let statusWord {
                // A message just sent: "Getting ready" before the Mac's state catches up.
                return AidenChatTitleStatus(withoutEllipsis(statusWord), tone: .accent, isActive: true)
            }
            let about = nonEmpty(purpose) ?? "Bot"
            guard let machine = nonEmpty(machine) else { return AidenChatTitleStatus(about) }
            return AidenChatTitleStatus("\(machine) · \(about)")
        }
    }
}

/// The title and its status line. Workspace chats use `.plain` (leading aligned
/// in the bar with no glass pill); Bot chats keep `.capsule` under their 52pt
/// face. Tapping opens the chat's actions or the Bot's profile.
struct AidenChatTitleCapsule: View {
    enum Style: Equatable {
        case plain
        case capsule
    }

    @Environment(\.aidenPalette) private var palette
    @Environment(\.accessibilityReduceTransparency) private var reduceTransparency
    @Environment(\.dynamicTypeSize) private var dynamicTypeSize

    let title: String
    let status: AidenChatTitleStatus?
    var style: Style = .capsule
    let accessibilityHint: LocalizedStringKey
    /// The state the Bot's header avatar is showing. Its face is hidden from
    /// VoiceOver, so a finished or failed turn is spoken here instead.
    var settledAvatar: AidenBotAvatarState? = nil
    let action: () -> Void

    /// What VoiceOver reads after the title: a Done or Something went wrong
    /// the avatar is playing, else the status line.
    static func accessibilityValue(status: AidenChatTitleStatus?, settledAvatar: AidenBotAvatarState?) -> String {
        if let settledAvatar, settledAvatar.isOutcome, let spoken = settledAvatar.accessibilityValue {
            return spoken
        }
        return status?.text ?? ""
    }

    var body: some View {
        Button(action: action) {
            labelContent
        }
        .buttonStyle(AidenPressStyle(scale: style == .plain ? 1 : 0.98))
        .accessibilityShowsLargeContentViewer {
            VStack(spacing: 2) {
                Text(title)
                if let status, !status.text.isEmpty {
                    Text(status.text)
                }
            }
        }
        .accessibilityElement(children: .ignore)
        .accessibilityLabel(title)
        .accessibilityValue(Self.accessibilityValue(status: status, settledAvatar: settledAvatar))
        .accessibilityHint(accessibilityHint)
        .accessibilityAddTraits(.isButton)
        .accessibilityIdentifier("chat-title-capsule")
    }

    @ViewBuilder
    private var labelContent: some View {
        let stack = VStack(alignment: style == .plain ? .leading : .center, spacing: 0) {
            Text(title)
                .aidenType(.rowTitle)
                .fontWeight(.semibold)
                .foregroundStyle(palette.foreground)
                .lineLimit(dynamicTypeSize.isAccessibilitySize ? nil : 2)
                .multilineTextAlignment(style == .plain ? .leading : .center)
                .fixedSize(horizontal: false, vertical: true)
            if let status {
                AidenChatTitleStatusLine(
                    status: status,
                    isOnGlass: style == .capsule,
                    allowsWrapping: true
                )
                    .id(status.kind)
                    .transition(.opacity)
            }
        }
        .aidenAnimation(.fade, value: status?.kind)

        switch style {
        case .plain:
            stack
                .frame(maxWidth: .infinity, minHeight: AidenSettingsTokens.minimumHitSize, alignment: .leading)
                .contentShape(Rectangle())
        case .capsule:
            let verticalPadding: CGFloat = dynamicTypeSize.isAccessibilitySize ? AidenSpacing.s : 4
            stack
                .padding(.horizontal, 14)
                .padding(.vertical, verticalPadding)
                .frame(minWidth: 120, minHeight: AidenSettingsTokens.minimumHitSize)
                .background {
                    if reduceTransparency {
                        Capsule().fill(palette.raised)
                    }
                }
                .modifier(AidenChatTitleGlass(enabled: !reduceTransparency))
                .contentShape(Capsule())
        }
    }
}

/// Renders the coloured status word (with an optional leaf-view elapsed timer)
/// followed by the quieter place text.
private struct AidenChatTitleStatusLine: View {
    @Environment(\.aidenPalette) private var palette
    let status: AidenChatTitleStatus
    var isOnGlass = false
    var allowsWrapping = false

    private var secondaryColor: Color {
        // On Liquid Glass the quieter secondary ink can dip under 4.5:1 in dark mode.
        isOnGlass ? palette.foreground : palette.secondary
    }

    var body: some View {
        Group {
            if let word = status.word {
                if status.isActive, let startedAt = status.startedAt {
                    HStack(spacing: 0) {
                        AidenTitleWorkingWord(word: word, startedAt: startedAt, color: color(for: status.tone))
                        if let place = status.place {
                            Text(verbatim: " · \(place)")
                                .foregroundStyle(secondaryColor)
                                .lineLimit(allowsWrapping ? nil : 1)
                                .fixedSize(horizontal: false, vertical: allowsWrapping)
                        }
                    }
                } else {
                    inlineStatusText(word: word, place: status.place)
                        .lineLimit(allowsWrapping ? nil : 1)
                        .multilineTextAlignment(isOnGlass ? .center : .leading)
                        .fixedSize(horizontal: false, vertical: allowsWrapping)
                }
            } else if let place = status.place {
                Text(verbatim: place)
                    .foregroundStyle(secondaryColor)
                    .lineLimit(allowsWrapping ? nil : 1)
                    .multilineTextAlignment(isOnGlass ? .center : .leading)
                    .fixedSize(horizontal: false, vertical: allowsWrapping)
            }
        }
        .aidenType(.footnote)
    }

    /// Combines the coloured status word and place into a single flowing `Text`
    /// so wrapping at accessibility sizes or on long branch names stays inline
    /// rather than splitting into two side-by-side columns.
    private func inlineStatusText(word: String, place: String?) -> Text {
        let wordText = Text(verbatim: word).foregroundStyle(color(for: status.tone))
        guard let place else { return wordText }
        return Text("\(wordText)\(Text(verbatim: " · \(place)").foregroundStyle(secondaryColor))")
    }

    private func color(for tone: AidenChatTitleStatus.Tone) -> Color {
        switch tone {
        case .secondary: secondaryColor
        case .accent: palette.activityText
        case .warning: palette.warningText
        case .danger: palette.dangerText
        }
    }
}

/// Leaf view that ticks the working elapsed duration in place without
/// invalidating the parent bar or transcript. Pauses when the tab is hidden.
private struct AidenTitleWorkingWord: View {
    @Environment(\.aidenTabPresence) private var tabPresence
    let word: String
    let startedAt: Date
    let color: Color

    var body: some View {
        if tabPresence.isShowing {
            TimelineView(.periodic(from: startedAt, by: 1)) { context in
                label(at: context.date)
            }
        } else {
            label(at: Date())
        }
    }

    private func label(at date: Date) -> some View {
        let elapsed = max(0, date.timeIntervalSince(startedAt))
        let formatted = elapsed >= 1 ? "\(word) \(AidenTurnElapsed.format(elapsed))" : word
        return Text(verbatim: formatted)
            .monospacedDigit()
            .foregroundStyle(color)
            .lineLimit(1)
            .fixedSize(horizontal: true, vertical: false)
            .aidenValueTransition()
    }
}

private struct AidenChatTitleGlass: ViewModifier {
    let enabled: Bool

    @ViewBuilder
    func body(content: Content) -> some View {
        if enabled {
            content.glassEffect(.regular.interactive(), in: Capsule())
        } else {
            content
        }
    }
}

/// A Bot's face in the middle of the bar, over its name capsule (which sits just
/// under the bar).
/// It opens what the capsule opens, so VoiceOver hears the capsule alone.
struct AidenChatHeaderAvatar<Avatar: View>: View {
    static var size: CGFloat { 52 }

    let action: () -> Void
    @ViewBuilder let avatar: Avatar

    var body: some View {
        Button(action: action) {
            avatar
                .frame(width: Self.size, height: Self.size)
                .contentShape(Circle())
        }
        .buttonStyle(.plain)
        // Bar items are 44pt high: the face reaches a little past the bar's
        // edges, toward the capsule, and is tappable inside the bar.
        .frame(width: Self.size, height: 44)
        .accessibilityHidden(true)
    }
}

/// The name capsule under a Bot's avatar, centred just below the bar.
struct AidenChatStackedTitle: View {
    let capsule: AidenChatTitleCapsule

    var body: some View {
        capsule
            .frame(maxWidth: .infinity)
            .padding(.horizontal, AidenSpacing.l)
            // Tucked up against the face, which reaches past the bar's edge.
            .padding(.top, -10)
            .padding(.bottom, 6)
    }
}
