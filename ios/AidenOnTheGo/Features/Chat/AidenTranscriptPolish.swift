import os
import SwiftUI
import UIKit
import UIKit.UIGestureRecognizerSubclass

/// Elapsed-time presentation for assistant turns. Durations come from the
/// Mac-owned generation timeline already carried by the Remote protocol, so a
/// settled "Worked for" row never guesses from phone-local clocks.
enum AidenTurnElapsed {
    /// Seconds a completed assistant turn took, or nil when the turn has no
    /// trustworthy completed timeline (running, failed, cancelled, legacy).
    static func completedSeconds(for message: AidenChatMessage) -> TimeInterval? {
        guard message.role == .assistant,
              let timeline = message.timeline,
              timeline.status == .completed,
              let finishedAt = timeline.finishedAt,
              finishedAt >= timeline.startedAt else { return nil }
        return (finishedAt - timeline.startedAt) / 1_000
    }

    static func workedForLabel(for message: AidenChatMessage) -> String? {
        completedSeconds(for: message).map { "Worked for \(format($0))" }
    }

    /// Start of the running turn: the live timeline's start when one has
    /// arrived, otherwise the newest user message that opened the turn.
    static func liveStart(
        timeline: AidenGenerationTimeline?,
        messages: [AidenChatMessage]
    ) -> Date? {
        if let timeline {
            return Date(timeIntervalSince1970: timeline.startedAt / 1_000)
        }
        return messages.last(where: { $0.role == .user })?.createdAt
    }

    static func workingLabel(since start: Date, now: Date) -> String {
        "Working for \(format(now.timeIntervalSince(start)))"
    }

    /// True only while the owning tab is visible and the scene is active, so
    /// hidden tabs or backgrounded scenes render a static snapshot with zero
    /// periodic timer wakes.
    static func shouldTickLiveTimer(isTabShowing: Bool, scenePhase: ScenePhase) -> Bool {
        isTabShowing && scenePhase == .active
    }

    /// Compact `42s`, `1m 5s`, `2m`, `1h 3m` duration. Negative clock skew
    /// between the Mac and the phone clamps to zero.
    static func format(_ seconds: TimeInterval) -> String {
        let total = seconds.isFinite ? max(0, Int(seconds.rounded(.down))) : 0
        if total < 60 { return "\(total)s" }
        let hours = total / 3_600
        let minutes = (total % 3_600) / 60
        let remainder = total % 60
        if hours > 0 { return minutes == 0 ? "\(hours)h" : "\(hours)h \(minutes)m" }
        return remainder == 0 ? "\(minutes)m" : "\(minutes)m \(remainder)s"
    }
}

/// Per-message timestamp text: time only today, "Yesterday" plus time, then
/// month/day (and year when it differs) plus time.
enum AidenMessageTimestamp {
    private static let formatterCache = OSAllocatedUnfairLock<[String: DateFormatter]>(initialState: [:])
    private static let relativeDayWordCache = OSAllocatedUnfairLock<[String: String]>(initialState: [:])

    static func label(
        for date: Date,
        now: Date = .now,
        calendar: Calendar = .current,
        locale: Locale = .current
    ) -> String {
        let time = formatted(date, template: "jmm", calendar: calendar, locale: locale)
        if calendar.isDate(date, inSameDayAs: now) { return time }
        if let yesterday = calendar.date(byAdding: .day, value: -1, to: now),
           calendar.isDate(date, inSameDayAs: yesterday) {
            return "Yesterday \(time)"
        }
        let sameYear = calendar.component(.year, from: date) == calendar.component(.year, from: now)
        return formatted(
            date,
            template: sameYear ? "MMMdjmm" : "yMMMdjmm",
            calendar: calendar,
            locale: locale
        )
    }

    static func accessibilityLabel(for date: Date, calendar: Calendar = .current, locale: Locale = .current) -> String {
        let key = "a11y|\(calendar.identifier)|\(calendar.timeZone.identifier)|\(locale.identifier)"
        return "Sent " + formatterCache.withLock { cache in
            let formatter = cache[key] ?? {
                let created = DateFormatter()
                created.calendar = calendar
                created.timeZone = calendar.timeZone
                created.locale = locale
                created.dateStyle = .long
                created.timeStyle = .short
                if cache.count >= 32 { cache.removeAll() }
                cache[key] = created
                return created
            }()
            return formatter.string(from: date)
        }
    }

    private static func formatted(_ date: Date, template: String, calendar: Calendar, locale: Locale) -> String {
        let key = "\(template)|\(calendar.identifier)|\(calendar.timeZone.identifier)|\(locale.identifier)"
        return formatterCache.withLock { cache in
            let formatter = cache[key] ?? {
                let created = DateFormatter()
                created.calendar = calendar
                created.timeZone = calendar.timeZone
                created.locale = locale
                created.setLocalizedDateFormatFromTemplate(template)
                if cache.count >= 32 { cache.removeAll() }
                cache[key] = created
                return created
            }()
            return formatter.string(from: date)
        }
    }
}

/// Builds the composer draft for "Ask About This": the selection becomes a
/// Markdown blockquote appended after any existing draft, leaving the caret on
/// a fresh line for the question.
enum AidenSelectionQuote {
    static let maximumQuotedCharacters = 2_000

    static func draft(quoting selection: String, into draft: String) -> String? {
        let trimmed = selection.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !trimmed.isEmpty else { return nil }
        let bounded = trimmed.count > maximumQuotedCharacters
            ? String(trimmed.prefix(maximumQuotedCharacters)) + "…"
            : trimmed
        let quote = bounded
            .split(separator: "\n", omittingEmptySubsequences: false)
            .map { line -> String in
                let text = line.trimmingCharacters(in: CharacterSet(charactersIn: "\r"))
                return text.isEmpty ? ">" : "> \(text)"
            }
            .joined(separator: "\n")
        var existing = draft
        while let last = existing.last, last.isWhitespace || last.isNewline { existing.removeLast() }
        return (existing.isEmpty ? "" : existing + "\n\n") + quote + "\n\n"
    }

    /// Plain text a person selects from: assistant Markdown is flattened so
    /// quoted selections carry prose rather than syntax.
    static func selectableText(for message: AidenChatMessage, visibleText: String) -> String {
        message.role == .assistant ? AidenMarkdownDocument.plainText(from: visibleText) : visibleText
    }
}

struct AidenSelectTextRequest: Identifiable {
    let id = UUID()
    let text: String
}

/// Which settled message shows its footer. Footers are hidden until a message
/// is tapped; a second tap on it, or a tap anywhere else in the transcript,
/// hides it again, and only one shows at a time. A message being read aloud
/// keeps its footer, so Stop stays in reach.
///
/// The transcript's own tap (`AidenTranscriptTap`, for the keyboard) also sees a
/// tap on a message, in either order. It asks after a short beat and does
/// nothing if a message, or a footer button, took the same tap.
///
/// A tap on the footer's own Copy or Read Aloud never toggles it. The message
/// tap sits on the message body, not the footer, but should a footer touch
/// reach it too, the two land within `sameTouch` of each other, in either
/// order, and the footer's wins.
struct AidenMessageFooterReveal: Equatable {
    /// How close a transcript tap and a message tap are to count as one.
    static let sameTap: TimeInterval = 0.35
    /// How close two recognisers' calls are to come from one touch. UIKit ends
    /// every recogniser a touch reaches in the same pass, so this is tight.
    static let sameTouch: TimeInterval = 0.1

    private(set) var shownID: String?
    /// When a message or footer last took a touch whose transcript tap hasn't
    /// come yet. That one transcript tap uses it up, so the next touch, however
    /// soon, is its own.
    private var touchClaimedAt: Date?
    private var footerTouchedAt = Date.distantPast
    private var lastMessageTapAt = Date.distantPast
    private var shownBeforeLastMessageTap: String?

    func shows(_ messageID: String, readingAloud: Bool = false) -> Bool {
        readingAloud || shownID == messageID
    }

    /// A tap on a message: shows its footer, or hides it if it already shows.
    mutating func tapMessage(_ messageID: String, at now: Date = .now) {
        touchClaimedAt = now
        // The footer's own button took this touch.
        guard abs(now.timeIntervalSince(footerTouchedAt)) > Self.sameTouch else { return }
        shownBeforeLastMessageTap = shownID
        lastMessageTapAt = now
        shownID = shownID == messageID ? nil : messageID
    }

    /// A tap on a shown footer, its own buttons included, which leaves it as it was.
    mutating func touchFooter(at now: Date = .now) {
        footerTouchedAt = now
        touchClaimedAt = now
        // A message tap from this same touch came first: undo it.
        if abs(now.timeIntervalSince(lastMessageTapAt)) <= Self.sameTouch {
            shownID = shownBeforeLastMessageTap
            lastMessageTapAt = .distantPast
        }
    }

    /// A tap anywhere in the transcript. Hides the footer unless a message or
    /// footer took the same tap. Only that touch's own transcript tap is let
    /// off: a second touch right after, on empty transcript, still hides it.
    mutating func tapTranscript(at now: Date = .now) {
        let claimed = touchClaimedAt
        touchClaimedAt = nil
        if let claimed, abs(now.timeIntervalSince(claimed)) <= Self.sameTap { return }
        shownID = nil
    }
}

/// A tap on one message, which shows its footer. A UIKit recogniser like
/// `AidenTranscriptTap`, because on iOS 26 a SwiftUI tap on selectable text
/// never fires. It lets the touch through, so links, Copy buttons, text
/// selection and the long-press menu keep working, and it waits for the
/// transcript's scroll to fail, so a drag or a fling never counts as a tap.
struct AidenMessageTap: UIGestureRecognizerRepresentable {
    /// How far the finger may travel and still tap.
    static let slop: CGFloat = 10

    let onTap: () -> Void

    func makeUIGestureRecognizer(context: Context) -> StillTapRecognizer {
        let recognizer = StillTapRecognizer()
        recognizer.cancelsTouchesInView = false
        recognizer.delaysTouchesEnded = false
        recognizer.delegate = context.coordinator
        return recognizer
    }

    func handleUIGestureRecognizerAction(_ recognizer: StillTapRecognizer, context: Context) {
        guard recognizer.state == .ended else { return }
        onTap()
    }

    func makeCoordinator(converter: CoordinateSpaceConverter) -> Coordinator { Coordinator() }

    /// A tap that fails as soon as the finger travels past `slop`. A plain tap
    /// recogniser allows far more, so a short drag over a wide, low message
    /// (an iPad reply) would still count as a tap.
    final class StillTapRecognizer: UITapGestureRecognizer {
        private var start: CGPoint?

        override func touchesBegan(_ touches: Set<UITouch>, with event: UIEvent) {
            super.touchesBegan(touches, with: event)
            if start == nil { start = touches.first?.location(in: nil) }
        }

        override func touchesMoved(_ touches: Set<UITouch>, with event: UIEvent) {
            super.touchesMoved(touches, with: event)
            guard let start, let point = touches.first?.location(in: nil) else { return }
            if hypot(point.x - start.x, point.y - start.y) > AidenMessageTap.slop {
                state = .failed
            }
        }

        override func reset() {
            super.reset()
            start = nil
        }
    }

    final class Coordinator: NSObject, UIGestureRecognizerDelegate {
        func gestureRecognizer(
            _ gestureRecognizer: UIGestureRecognizer,
            shouldRecognizeSimultaneouslyWith otherGestureRecognizer: UIGestureRecognizer
        ) -> Bool {
            true
        }

        func gestureRecognizer(
            _ gestureRecognizer: UIGestureRecognizer,
            shouldRequireFailureOf otherGestureRecognizer: UIGestureRecognizer
        ) -> Bool {
            otherGestureRecognizer is UIPanGestureRecognizer && otherGestureRecognizer.view is UIScrollView
        }
    }
}

/// What VoiceOver hears for a message's footer without tapping for it: the
/// time it was sent, and how long the turn worked. A reply whose work folds
/// into one line (`AidenRunFold`) leaves the time out: the line says it.
enum AidenMessageFooterAccessibility {
    static func value(for message: AidenChatMessage, includesWorkedFor: Bool = true) -> String {
        [
            AidenMessageTimestamp.accessibilityLabel(for: message.createdAt),
            includesWorkedFor ? AidenTurnElapsed.workedForLabel(for: message) : nil,
        ]
        .compactMap { $0 }
        .joined(separator: ", ")
    }
}

/// Compact footer under a settled message: timestamp, the completed turn's
/// "Worked for" duration, copy, and (latest reply only) Read Aloud. Shown on
/// tap (`AidenMessageFooterReveal`).
struct AidenMessageFooter: View {
    /// The footer row's height, which the live reply's "Working for" row shares
    /// while the turn runs.
    static let minimumHeight: CGFloat = 32

    @Environment(\.aidenPalette) private var palette
    let message: AidenChatMessage
    let copyText: String?
    var readAloudAction: (() -> Void)?
    var readAloudActive = false
    /// False under a reply whose fold line already says how long it worked.
    var showsWorkedFor = true
    /// A tap on the footer, its buttons included, so the transcript's own tap
    /// doesn't hide the footer under the finger. A UIKit recogniser like the
    /// transcript's, so both see the same touch and the buttons still get it.
    var onTouch: () -> Void = {}

    var body: some View {
        HStack(spacing: 10) {
            if message.role == .user { Spacer(minLength: 0) }
            Text(AidenMessageTimestamp.label(for: message.createdAt))
                .accessibilityLabel(AidenMessageTimestamp.accessibilityLabel(for: message.createdAt))
            if showsWorkedFor, let workedFor = AidenTurnElapsed.workedForLabel(for: message) {
                Text(verbatim: "·").accessibilityHidden(true)
                Text(workedFor)
                    .monospacedDigit()
                    .accessibilityIdentifier("aiden.message.workedFor")
            }
            if let copyText {
                Button {
                    UIPasteboard.general.string = copyText
                } label: {
                    Image(systemName: "doc.on.doc")
                        .frame(minWidth: 32, minHeight: 32)
                        .contentShape(Rectangle())
                }
                .accessibilityLabel(message.role == .user ? "Copy message" : "Copy response")
            }
            if let readAloudAction {
                Button(action: readAloudAction) {
                    Image(systemName: readAloudActive ? "stop.fill" : "speaker.wave.2")
                        .frame(minWidth: 32, minHeight: 32)
                        .contentShape(Rectangle())
                }
                .accessibilityLabel(readAloudActive ? "Stop reading aloud" : "Read response aloud")
            }
            if message.role == .assistant { Spacer(minLength: 0) }
        }
        .font(.caption)
        .foregroundStyle(palette.secondary)
        .buttonStyle(.borderless)
        .frame(minHeight: Self.minimumHeight)
        .contentShape(Rectangle())
        .gesture(AidenTranscriptTap(onTap: onTouch))
    }
}

/// The VoiceOver actions on a settled message, in order. The footer's Copy and
/// Read Aloud are here too, so VoiceOver reaches them without the tap that
/// shows the footer.
enum AidenMessageAccessibilityAction: Hashable {
    case copy
    case selectText
    case askAbout
    case readAloud
    case stopReadingAloud

    static func actions(
        canCopy: Bool,
        canAskAbout: Bool,
        canReadAloud: Bool,
        readAloudActive: Bool
    ) -> [Self] {
        var actions: [Self] = []
        if canCopy {
            actions.append(.copy)
            actions.append(.selectText)
            if canAskAbout { actions.append(.askAbout) }
        }
        if canReadAloud { actions.append(readAloudActive ? .stopReadingAloud : .readAloud) }
        return actions
    }

    func title(role: AidenChatRole) -> String {
        switch self {
        case .copy: role == .user ? "Copy message" : "Copy response"
        case .selectText: "Select text"
        case .askAbout: "Ask about this"
        case .readAloud: "Read response aloud"
        case .stopReadingAloud: "Stop reading aloud"
        }
    }
}

/// Live "Working for Xs" row while a turn runs; ticks once per second only
/// while the owning tab is showing and the app scene is `.active`, rendering a
/// static snapshot when hidden or backgrounded.
struct AidenLiveElapsedLabel: View {
    @Environment(\.aidenPalette) private var palette
    @Environment(\.aidenTabPresence) private var tabPresence
    @Environment(\.scenePhase) private var scenePhase
    let start: Date
    @State private var frozenNow = Date()

    private var isLive: Bool {
        AidenTurnElapsed.shouldTickLiveTimer(
            isTabShowing: tabPresence.isShowing,
            scenePhase: scenePhase
        )
    }

    var body: some View {
        Group {
            if isLive {
                TimelineView(.periodic(from: start, by: 1)) { context in
                    Text(AidenTurnElapsed.workingLabel(since: start, now: context.date))
                        .monospacedDigit()
                }
            } else {
                Text(AidenTurnElapsed.workingLabel(since: start, now: frozenNow))
                    .monospacedDigit()
            }
        }
        .font(.caption)
        .foregroundStyle(palette.secondary)
        .accessibilityIdentifier("aiden.live.workingFor")
        .onChange(of: isLive) { _, active in
            if !active { frozenNow = Date() }
        }
    }
}

// MARK: - User Bubble Fold (>12 lines -> 8 lines with calm fade)

/// Folds long user messages past `overLines` (12) down to `showLines` (8)
/// with a calm vertical fade and a "Show More" / "Show Less" toggle.
/// AX5 safe (scales line thresholds from Dynamic Type body metrics) and keeps
/// the full message text available to VoiceOver even when visually folded.
enum AidenUserBubbleFold {
    static let overLines = 12
    static let showLines = 8
    static let lineSpacing: CGFloat = 2
    static let fadeHeight: CGFloat = 44
    static let controlMinHeight: CGFloat = AidenSettingsTokens.minimumHitSize

    struct Metrics: Equatable, Sendable {
        let lineHeight: CGFloat

        private static let cachedBySize: [DynamicTypeSize: Metrics] = Dictionary(
            uniqueKeysWithValues: DynamicTypeSize.allCases.map { size in
                let traits = UITraitCollection(
                    preferredContentSizeCategory: UIContentSizeCategory(size)
                )
                let height = UIFont.preferredFont(forTextStyle: .body, compatibleWith: traits).lineHeight
                return (size, Metrics(lineHeight: height))
            }
        )

        static func cached(for dynamicTypeSize: DynamicTypeSize) -> Metrics {
            cachedBySize[dynamicTypeSize] ?? Metrics(dynamicTypeSize: dynamicTypeSize)
        }

        init(dynamicTypeSize: DynamicTypeSize) {
            let traits = UITraitCollection(
                preferredContentSizeCategory: UIContentSizeCategory(dynamicTypeSize)
            )
            lineHeight = UIFont.preferredFont(forTextStyle: .body, compatibleWith: traits).lineHeight
        }

        init(lineHeight: CGFloat) {
            self.lineHeight = max(lineHeight, 1)
        }

        func height(lines: Int) -> CGFloat {
            CGFloat(lines) * lineHeight + CGFloat(max(lines - 1, 0)) * AidenUserBubbleFold.lineSpacing
        }

        /// Text up to this tall renders whole; half-line slack avoids folding
        /// an exact 12-line message on sub-pixel rounding.
        var limit: CGFloat {
            height(lines: AidenUserBubbleFold.overLines) + lineHeight / 2
        }

        /// Folded clip height for 8 lines, cut halfway into the line gap.
        var foldedHeight: CGFloat {
            height(lines: AidenUserBubbleFold.showLines) + AidenUserBubbleFold.lineSpacing / 2
        }
    }

    static func folds(height: CGFloat, metrics: Metrics) -> Bool {
        height > metrics.limit
    }
}

struct AidenUserBubbleFoldView<Content: View>: View {
    @Environment(\.aidenPalette) private var palette
    @Environment(\.dynamicTypeSize) private var dynamicTypeSize
    @Environment(\.aidenReduceMotion) private var reduceMotion
    @Environment(AidenHapticCenter.self) private var haptics: AidenHapticCenter?

    let accessibilityText: String?
    private let externalExpanded: Binding<Bool>?
    @ViewBuilder let content: () -> Content
    @State private var localExpanded = false

    init(
        accessibilityText: String? = nil,
        isExpanded: Binding<Bool>? = nil,
        @ViewBuilder content: @escaping () -> Content
    ) {
        self.accessibilityText = accessibilityText
        self.externalExpanded = isExpanded
        self.content = content
    }

    private var isExpanded: Bool {
        externalExpanded?.wrappedValue ?? localExpanded
    }

    private func toggle() {
        haptics?.play(.selection)
        withAidenMotion(.change, reduceMotion: reduceMotion) {
            if let externalExpanded {
                externalExpanded.wrappedValue.toggle()
            } else {
                localExpanded.toggle()
            }
        }
    }

    var body: some View {
        let metrics = AidenUserBubbleFold.Metrics.cached(for: dynamicTypeSize)
        AidenFoldProposalLayout(height: metrics.limit) {
            ViewThatFits(in: .vertical) {
                content()
                    .fixedSize(horizontal: false, vertical: true)
                foldedBody(metrics: metrics)
                    .fixedSize(horizontal: false, vertical: true)
            }
        }
    }

    private func foldedBody(metrics: AidenUserBubbleFold.Metrics) -> some View {
        VStack(alignment: .leading, spacing: 0) {
            Group {
                if reduceMotion {
                    clippedContent(metrics: metrics)
                        .id(isExpanded)
                        .transition(.opacity)
                } else {
                    clippedContent(metrics: metrics)
                }
            }
            .modifier(AidenFullTextVoiceOverModifier(fullText: accessibilityText, isFolded: !isExpanded))

            Button(action: toggle) {
                HStack(spacing: AidenSpacing.xs) {
                    Text(isExpanded ? "Show Less" : "Show More")
                    Image(systemName: isExpanded ? "chevron.up" : "chevron.down")
                        .imageScale(.small)
                        .accessibilityHidden(true)
                }
                .font(.subheadline.weight(.semibold))
                .foregroundStyle(palette.secondary)
                .frame(
                    maxWidth: .infinity,
                    minHeight: AidenUserBubbleFold.controlMinHeight,
                    alignment: .bottomLeading
                )
                .contentShape(Rectangle())
            }
            .buttonStyle(.plain)
            .accessibilityLabel(isExpanded ? "Show Less" : "Show More")
            .accessibilityIdentifier(isExpanded ? "aiden.userBubble.showLess" : "aiden.userBubble.showMore")
        }
    }

    @ViewBuilder
    private func clippedContent(metrics: AidenUserBubbleFold.Metrics) -> some View {
        if isExpanded {
            content()
                .fixedSize(horizontal: false, vertical: true)
                .transition(.identity)
        } else {
            content()
                .fixedSize(horizontal: false, vertical: true)
                .frame(height: metrics.foldedHeight, alignment: .top)
                .clipped()
                .mask {
                    VStack(spacing: 0) {
                        Color.black
                        LinearGradient(
                            colors: [.black, .black.opacity(0)],
                            startPoint: .top,
                            endPoint: .bottom
                        )
                        .frame(height: AidenUserBubbleFold.fadeHeight)
                    }
                }
                .contentShape(Rectangle())
                .transition(.identity)
        }
    }
}

private struct AidenFullTextVoiceOverModifier: ViewModifier {
    let fullText: String?
    let isFolded: Bool

    @ViewBuilder
    func body(content: Content) -> some View {
        if isFolded, let fullText, !fullText.isEmpty {
            content.accessibilityRepresentation {
                Text(verbatim: fullText)
            }
        } else {
            content
        }
    }
}

private struct AidenFoldProposalLayout: Layout {
    var height: CGFloat

    func sizeThatFits(proposal: ProposedViewSize, subviews: Subviews, cache: inout ()) -> CGSize {
        subviews.first?.sizeThatFits(.init(width: proposal.width, height: height)) ?? .zero
    }

    func placeSubviews(in bounds: CGRect, proposal: ProposedViewSize, subviews: Subviews, cache: inout ()) {
        subviews.first?.place(
            at: bounds.origin,
            anchor: .topLeading,
            proposal: .init(width: bounds.width, height: height)
        )
    }
}

// MARK: - Transcript Day & Pause Divider

/// Centered day/pause divider policy for transcript timestamps: shows
/// "<Day> <Time>" on the first message or day boundaries, and "<Time>" alone
/// after a >= 1-hour conversation pause. Uses cached formatters only.
enum AidenTranscriptDayDividerPolicy {
    static let pauseGap: TimeInterval = 60 * 60

    struct Divider: Equatable, Sendable {
        let dayLabel: String?
        let timeLabel: String

        var accessibilityLabel: String {
            if let dayLabel { return "\(dayLabel), \(timeLabel)" }
            return timeLabel
        }
    }

    private static let formatterCache = OSAllocatedUnfairLock<[String: DateFormatter]>(initialState: [:])
    private static let relativeDayWordCache = OSAllocatedUnfairLock<[String: String]>(initialState: [:])

    static func divider(
        for date: Date,
        after previousDate: Date?,
        now: Date = .now,
        calendar: Calendar = .current,
        locale: Locale = .current
    ) -> Divider? {
        let time = formattedTime(date, calendar: calendar, locale: locale)
        guard let previousDate, calendar.isDate(date, inSameDayAs: previousDate) else {
            let day = formattedDay(date, now: now, calendar: calendar, locale: locale)
            return Divider(dayLabel: day, timeLabel: time)
        }
        guard date.timeIntervalSince(previousDate) >= pauseGap else { return nil }
        return Divider(dayLabel: nil, timeLabel: time)
    }

    static func formattedDay(
        _ date: Date,
        now: Date,
        calendar: Calendar,
        locale: Locale
    ) -> String {
        let days = calendar.dateComponents(
            [.day],
            from: calendar.startOfDay(for: date),
            to: calendar.startOfDay(for: now)
        ).day ?? 0
        switch days {
        case 0, 1:
            return relativeDay(daysAgo: days, calendar: calendar, locale: locale)
        case 2..<7:
            return formatted(date, template: "EEEE", calendar: calendar, locale: locale)
        default:
            return formatted(date, template: "EEEMMMd", calendar: calendar, locale: locale)
        }
    }

    static func formattedTime(_ date: Date, calendar: Calendar, locale: Locale) -> String {
        formatted(date, template: "jmm", calendar: calendar, locale: locale)
    }

    private static func relativeDay(daysAgo: Int, calendar: Calendar, locale: Locale) -> String {
        let key = "rel|\(daysAgo)|\(calendar.identifier)|\(calendar.timeZone.identifier)|\(locale.identifier)"
        if let cached = relativeDayWordCache.withLock({ $0[key] }) { return cached }
        let word = formatterCache.withLock { cache -> String in
            let formatter = cache[key] ?? {
                let created = DateFormatter()
                created.calendar = calendar
                created.timeZone = calendar.timeZone
                created.locale = locale
                created.dateStyle = .medium
                created.timeStyle = .none
                created.doesRelativeDateFormatting = true
                created.formattingContext = .beginningOfSentence
                if cache.count >= 64 { cache.removeAll() }
                cache[key] = created
                return created
            }()
            let anchor = Date()
            let synthetic = calendar.date(byAdding: .day, value: -daysAgo, to: anchor) ?? anchor
            return formatter.string(from: synthetic)
        }
        relativeDayWordCache.withLock { cache in
            if cache.count >= 64 { cache.removeAll() }
            cache[key] = word
        }
        return word
    }

    private static func formatted(
        _ date: Date,
        template: String,
        calendar: Calendar,
        locale: Locale
    ) -> String {
        let key = "tpl|\(template)|\(calendar.identifier)|\(calendar.timeZone.identifier)|\(locale.identifier)"
        return formatterCache.withLock { cache in
            let formatter = cache[key] ?? {
                let created = DateFormatter()
                created.calendar = calendar
                created.timeZone = calendar.timeZone
                created.locale = locale
                created.formattingContext = .beginningOfSentence
                created.setLocalizedDateFormatFromTemplate(template)
                if cache.count >= 64 { cache.removeAll() }
                cache[key] = created
                return created
            }()
            return formatter.string(from: date)
        }
    }
}

/// Calm centered day/pause divider ("Today 2:41 PM" or "3:55 PM") rendered in
/// `palette.secondary` with semibold day and monospaced-digit time.
struct AidenTranscriptDayDivider: View {
    @Environment(\.aidenPalette) private var palette
    let divider: AidenTranscriptDayDividerPolicy.Divider

    init(divider: AidenTranscriptDayDividerPolicy.Divider) {
        self.divider = divider
    }

    var body: some View {
        Group {
            if let dayLabel = divider.dayLabel {
                Text(dayLabel).fontWeight(.semibold) + Text(" \(divider.timeLabel)")
            } else {
                Text(divider.timeLabel)
            }
        }
        .font(.caption.monospacedDigit())
        .foregroundStyle(palette.secondary)
        .multilineTextAlignment(.center)
        .frame(maxWidth: .infinity, alignment: .center)
        .accessibilityElement(children: .ignore)
        .accessibilityLabel(divider.accessibilityLabel)
        .accessibilityIdentifier("aiden.transcript.dayDivider")
    }
}

// MARK: - Zero-Height-Shift Reply Copy Glyph

/// 44x44pt zero-height-shift copy glyph: a hidden `"doc.on.doc"` template holds
/// the exact box height while swapping to `"checkmark"` via `.symbolEffect(.replace)`.
struct AidenReplyCopyGlyph: View {
    @Environment(\.aidenPalette) private var palette
    @Environment(\.aidenReduceMotion) private var reduceMotion
    let copied: Bool
    var onTap: (() -> Void)? = nil

    @Environment(AidenHapticCenter.self) private var haptics: AidenHapticCenter?

    init(copied: Bool = false, onTap: (() -> Void)? = nil) {
        self.copied = copied
        self.onTap = onTap
    }

    var body: some View {
        Group {
            if let onTap {
                Button {
                    haptics?.play(.selection)
                    onTap()
                } label: {
                    glyph
                }
                .buttonStyle(.plain)
                .accessibilityLabel(copied ? "Copied" : "Copy response")
                .accessibilityIdentifier("aiden.reply.copy")
            } else {
                glyph
                    .accessibilityLabel(copied ? "Copied" : "Copy response")
            }
        }
        .onChange(of: copied) { _, isCopied in
            if isCopied {
                AccessibilityNotification.Announcement("Copied").post()
            }
        }
    }

    private var glyph: some View {
        Image(systemName: "doc.on.doc")
            .hidden()
            .accessibilityHidden(true)
            .overlay {
                Image(systemName: copied ? "checkmark" : "doc.on.doc")
                    .contentTransition(reduceMotion ? .opacity : .symbolEffect(.replace))
                    .aidenAnimation(.fade, value: copied)
            }
            .font(.subheadline)
            .dynamicTypeSize(...DynamicTypeSize.xxxLarge)
            .foregroundStyle(palette.secondary)
            .frame(minWidth: AidenSettingsTokens.minimumHitSize, minHeight: AidenSettingsTokens.minimumHitSize)
            .contentShape(Rectangle())
    }
}

// MARK: - Consecutive User / Queued Bubble Corners

/// Tightens the inner trailing corners to 6pt where consecutive user or queued
/// messages stack together, keeping outer corners smooth and continuous.
struct AidenUserBubbleCorners: Hashable, Sendable {
    /// Compact vertical gap between consecutive user/queued bubbles in one run.
    static let stackSpacing: CGFloat = 4
    static let tightRadius: CGFloat = 6
    static let defaultRadius: CGFloat = 18

    var joinsAbove: Bool = false
    var joinsBelow: Bool = false

    static let single = AidenUserBubbleCorners()

    func shape(radius: CGFloat = Self.defaultRadius) -> UnevenRoundedRectangle {
        UnevenRoundedRectangle(
            topLeadingRadius: radius,
            bottomLeadingRadius: radius,
            bottomTrailingRadius: joinsBelow ? Self.tightRadius : radius,
            topTrailingRadius: joinsAbove ? Self.tightRadius : radius,
            style: .continuous
        )
    }

    struct Member: Equatable, Sendable {
        var isQueued: Bool = false
        var hasAttachmentsAbove: Bool = false
        var endsRun: Bool = false
    }

    /// Computes grouped trailing corners for a sequence of transcript rows,
    /// where `nil` marks a non-user row (assistant reply, divider, tool row).
    static func plan(_ members: [Member?]) -> [AidenUserBubbleCorners?] {
        members.indices.map { index in
            guard let member = members[index] else { return nil }
            func joins(_ above: Member?, _ below: Member?) -> Bool {
                guard let above, let below else { return false }
                return above.isQueued == below.isQueued && !above.endsRun && !below.hasAttachmentsAbove
            }
            let above = index > 0 ? members[index - 1] : nil
            let below = index + 1 < members.count ? members[index + 1] : nil
            return AidenUserBubbleCorners(
                joinsAbove: joins(above, member),
                joinsBelow: joins(member, below)
            )
        }
    }
}

// MARK: - Proportional Trailing Bubble & Readable iPad Column

/// Sizes a trailing-aligned user message bubble to at most `fraction` of the
/// available column width (default 0.82), keeping bubbles visually balanced
/// across iPhone and iPad widths without hard-coded pixel caps.
struct AidenUserBubbleWidthLayout: Layout {
    var fraction: CGFloat = 0.82

    func sizeThatFits(
        proposal: ProposedViewSize,
        subviews: Subviews,
        cache: inout ()
    ) -> CGSize {
        guard let subview = subviews.first else { return .zero }
        let clamped = min(max(fraction, 0.1), 1.0)
        let availableWidth = proposal.width ?? subview.sizeThatFits(.unspecified).width
        let child = subview.sizeThatFits(.init(width: availableWidth * clamped, height: proposal.height))
        return CGSize(width: availableWidth, height: child.height)
    }

    func placeSubviews(
        in bounds: CGRect,
        proposal: ProposedViewSize,
        subviews: Subviews,
        cache: inout ()
    ) {
        guard let subview = subviews.first else { return }
        let clamped = min(max(fraction, 0.1), 1.0)
        let childProposal = ProposedViewSize(width: bounds.width * clamped, height: proposal.height)
        let size = subview.sizeThatFits(childProposal)
        subview.place(
            at: CGPoint(x: bounds.maxX - size.width, y: bounds.minY),
            anchor: .topLeading,
            proposal: childProposal
        )
    }
}

extension View {
    /// Centers transcript content inside a readable column (680pt on iPad,
    /// full width on iPhone).
    func aidenReadableColumn(maxWidth: CGFloat = AidenSettingsTokens.readableWidth) -> some View {
        frame(maxWidth: maxWidth)
            .frame(maxWidth: .infinity)
    }
}

// MARK: - User-Message Send Arrival Choreography

/// Softened vertical lift helper for composer-to-transcript send transitions,
/// keeping arriving words from dipping below the composer when a day divider
/// inserts above the newly sent bubble.
struct AidenSendLift: Equatable, Sendable {
    enum Phase: Equatable, Sendable {
        case pending
        case holding
        case releasing(since: TimeInterval)
        case off
    }

    static let defaultHold: TimeInterval = 0.3
    static let defaultSoftness: CGFloat = 24

    private(set) var phase: Phase
    private(set) var lowestGap: CGFloat = 0
    private(set) var value: CGFloat = 0

    init(enabled: Bool = true) {
        phase = enabled ? .pending : .off
    }

    var isLifting: Bool { value > 0.5 }

    static func softened(_ gap: CGFloat, softness: CGFloat = defaultSoftness) -> CGFloat {
        guard softness > 0.5 else { return max(0, gap) }
        let x = Double(gap / softness)
        return softness * CGFloat(max(0, x) + log1p(exp(-abs(x))))
    }

    mutating func step(
        gap: CGFloat?,
        elapsed: TimeInterval,
        interrupted: Bool = false,
        hold: TimeInterval = defaultHold,
        softness: CGFloat = defaultSoftness
    ) -> CGFloat {
        if phase == .pending {
            guard let gap, gap > 0.5, hold > 0 else {
                phase = .off
                value = 0
                return 0
            }
            phase = .holding
            lowestGap = gap
        }
        guard phase != .off else {
            value = 0
            return 0
        }
        let effectiveGap = gap ?? lowestGap
        if phase == .holding, interrupted || effectiveGap > lowestGap + 0.5 || elapsed >= hold {
            phase = .releasing(since: elapsed)
        }
        lowestGap = min(lowestGap, effectiveGap)
        var weight: CGFloat = 1
        if case .releasing(let since) = phase {
            let t = CGFloat(min(1, max(0, (elapsed - since) / max(hold / 2, 0.01))))
            weight = 1 - t * t * (3 - 2 * t)
        }
        value = Self.softened(lowestGap, softness: softness) * weight
        if value < 0.05 {
            phase = .off
            value = 0
        }
        return value
    }
}

/// Tracks recently sent user message IDs within a bounded arrival window so
/// only messages the user just sent animate from the composer edge while
/// history, paginated pages, and reused rows render statically.
@MainActor
@Observable
final class AidenSendArrivalTracker {
    static let defaultWindow: TimeInterval = 0.6

    private(set) var activeIDs: Set<String> = []
    @ObservationIgnored private var timestamps: [String: TimeInterval] = [:]
    @ObservationIgnored private let window: TimeInterval
    @ObservationIgnored private let now: () -> TimeInterval

    init(
        window: TimeInterval = defaultWindow,
        now: @escaping () -> TimeInterval = { ProcessInfo.processInfo.systemUptime }
    ) {
        self.window = window
        self.now = now
    }

    func markSent(_ messageID: String) {
        pruneExpired()
        timestamps[messageID] = now()
        activeIDs.insert(messageID)
    }

    func shouldAnimate(_ messageID: String) -> Bool {
        guard let sentAt = timestamps[messageID] else { return false }
        if now() - sentAt > window {
            complete(messageID)
            return false
        }
        return activeIDs.contains(messageID)
    }

    func complete(_ messageID: String) {
        timestamps.removeValue(forKey: messageID)
        activeIDs.remove(messageID)
    }

    func reset() {
        timestamps.removeAll()
        activeIDs.removeAll()
    }

    private func pruneExpired() {
        let cutoff = now() - window
        let expired = timestamps.compactMap { $0.value < cutoff ? $0.key : nil }
        for id in expired {
            timestamps.removeValue(forKey: id)
            activeIDs.remove(id)
        }
    }
}

extension AnyTransition {
    /// Composer-to-transcript send arrival for newly inserted user message rows.
    /// Rises smoothly from the bottom edge under normal motion, or fades cleanly
    /// under `aidenReduceMotion`.
    static func aidenUserSendArrival(reduceMotion: Bool) -> AnyTransition {
        if reduceMotion { return .opacity }
        return .asymmetric(
            insertion: .opacity
                .combined(with: .offset(y: 18))
                .combined(with: .scale(scale: 0.96, anchor: .bottomTrailing)),
            removal: .opacity
        )
    }
}

extension View {
    /// Applies the composer-to-transcript rise-and-settle arrival on a newly
    /// sent user bubble (100% public SwiftUI APIs, honoring `aidenReduceMotion`).
    func aidenUserSendArrival(
        active: Bool,
        onComplete: (() -> Void)? = nil
    ) -> some View {
        modifier(AidenUserSendArrivalModifier(active: active, onComplete: onComplete))
    }
}

private struct AidenUserSendArrivalModifier: ViewModifier {
    @Environment(\.aidenReduceMotion) private var reduceMotion
    let active: Bool
    let onComplete: (() -> Void)?
    @State private var settled: Bool

    init(active: Bool, onComplete: (() -> Void)?) {
        self.active = active
        self.onComplete = onComplete
        _settled = State(initialValue: !active)
    }

    func body(content: Content) -> some View {
        content
            .opacity(settled ? 1 : 0)
            .scaleEffect(settled || reduceMotion ? 1 : 0.96, anchor: .bottomTrailing)
            .offset(y: settled || reduceMotion ? 0 : 18)
            .onAppear {
                guard active, !settled else { return }
                withAidenMotion(reduceMotion ? .fade : .settle, reduceMotion: reduceMotion) {
                    settled = true
                }
                onComplete?()
            }
            .onChange(of: active) { _, nowActive in
                if !nowActive { settled = true }
            }
    }
}

/// Sheet that exposes a message as native selectable text with an extra
/// "Ask About This" edit-menu action that quotes the selection.
struct AidenSelectTextSheet: View {
    @Environment(\.dismiss) private var dismiss
    @Environment(\.aidenPalette) private var palette
    let text: String
    let onAskAbout: ((String) -> Void)?

    var body: some View {
        NavigationStack {
            AidenSelectableTextView(text: text) { selection in
                guard let onAskAbout else { return }
                onAskAbout(selection)
                dismiss()
            }
            .background(palette.canvas.ignoresSafeArea())
            .navigationTitle("Select Text")
            .navigationBarTitleDisplayMode(.inline)
            .toolbar {
                ToolbarItem(placement: .confirmationAction) {
                    Button("Done") { dismiss() }
                }
                if let onAskAbout {
                    ToolbarItem(placement: .bottomBar) {
                        Button {
                            onAskAbout(text)
                            dismiss()
                        } label: {
                            Label("Ask About Whole Message", systemImage: "text.bubble")
                        }
                    }
                }
            }
        }
        .presentationDetents([.medium, .large])
    }
}

struct AidenSelectableTextView: UIViewRepresentable {
    let text: String
    let onAskAbout: (String) -> Void

    func makeCoordinator() -> Coordinator { Coordinator(onAskAbout: onAskAbout) }

    func makeUIView(context: Context) -> UITextView {
        let view = UITextView()
        view.isEditable = false
        view.isSelectable = true
        view.backgroundColor = .clear
        view.font = .preferredFont(forTextStyle: .body)
        view.adjustsFontForContentSizeCategory = true
        view.textColor = .label
        view.textContainerInset = UIEdgeInsets(top: 16, left: 12, bottom: 24, right: 12)
        view.alwaysBounceVertical = true
        view.delegate = context.coordinator
        view.text = text
        view.accessibilityIdentifier = "aiden.selectText.body"
        return view
    }

    func updateUIView(_ view: UITextView, context: Context) {
        if view.text != text { view.text = text }
        context.coordinator.onAskAbout = onAskAbout
    }

    final class Coordinator: NSObject, UITextViewDelegate {
        var onAskAbout: (String) -> Void

        init(onAskAbout: @escaping (String) -> Void) {
            self.onAskAbout = onAskAbout
        }

        func textView(
            _ textView: UITextView,
            editMenuForTextIn range: NSRange,
            suggestedActions: [UIMenuElement]
        ) -> UIMenu? {
            guard range.length > 0,
                  let text = textView.text,
                  let swiftRange = Range(range, in: text) else { return nil }
            let selection = String(text[swiftRange])
            let ask = UIAction(
                title: "Ask About This",
                image: UIImage(systemName: "text.bubble")
            ) { [weak self] _ in
                self?.onAskAbout(selection)
            }
            return UIMenu(children: [ask] + suggestedActions)
        }
    }
}
