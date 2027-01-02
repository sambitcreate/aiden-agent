import SwiftUI
import UIKit
import UIKit.UIGestureRecognizerSubclass

/// Shared with the Bot session chat (`AidenBotSessionChatView`). Matches the
/// desktop card: an icon tile, the action as a question, the exact request in a
/// code block, and two equal buttons with the remembered scopes behind Allow's
/// chevron. A `schedule_task` approval with a valid revision 39 `schedule` card
/// shows the structured schedule in place of the request.
struct AidenApprovalCard: View {
    @Environment(\.aidenPalette) private var palette
    @Environment(\.locale) private var locale
    @Environment(\.calendar) private var calendar
    @Environment(\.timeZone) private var timeZone
    @Environment(\.dynamicTypeSize) private var dynamicTypeSize
    @Environment(\.aidenRequestArrivalGuardEnabled) private var arrivalGuardEnabled
    @State private var arrivalGuard: AidenRequestArrivalGuard = .open

    let summary: String
    var toolName: String = ""
    let kind: AidenApprovalKind
    let canRespond: Bool
    let hasRequiredWriteCapability: Bool
    let canAllow: Bool
    let scopes: [AidenApprovalScope]
    /// Contract revision 39: display-only. Nil, or any tool but `schedule_task`,
    /// keeps the summary card.
    var schedule: AidenApprovalSchedule? = nil
    /// False while an answer cannot be sent. Only the decision buttons dim:
    /// Show all stays interactive so the person can inspect the request.
    var answersEnabled: Bool = true
    /// True when this approval arrived live after the transcript was already open.
    var guardArrival: Bool = false
    /// Stable ID for arrival guarding; falls back to summary when omitted.
    var guardRequestID: String? = nil
    /// Inline error from a failed attempt so the person can retry right here.
    var inlineError: String? = nil
    /// The decision currently sending; shows an inline spinner on that button alone.
    var pendingDecision: AidenApprovalDecision? = nil
    /// Called when the person deliberately expands or collapses request details.
    var onInspect: (() -> Void)? = nil
    let onDeny: () -> Void
    let onAllow: (AidenApprovalScope) -> Void

    private var broaderScopes: [AidenApprovalScope] { scopes.filter { $0 != .once } }

    private let shape = RoundedRectangle(cornerRadius: AidenRadius.card, style: .continuous)
    private let wellShape = RoundedRectangle(cornerRadius: 14, style: .continuous)

    private var effectiveGuardID: String {
        guardRequestID ?? "\(toolName):\(summary)"
    }

    private func markInspected() {
        arrivalGuard = arrivalGuard.step(.interacted(requestID: effectiveGuardID))
        onInspect?()
    }

    private func submitDeny() {
        if guardArrival && arrivalGuardEnabled && arrivalGuard.blocks(effectiveGuardID, now: Date()) {
            return
        }
        onDeny()
    }

    private func submitAllow(_ scope: AidenApprovalScope) {
        if guardArrival && arrivalGuardEnabled && arrivalGuard.blocks(effectiveGuardID, now: Date()) {
            return
        }
        onAllow(scope)
    }

    private var request: String {
        kind == .scheduledTask ? summary : AidenApprovalPresentation.requestedAction(toolName: toolName, summary: summary)
    }

    /// The next run reads in the phone's own zone, locale and clock style.
    private var scheduleCard: AidenScheduleCardPresentation? {
        var calendar = calendar
        calendar.timeZone = timeZone
        return AidenApprovalSchedule.card(schedule, toolName: toolName).map {
            AidenScheduleCardPresentation($0, now: Date(), calendar: calendar, locale: locale)
        }
    }

    private var limit: AidenApprovalLimit? {
        AidenApprovalPresentation.limit(
            kind: kind,
            canRespond: canRespond,
            hasRequiredWriteCapability: hasRequiredWriteCapability,
            canAllow: canAllow
        )
    }

    var body: some View {
        let card = scheduleCard
        VStack(alignment: .leading, spacing: 0) {
            Text(card?.title ?? AidenApprovalPresentation.headline(toolName: toolName, kind: kind, summary: summary))
                .aidenType(.rowTitle)
                .fontWeight(.semibold)
                .foregroundStyle(palette.foreground)
                .fixedSize(horizontal: false, vertical: true)
                .frame(maxWidth: .infinity, alignment: .leading)
                .accessibilityAddTraits(.isHeader)

            if let card {
                AidenScheduleApprovalDetails(card: card, onInspect: { markInspected() })
                    .padding(.top, 12)
            } else {
                AidenApprovalFoldingText(
                    text: request,
                    font: .subheadline.monospaced(),
                    accessibilityLabel: kind == .scheduledTask ? "Scheduled task proposal" : "Requested action",
                    onToggle: { markInspected() }
                )
                .padding(14)
                .background(palette.canvas, in: wellShape)
                .padding(.top, 12)
            }

            Group {
                if let limit {
                    Label(limit.text, systemImage: limit.symbol)
                } else if card != nil {
                    Text(AidenScheduleCardPresentation.footnote)
                } else {
                    Text(AidenApprovalPresentation.detail(for: kind))
                }
            }
            .font(.footnote)
            .foregroundStyle(palette.secondary)
            .fixedSize(horizontal: false, vertical: true)
            .padding(.top, 12)

            if let inlineError, AidenRequestErrorLine.formatted(inlineError) != nil {
                AidenRequestErrorLine(message: inlineError)
                    .padding(.top, 12)
            }

            if canRespond {
                VStack(spacing: AidenSpacing.xs) {
                    if dynamicTypeSize.isAccessibilitySize {
                        VStack(spacing: AidenSpacing.s) {
                            if canAllow {
                                Button {
                                    submitAllow(.once)
                                } label: {
                                    AidenDecisionButtonLabel(
                                        title: AidenApprovalPresentation.allowTitle(for: kind),
                                        isPending: pendingDecision == .allow
                                    )
                                }
                                .buttonStyle(AidenCapsuleButtonStyle(kind: .primary, fullWidth: true))
                                .accessibilityLabel(AidenApprovalPresentation.allowTitle(for: kind))
                                .accessibilityValue(pendingDecision == .allow ? String(localized: "Sending") : "")
                            }
                            Button {
                                submitDeny()
                            } label: {
                                AidenDecisionButtonLabel(
                                    title: AidenApprovalPresentation.denyTitle(for: kind),
                                    isPending: pendingDecision == .deny
                                )
                            }
                            .buttonStyle(AidenCapsuleButtonStyle(kind: .soft, fullWidth: true))
                            .accessibilityLabel(AidenApprovalPresentation.denyTitle(for: kind))
                            .accessibilityValue(pendingDecision == .deny ? String(localized: "Sending") : "")
                        }
                    } else {
                        HStack(spacing: AidenSpacing.s) {
                            Button {
                                submitDeny()
                            } label: {
                                AidenDecisionButtonLabel(
                                    title: AidenApprovalPresentation.denyTitle(for: kind),
                                    isPending: pendingDecision == .deny
                                )
                            }
                            .buttonStyle(AidenCapsuleButtonStyle(kind: .soft, fullWidth: true))
                            .accessibilityLabel(AidenApprovalPresentation.denyTitle(for: kind))
                            .accessibilityValue(pendingDecision == .deny ? String(localized: "Sending") : "")

                            if canAllow {
                                Button {
                                    submitAllow(.once)
                                } label: {
                                    AidenDecisionButtonLabel(
                                        title: AidenApprovalPresentation.allowTitle(for: kind),
                                        isPending: pendingDecision == .allow
                                    )
                                }
                                .buttonStyle(AidenCapsuleButtonStyle(kind: .primary, fullWidth: true))
                                .accessibilityLabel(AidenApprovalPresentation.allowTitle(for: kind))
                                .accessibilityValue(pendingDecision == .allow ? String(localized: "Sending") : "")
                            }
                        }
                    }

                    if canAllow, !broaderScopes.isEmpty {
                        Menu {
                            ForEach(broaderScopes, id: \.self) { scope in
                                Button { submitAllow(scope) } label: {
                                    Text(AidenApprovalPresentation.scopeTitle(scope))
                                    if let detail = AidenApprovalPresentation.scopeDetail(scope, toolName: toolName) {
                                        Text(detail)
                                    }
                                }
                            }
                        } label: {
                            Text("More ways to allow")
                                .aidenType(.control)
                                .fontWeight(.medium)
                                .foregroundStyle(palette.secondary)
                                .frame(maxWidth: .infinity, minHeight: AidenSettingsTokens.minimumHitSize)
                                .contentShape(Rectangle())
                        }
                        .buttonStyle(.plain)
                        .accessibilityLabel("More ways to allow")
                        .accessibilityHint("Remember this approval for this chat or always")
                    }
                }
                .padding(.top, AidenSpacing.l)
                .disabled(!answersEnabled || pendingDecision != nil)
            }
        }
        .padding(AidenSpacing.l)
        .background(palette.raised, in: shape)
        .accessibilityElement(children: .contain)
        .onAppear {
            armArrivalGuardIfNeeded()
        }
        .onChange(of: effectiveGuardID) { _, _ in
            armArrivalGuardIfNeeded()
        }
        .onChange(of: guardArrival) { _, _ in
            armArrivalGuardIfNeeded()
        }
        .onDisappear {
            arrivalGuard = arrivalGuard.step(.left)
        }
    }

    private func armArrivalGuardIfNeeded() {
        if guardArrival && arrivalGuardEnabled {
            arrivalGuard = arrivalGuard.step(.arrived(requestID: effectiveGuardID, now: Date()))
        } else {
            arrivalGuard = .open
        }
    }
}

/// A request, instructions or script on an approval card. Past six lines it
/// folds behind Show all; expanded, it scrolls in a bounded box (the Bot chat
/// keeps the card in its footer) with a Scroll for more cue while text is hidden.
struct AidenApprovalFoldingText: View {
    @Environment(\.aidenPalette) private var palette
    @Environment(\.aidenReduceMotion) private var reduceMotion
    @State private var isExpanded = false
    @State private var hasMoreBelow = false

    let text: String
    let font: Font
    let accessibilityLabel: String
    var onToggle: (() -> Void)? = nil

    /// Lines the text shows before Show all.
    private let collapsedLines = 6
    /// About twelve lines: the most expanded text takes before it scrolls.
    private let expandedMaxHeight: CGFloat = 240

    private var isLong: Bool {
        text.count > 320 || text.split(whereSeparator: \.isNewline).count > collapsedLines
    }

    var body: some View {
        VStack(alignment: .leading, spacing: 8) {
            if isExpanded {
                ViewThatFits(in: .vertical) {
                    textView
                    ScrollView { textView }
                        .scrollIndicators(.visible)
                        .scrollIndicatorsFlash(onAppear: true)
                        // Only overflowing text gets here, and it opens at the top.
                        .onAppear { hasMoreBelow = true }
                        .onDisappear { hasMoreBelow = false }
                        .onScrollGeometryChange(for: Bool.self) { geometry in
                            geometry.visibleRect.maxY < geometry.contentSize.height - 1
                        } action: { _, more in
                            hasMoreBelow = more
                        }
                }
                .frame(maxHeight: expandedMaxHeight, alignment: .top)
            } else {
                textView
            }

            if isLong {
                HStack(spacing: 8) {
                    Button {
                        onToggle?()
                        withAidenMotion(.choose, reduceMotion: reduceMotion) {
                            isExpanded.toggle()
                        }
                    } label: {
                        Text(isExpanded ? "Show less" : "Show all")
                            .font(.footnote.weight(.semibold))
                            .foregroundStyle(palette.secondary)
                            .frame(minHeight: AidenSettingsTokens.minimumHitSize, alignment: .leading)
                            .contentShape(Rectangle())
                    }
                    .buttonStyle(.plain)

                    Spacer(minLength: 0)

                    // The end of long text must never sit hidden without a cue.
                    if isExpanded && hasMoreBelow {
                        Label("Scroll for more", systemImage: "arrow.down")
                            .font(.footnote)
                            .foregroundStyle(palette.secondary)
                    }
                }
            }
        }
    }

    private var textView: some View {
        Text(text)
            .font(font)
            .foregroundStyle(palette.foreground)
            .lineLimit(isExpanded || !isLong ? nil : collapsedLines)
            .textSelection(.enabled)
            .fixedSize(horizontal: false, vertical: true)
            .frame(maxWidth: .infinity, alignment: .leading)
            .accessibilityLabel(accessibilityLabel)
            .accessibilityValue(text)
    }
}

/// Contract revision 39: the body of a scheduled-task approval with a
/// `schedule` card. What runs and when, then where, with what access and model,
/// then the instructions or script and a note when it will not run on its own.
private struct AidenScheduleApprovalDetails: View {
    @Environment(\.aidenPalette) private var palette
    @Environment(\.dynamicTypeSize) private var dynamicTypeSize

    let card: AidenScheduleCardPresentation
    var onInspect: (() -> Void)? = nil

    private let wellShape = RoundedRectangle(cornerRadius: 14, style: .continuous)
    private let rowInset: CGFloat = 14

    var body: some View {
        VStack(alignment: .leading, spacing: 8) {
            VStack(alignment: .leading, spacing: 0) {
                hero
                    .padding(14)
                Divider()
                    .padding(.leading, 14)
                ForEach(Array(card.rows.enumerated()), id: \.element.id) { index, row in
                    if index > 0 {
                        Divider()
                            .padding(.leading, rowInset)
                    }
                    rowView(row)
                }
            }
            .background(palette.canvas, in: wellShape)

            if let content = card.content {
                VStack(alignment: .leading, spacing: 6) {
                    Text(card.contentTitle)
                        .font(.footnote.weight(.semibold))
                        .foregroundStyle(palette.secondary)
                        .accessibilityHidden(true)
                    AidenApprovalFoldingText(
                        text: content,
                        font: card.contentIsScript ? .subheadline.monospaced() : .subheadline,
                        accessibilityLabel: card.contentTitle,
                        onToggle: onInspect
                    )
                    if card.isTruncated {
                        Label(AidenScheduleCardPresentation.truncatedNote, systemImage: "scissors")
                            .font(.footnote)
                            .foregroundStyle(palette.secondary)
                            .fixedSize(horizontal: false, vertical: true)
                    }
                }
                .padding(14)
                .frame(maxWidth: .infinity, alignment: .leading)
                .background(palette.canvas, in: wellShape)
            }

            if let note = card.note {
                Label {
                    Text(note.text)
                        .foregroundStyle(note.isWarning ? palette.foreground : palette.secondary)
                        .fixedSize(horizontal: false, vertical: true)
                } icon: {
                    Image(systemName: note.symbol)
                        .foregroundStyle(note.isWarning ? palette.warning : palette.secondary)
                }
                .font(.footnote)
                .padding(12)
                .frame(maxWidth: .infinity, alignment: .leading)
                .background(note.isWarning ? palette.warning.opacity(0.14) : palette.canvas, in: wellShape)
                .accessibilityElement(children: .combine)
            }
        }
    }

    private var hero: some View {
        VStack(alignment: .leading, spacing: 3) {
            Text(card.name)
                .font(.body.weight(.semibold))
                .foregroundStyle(palette.foreground)
                .lineLimit(2)
            Text(card.cadence)
                .font(.body)
                .foregroundStyle(palette.foreground)
                .fixedSize(horizontal: false, vertical: true)
            if let nextRun = card.nextRun {
                Label("Next run \(nextRun)", systemImage: "clock")
                    .font(.footnote)
                    .foregroundStyle(palette.secondary)
                    .padding(.top, 3)
            }
        }
        .frame(maxWidth: .infinity, alignment: .leading)
        .accessibilityElement(children: .combine)
    }

    private func rowView(_ row: AidenScheduleCardPresentation.Row) -> some View {
        let stacked = dynamicTypeSize.isAccessibilitySize
        let layout = stacked
            ? AnyLayout(VStackLayout(alignment: .leading, spacing: 2))
            : AnyLayout(HStackLayout(alignment: .firstTextBaseline, spacing: 12))
        return layout {
            Text(row.label)
                .font(.subheadline)
                .foregroundStyle(palette.secondary)
            if !stacked {
                Spacer(minLength: 0)
            }
            if row == card.access {
                accessLabel(row)
            } else {
                Text(row.value)
                    .font(.subheadline.weight(.medium))
                    .foregroundStyle(palette.foreground)
                    .multilineTextAlignment(stacked ? .leading : .trailing)
                    .fixedSize(horizontal: false, vertical: true)
            }
        }
        .padding(.horizontal, 14)
        .padding(.vertical, 11)
        .accessibilityElement(children: .ignore)
        .accessibilityLabel(row.accessibilityLabel)
    }

    /// Plain coloured word: Full access uses the text-safe warning colour, read-only stays secondary.
    private func accessLabel(_ row: AidenScheduleCardPresentation.Row) -> some View {
        Text(row.value)
            .font(.subheadline.weight(.semibold))
            .foregroundStyle(row.isWarning ? palette.warningText : palette.secondary)
    }
}

/// Which question action is currently in flight, so only that button swaps its
/// label for a spinner while leaving Stop and collapse controls responsive.
enum AidenQuestionPendingDecision: Equatable, Sendable {
    case skip
    case submit
}

/// Pure arithmetic and copy for folding `AidenQuestionCard` down into its 44pt
/// bar so the reader can inspect the transcript behind a question without losing
/// selections.
enum AidenQuestionCollapse {
    static let threshold: CGFloat = 0.3
    static let flickVelocity: CGFloat = 700
    static let collapsedBarHeight: CGFloat = 44

    static func progress(start: CGFloat, translation: CGFloat, travel: CGFloat) -> CGFloat {
        guard travel > 1 else { return start }
        return min(max(start + translation / travel, 0), 1)
    }

    static func isPast(_ progress: CGFloat, startedCollapsed: Bool, threshold: CGFloat = threshold) -> Bool {
        startedCollapsed ? progress < 1 - threshold : progress > threshold
    }

    static func settlesCollapsed(
        progress: CGFloat,
        velocity: CGFloat,
        startedCollapsed: Bool,
        threshold: CGFloat = threshold,
        flick: CGFloat = flickVelocity
    ) -> Bool {
        if velocity > flick { return true }
        if velocity < -flick { return false }
        return isPast(progress, startedCollapsed: startedCollapsed, threshold: threshold) != startedCollapsed
    }

    static func settleAnimation(
        from progress: CGFloat,
        to target: CGFloat,
        velocity: CGFloat,
        travel: CGFloat,
        reduceMotion: Bool
    ) -> Animation? {
        guard !reduceMotion else {
            return AidenMotion.settle.animation(reduceMotion: true)
        }
        let distance = (target - progress) * travel
        guard abs(distance) > 0.5 else {
            return AidenMotion.settle.animation(reduceMotion: false)
        }
        let clampedVelocity = min(max(velocity, -12 * abs(distance)), 12 * abs(distance))
        return AidenMotion.settle(
            from: progress * travel,
            to: target * travel,
            velocity: clampedVelocity,
            reduceMotion: false
        )
    }

    static func remainingCount(questions: [AidenRemoteQuestion], draft: AidenQuestionComposerDraft) -> Int {
        let answered = Set(draft.answers(for: questions).map(\.questionIndex))
        return questions.indices.filter { !answered.contains($0) }.count
    }

    static func collapsedSummary(questions: [AidenRemoteQuestion], draft: AidenQuestionComposerDraft) -> String {
        guard questions.count > 1 else {
            return String(localized: "1 question waiting")
        }
        let remaining = remainingCount(questions: questions, draft: draft)
        if remaining > 1 {
            return String(localized: "\(remaining) questions left")
        }
        if remaining == 1 {
            return String(localized: "1 question waiting")
        }
        return String(localized: "Ready to send")
    }
}

/// Pure single-select auto-advance rules for `AidenQuestionCard`.
enum AidenQuestionAutoAdvance {
    static func delay(reduceMotion: Bool) -> Duration {
        reduceMotion ? .milliseconds(120) : .milliseconds(280)
    }

    /// Returns the next unanswered question index after `currentIndex`, or nil
    /// when this question is multi-select, custom input is open, or no later
    /// unanswered question remains.
    static func nextUnansweredIndex(
        after currentIndex: Int,
        questions: [AidenRemoteQuestion],
        draft: AidenQuestionComposerDraft
    ) -> Int? {
        guard questions.indices.contains(currentIndex),
              !questions[currentIndex].multiSelect,
              !draft.customOpen.contains(currentIndex) else { return nil }
        let answered = Set(draft.answers(for: questions).map(\.questionIndex))
        guard answered.contains(currentIndex) else { return nil }
        return ((currentIndex + 1)..<questions.count).first { !answered.contains($0) }
    }
}

/// Non-observed gesture tracking state for the question card fold so layout
/// passes and the pan recognizer read the live presented progress and travel
/// without causing extra SwiftUI invalidations.
private final class AidenQuestionCollapseGestureState {
    var presented: CGFloat = 0
    var travel: CGFloat = 0
    var isMidway: Bool { presented > 0.01 && presented < 0.99 }
}

private struct AidenQuestionCollapseLayout: Layout, Animatable {
    var progress: CGFloat
    var cap: CGFloat
    var gesture: AidenQuestionCollapseGestureState

    var animatableData: CGFloat {
        get { progress }
        set { progress = newValue }
    }

    private func heights(width: CGFloat?, _ subviews: Subviews) -> (full: CGFloat, bar: CGFloat) {
        let limit = max(cap, AidenQuestionCollapse.collapsedBarHeight)
        let full = min(subviews[0].sizeThatFits(ProposedViewSize(width: width, height: limit)).height, limit)
        let bar = subviews.count > 1
            ? max(subviews[1].sizeThatFits(ProposedViewSize(width: width, height: nil)).height, AidenQuestionCollapse.collapsedBarHeight)
            : full
        return (max(full, bar), bar)
    }

    func sizeThatFits(proposal: ProposedViewSize, subviews: Subviews, cache: inout ()) -> CGSize {
        guard let first = subviews.first else { return .zero }
        let (full, bar) = heights(width: proposal.width, subviews)
        let width = proposal.width ?? first.sizeThatFits(proposal).width
        let clamped = min(max(progress, 0), 1)
        return CGSize(width: width, height: max(full - clamped * (full - bar), bar))
    }

    func placeSubviews(in bounds: CGRect, proposal: ProposedViewSize, subviews: Subviews, cache: inout ()) {
        guard !subviews.isEmpty else { return }
        let (full, bar) = heights(width: bounds.width, subviews)
        gesture.travel = max(full - bar, 0)
        for (index, subview) in subviews.enumerated() {
            subview.place(
                at: bounds.origin,
                anchor: .topLeading,
                proposal: ProposedViewSize(width: bounds.width, height: index == 0 ? full : bar)
            )
        }
    }
}

private struct AidenQuestionCollapseFade: ViewModifier, Animatable {
    var progress: CGFloat
    var isBar: Bool
    var gesture: AidenQuestionCollapseGestureState?

    var animatableData: CGFloat {
        get { progress }
        set { progress = newValue }
    }

    static func opacity(progress: CGFloat, isBar: Bool) -> Double {
        let clamped = min(max(progress, 0), 1)
        let bar = Double(min(max((clamped - 0.2) / 0.6, 0), 1))
        return isBar ? bar : 1 - bar
    }

    func body(content: Content) -> some View {
        gesture?.presented = progress
        return content.opacity(Self.opacity(progress: progress, isBar: isBar))
    }
}

private enum AidenQuestionCollapsePhase: Equatable {
    case changed
    case ended
    case cancelled
}

/// Vertical drag on `AidenQuestionCard`: downward when open (and any nested
/// scroll view is at its top) to fold into the 44pt bar, upward when folded to
/// expand.
final class AidenQuestionCollapsePanRecognizer: UIPanGestureRecognizer {
    var isCollapsed = false
    var isMidway: () -> Bool = { false }
    private var start: CGPoint?
    private weak var touchedView: UIView?

    static func scrollViewIsAtTop(_ scroll: UIScrollView) -> Bool {
        guard scroll.contentSize.height > scroll.bounds.height + 1 else { return true }
        return scroll.contentOffset.y <= -scroll.adjustedContentInset.top + 0.5
    }

    static func shouldClaim(
        dx: CGFloat,
        dy: CGFloat,
        isCollapsed: Bool,
        isMidway: Bool,
        listAtTop: Bool
    ) -> Bool {
        let vertical = abs(dy) > abs(dx) * 1.2
        if isMidway { return vertical }
        if isCollapsed { return vertical && dy < 0 }
        return vertical && dy > 0 && listAtTop
    }

    override func touchesBegan(_ touches: Set<UITouch>, with event: UIEvent) {
        if start == nil, let touch = touches.first {
            start = touch.location(in: nil)
            touchedView = touch.view
        }
        super.touchesBegan(touches, with: event)
    }

    override func touchesMoved(_ touches: Set<UITouch>, with event: UIEvent) {
        if state == .possible, let start, let point = touches.first?.location(in: nil) {
            let dx = point.x - start.x
            let dy = point.y - start.y
            if hypot(dx, dy) > 4 {
                let claims = Self.shouldClaim(
                    dx: dx,
                    dy: dy,
                    isCollapsed: isCollapsed,
                    isMidway: isMidway(),
                    listAtTop: listUnderTouchIsAtTop
                )
                if !claims {
                    state = .failed
                    return
                }
            }
        }
        super.touchesMoved(touches, with: event)
    }

    var listUnderTouchIsAtTop: Bool {
        var candidate = touchedView
        while let current = candidate, current !== view {
            if let scroll = current as? UIScrollView, !Self.scrollViewIsAtTop(scroll) {
                return false
            }
            candidate = current.superview
        }
        return true
    }

    override func reset() {
        super.reset()
        start = nil
        touchedView = nil
    }

    override func shouldBeRequiredToFail(by other: UIGestureRecognizer) -> Bool {
        other is UIPanGestureRecognizer && other.view is UIScrollView
    }
}

private struct AidenQuestionCollapseGesture: UIGestureRecognizerRepresentable {
    var isCollapsed: Bool
    var gesture: AidenQuestionCollapseGestureState
    var onChange: (AidenQuestionCollapsePhase, CGFloat, CGFloat) -> Void

    final class Coordinator {
        var onChange: (AidenQuestionCollapsePhase, CGFloat, CGFloat) -> Void
        init(onChange: @escaping (AidenQuestionCollapsePhase, CGFloat, CGFloat) -> Void) {
            self.onChange = onChange
        }
    }

    func makeCoordinator(converter: CoordinateSpaceConverter) -> Coordinator {
        Coordinator(onChange: onChange)
    }

    func makeUIGestureRecognizer(context: Context) -> AidenQuestionCollapsePanRecognizer {
        let recognizer = AidenQuestionCollapsePanRecognizer(target: nil, action: nil)
        recognizer.isCollapsed = isCollapsed
        recognizer.isMidway = { [gesture] in gesture.isMidway }
        return recognizer
    }

    func updateUIGestureRecognizer(_ recognizer: AidenQuestionCollapsePanRecognizer, context: Context) {
        context.coordinator.onChange = onChange
        recognizer.isCollapsed = isCollapsed
        recognizer.isMidway = { [gesture] in gesture.isMidway }
    }

    func handleUIGestureRecognizerAction(_ recognizer: AidenQuestionCollapsePanRecognizer, context: Context) {
        let translation = recognizer.translation(in: recognizer.view).y
        let velocity = recognizer.velocity(in: recognizer.view).y
        switch recognizer.state {
        case .began, .changed: context.coordinator.onChange(.changed, translation, velocity)
        case .ended: context.coordinator.onChange(.ended, translation, velocity)
        case .cancelled, .failed: context.coordinator.onChange(.cancelled, translation, velocity)
        default: break
        }
    }
}

/// Scrolls overflowing content with subtle top/bottom edge fades while hugging
/// natural height when all items fit inside the card cap.
private struct AidenEdgeFadingScrollView<Content: View>: View {
    struct Edges: Equatable {
        var top = false
        var bottom = false
        var scrolls = false
    }

    @ViewBuilder let content: Content
    @State private var edges = Edges()

    var body: some View {
        ViewThatFits(in: .vertical) {
            content
            ScrollView {
                content
            }
            .scrollBounceBehavior(.basedOnSize)
            .onScrollGeometryChange(for: Edges.self) { geometry in
                let offset = geometry.contentOffset.y + geometry.contentInsets.top
                let range = geometry.contentSize.height - geometry.containerSize.height
                return Edges(top: offset > 1, bottom: range - offset > 1, scrolls: range > 1)
            } action: { _, next in
                let resolved = next.scrolls ? next : Edges()
                if edges != resolved { edges = resolved }
            }
            .mask {
                VStack(spacing: 0) {
                    LinearGradient(colors: [.clear, .black], startPoint: .top, endPoint: .bottom)
                        .frame(height: edges.top ? 18 : 0)
                    Rectangle()
                    LinearGradient(colors: [.black, .clear], startPoint: .top, endPoint: .bottom)
                        .frame(height: edges.bottom ? 18 : 0)
                }
            }
        }
    }
}

/// Interactive `ask_user_question` card. Each question offers its option list
/// plus a custom-answer field; a non-empty custom draft wins over selections.
/// Submit requires at least one addressed question; skipping the card resolves
/// the whole prompt as cancelled. Swiping down folds it into a calm 44pt bar
/// so the reader can check the transcript behind it without losing selections.
/// Shared with the Bot session chat (`AidenBotSessionChatView`).
struct AidenQuestionCard: View {
    @Environment(\.aidenPalette) private var palette
    @Environment(\.aidenReduceMotion) private var reduceMotion
    @Environment(\.dynamicTypeSize) private var dynamicTypeSize
    @Environment(\.aidenTabPresence) private var tabPresence
    @Environment(\.scenePhase) private var scenePhase
    @Environment(\.aidenRequestArrivalGuardEnabled) private var arrivalGuardEnabled
    @Environment(AidenHapticCenter.self) private var haptics: AidenHapticCenter?
    @FocusState private var customFieldFocused: Bool

    /// The workspace chat whose run the card can stop.
    var model: AidenChatViewModel? = nil
    let prompt: AidenPendingQuestion
    /// Stop for a conversation with no chat model behind the card, while it has
    /// a run to stop.
    var stop: AidenDockStop? = nil
    /// False while an answer cannot be sent. Leaves Stop and collapse interactive.
    var answersEnabled: Bool = true
    /// True when this question arrived live after the conversation was open.
    var guardArrival: Bool = false
    /// Inline error from a failed send so the person can retry right here.
    var inlineError: String? = nil
    /// Which decision button is currently in flight, showing a spinner on it alone.
    var pendingDecision: AidenQuestionPendingDecision? = nil
    /// True while voice dictation is active, cancelling single-select auto-advance.
    var isDictating: Bool = false
    /// Called when the person deliberately interacts with the question card.
    var onInspect: (() -> Void)? = nil
    let onSubmit: (AidenQuestionRespondRequest) -> Void

    @State private var draft: AidenQuestionComposerDraft
    @State private var slideForward = true
    @State private var isCollapsed = false
    @State private var collapseProgress: CGFloat = 0
    @State private var collapseDrag: (start: CGFloat, startedCollapsed: Bool, isPast: Bool)? = nil
    @State private var gestureState = AidenQuestionCollapseGestureState()
    @State private var arrivalGuard: AidenRequestArrivalGuard = .open
    @State private var autoAdvanceTask: Task<Void, Never>? = nil

    init(
        model: AidenChatViewModel? = nil,
        prompt: AidenPendingQuestion,
        stop: AidenDockStop? = nil,
        answersEnabled: Bool = true,
        guardArrival: Bool = false,
        inlineError: String? = nil,
        pendingDecision: AidenQuestionPendingDecision? = nil,
        isDictating: Bool = false,
        onInspect: (() -> Void)? = nil,
        onSubmit: @escaping (AidenQuestionRespondRequest) -> Void
    ) {
        self.model = model
        self.prompt = prompt
        self.stop = stop
        self.answersEnabled = answersEnabled
        self.guardArrival = guardArrival
        self.inlineError = inlineError
        self.pendingDecision = pendingDecision
        self.isDictating = isDictating
        self.onInspect = onInspect
        self.onSubmit = onSubmit
        // Callers key the card by prompt id, so a new prompt starts fresh.
        _draft = State(initialValue: AidenQuestionComposerDraft(questions: prompt.questions))
    }

    var stopButton: AidenChatStopButton? { model.map { AidenChatStopButton(model: $0) } }

    private var answers: [AidenQuestionAnswer] { draft.answers(for: prompt.questions) }

    private var cardHeightCap: CGFloat {
        dynamicTypeSize.isAccessibilitySize ? 540 : 360
    }

    private var hint: String {
        let recommended = !AidenQuestionAnswerDraft.recommendedSelections(for: prompt.questions).isEmpty
        switch (prompt.questions.count > 1, recommended) {
        case (true, true):
            return String(localized: "Recommended answers are already selected. Questions you leave blank are skipped.")
        case (true, false):
            return String(localized: "Answer what you can — unanswered questions are skipped.")
        case (false, true):
            return String(localized: "The recommended answer is already selected. Change it or type your own.")
        case (false, false):
            return String(localized: "Choose an option or type your own answer.")
        }
    }

    private func binding(for index: Int) -> Binding<String> {
        Binding(
            get: { draft.customAnswers[index] ?? "" },
            set: { value in
                cancelAutoAdvance()
                markInspected()
                draft.customAnswers[index] = value.isEmpty ? nil : value
            }
        )
    }

    private var questionTransition: AnyTransition {
        guard !reduceMotion else { return .opacity }
        let insertionOffset: CGFloat = slideForward ? 16 : -16
        return .asymmetric(
            insertion: .offset(x: insertionOffset).combined(with: .opacity),
            removal: .offset(x: -insertionOffset).combined(with: .opacity)
        )
    }

    private func markInspected() {
        arrivalGuard = arrivalGuard.step(.interacted(requestID: prompt.id))
        onInspect?()
    }

    private func cancelAutoAdvance() {
        autoAdvanceTask?.cancel()
        autoAdvanceTask = nil
    }

    private func move(to index: Int) {
        cancelAutoAdvance()
        markInspected()
        guard index != draft.activeIndex else { return }
        slideForward = index > draft.activeIndex
        withAidenMotion(.change, reduceMotion: reduceMotion) {
            draft.move(to: index, questions: prompt.questions)
        }
    }

    private func pickOption(_ optionLabel: String, at index: Int, question: AidenRemoteQuestion) {
        cancelAutoAdvance()
        markInspected()
        let before = draft.selections
        withAidenMotion(.fade, reduceMotion: reduceMotion) {
            draft.toggle(optionLabel, questions: prompt.questions)
        }
        guard draft.selections != before else { return }
        haptics?.play(.selection)

        guard !question.multiSelect,
              draft.selections[index]?.contains(optionLabel) == true,
              !isDictating,
              !AidenComposerAudioCaptureState.shared.isCapturing,
              pendingDecision == nil,
              let nextIndex = AidenQuestionAutoAdvance.nextUnansweredIndex(
                  after: index,
                  questions: prompt.questions,
                  draft: draft
              ) else { return }

        let delay = AidenQuestionAutoAdvance.delay(reduceMotion: reduceMotion)
        let promptID = prompt.id
        autoAdvanceTask = Task { @MainActor in
            do {
                try await Task.sleep(for: delay)
            } catch {
                return
            }
            guard !Task.isCancelled,
                  prompt.id == promptID,
                  draft.activeIndex == index,
                  !isCollapsed,
                  !isDictating,
                  !AidenComposerAudioCaptureState.shared.isCapturing,
                  tabPresence.isShowing,
                  UIApplication.shared.applicationState == .active,
                  pendingDecision == nil,
                  !draft.customOpen.contains(index),
                  draft.selections[index]?.contains(optionLabel) == true else { return }
            move(to: nextIndex)
        }
    }

    private func submit(_ request: AidenQuestionRespondRequest) {
        cancelAutoAdvance()
        if guardArrival && arrivalGuardEnabled && arrivalGuard.blocks(prompt.id, now: Date()) {
            return
        }
        onSubmit(request)
    }

    private func collapseDragged(phase: AidenQuestionCollapsePhase, translation: CGFloat, velocity: CGFloat) {
        switch phase {
        case .changed:
            cancelAutoAdvance()
            markInspected()
            if collapseDrag == nil {
                collapseDrag = (start: gestureState.presented, startedCollapsed: isCollapsed, isPast: false)
            }
            guard var current = collapseDrag else { return }
            let next = AidenQuestionCollapse.progress(
                start: current.start,
                translation: translation,
                travel: gestureState.travel
            )
            let past = AidenQuestionCollapse.isPast(next, startedCollapsed: current.startedCollapsed)
            if past != current.isPast {
                current.isPast = past
                collapseDrag = current
                haptics?.play(.tick)
            }
            var transaction = Transaction()
            transaction.disablesAnimations = true
            withTransaction(transaction) { collapseProgress = next }
        case .ended, .cancelled:
            guard let current = collapseDrag else { return }
            let collapsed = phase == .ended
                ? AidenQuestionCollapse.settlesCollapsed(
                    progress: collapseProgress,
                    velocity: velocity,
                    startedCollapsed: current.startedCollapsed
                )
                : current.startedCollapsed
            collapseDrag = nil
            settleCollapse(collapsed: collapsed, velocity: phase == .ended ? velocity : 0)
        }
    }

    private func settleCollapse(collapsed: Bool, velocity: CGFloat) {
        cancelAutoAdvance()
        markInspected()
        if collapsed {
            customFieldFocused = false
        }
        let target: CGFloat = collapsed ? 1 : 0
        if reduceMotion {
            var transaction = Transaction()
            transaction.disablesAnimations = true
            withTransaction(transaction) {
                collapseProgress = target
                isCollapsed = collapsed
            }
        } else {
            let animation = AidenQuestionCollapse.settleAnimation(
                from: gestureState.presented,
                to: target,
                velocity: velocity,
                travel: gestureState.travel,
                reduceMotion: false
            )
            withAnimation(animation) {
                collapseProgress = target
                isCollapsed = collapsed
            }
        }
        UIAccessibility.post(notification: .layoutChanged, argument: nil)
    }

    @ViewBuilder
    private var trailingStopControl: some View {
        if let stopButton {
            stopButton
                .environment(\.isEnabled, true)
        } else if let stop {
            // The card greys out while an answer is on its way. The run
            // can still be stopped, so Stop answers only to itself.
            AidenComposerStopButton(label: stop.label, isEnabled: stop.isEnabled, action: stop.action)
                .environment(\.isEnabled, true)
        }
    }

    var body: some View {
        AidenQuestionCollapseLayout(progress: collapseProgress, cap: cardHeightCap, gesture: gestureState) {
            openCard
                .modifier(AidenQuestionCollapseFade(progress: collapseProgress, isBar: false, gesture: gestureState))
                .allowsHitTesting(!isCollapsed)
                .accessibilityHidden(isCollapsed)

            collapsedBar
                .modifier(AidenQuestionCollapseFade(progress: collapseProgress, isBar: true))
                .allowsHitTesting(isCollapsed)
                .accessibilityHidden(!isCollapsed)
        }
        .clipped()
        .contentShape(Rectangle())
        .aidenComposerGlass()
        .gesture(AidenQuestionCollapseGesture(isCollapsed: isCollapsed, gesture: gestureState) { phase, translation, velocity in
            collapseDragged(phase: phase, translation: translation, velocity: velocity)
        })
        .accessibilityElement(children: .contain)
        .accessibilityLabel(String(localized: "Aiden needs your input"))
        .accessibilityIdentifier("aiden.question-card")
        .accessibilityAction(named: isCollapsed ? String(localized: "Expand") : String(localized: "Collapse")) {
            settleCollapse(collapsed: !isCollapsed, velocity: 0)
        }
        .accessibilityAction(.escape) {
            if !isCollapsed {
                settleCollapse(collapsed: true, velocity: 0)
            }
        }
        .onAppear {
            guard guardArrival && arrivalGuardEnabled else { return }
            arrivalGuard = arrivalGuard.step(.arrived(requestID: prompt.id, now: Date()))
        }
        .onChange(of: prompt.id) { _, newID in
            cancelAutoAdvance()
            collapseDrag = nil
            customFieldFocused = false
            var transaction = Transaction()
            transaction.disablesAnimations = true
            withTransaction(transaction) {
                isCollapsed = false
                collapseProgress = 0
                draft = AidenQuestionComposerDraft(questions: prompt.questions)
            }
            arrivalGuard = guardArrival && arrivalGuardEnabled
                ? .guarding(requestID: newID, until: Date().addingTimeInterval(AidenRequestArrivalGuard.window))
                : .open
        }
        .onChange(of: isDictating) { _, dictating in
            if dictating { cancelAutoAdvance() }
        }
        .onChange(of: pendingDecision) { _, decision in
            if decision != nil { cancelAutoAdvance() }
        }
        .onChange(of: tabPresence.isShowing) { _, showing in
            if !showing { cancelAutoAdvance() }
        }
        .onChange(of: scenePhase) { _, phase in
            if phase != .active { cancelAutoAdvance() }
        }
        .onDisappear {
            cancelAutoAdvance()
            collapseDrag = nil
            arrivalGuard = arrivalGuard.step(.left)
        }
    }

    private var openCard: some View {
        VStack(alignment: .leading, spacing: 0) {
            AidenEdgeFadingScrollView {
                VStack(alignment: .leading, spacing: AidenSpacing.m) {
                    if prompt.questions.count > 1 {
                        questionTabs
                    }

                    ForEach(Array(prompt.questions.enumerated()).filter { $0.offset == draft.activeIndex }, id: \.offset) { index, question in
                        questionBody(index: index, question: question)
                    }
                }
                .padding(AidenSpacing.m)
            }
            .layoutPriority(-1)

            if let inlineError, AidenRequestErrorLine.formatted(inlineError) != nil {
                AidenRequestErrorLine(message: inlineError)
                    .padding(.horizontal, AidenSpacing.m)
                    .padding(.bottom, AidenSpacing.xs)
                    .fixedSize(horizontal: false, vertical: true)
            }

            Divider()
                .opacity(0.4)
            // Skip and Send answer sit under the scroll area with higher vertical
            // priority, so a long question or AX5 text never pushes them out.
            actions
                .padding(.horizontal, AidenSpacing.m)
                .padding(.vertical, AidenSpacing.s)
                .fixedSize(horizontal: false, vertical: true)
                .disabled(!answersEnabled || pendingDecision != nil)
        }
        .overlay(alignment: .top) {
            Capsule()
                .fill(palette.secondary.opacity(0.32))
                .frame(width: 32, height: 3.5)
                .padding(.top, 5)
                .allowsHitTesting(false)
                .accessibilityHidden(true)
        }
    }

    private var collapsedBar: some View {
        let activeHeader = prompt.questions.indices.contains(draft.activeIndex)
            ? prompt.questions[draft.activeIndex].header
            : String(localized: "Question")
        let summary = AidenQuestionCollapse.collapsedSummary(questions: prompt.questions, draft: draft)
        return HStack(spacing: AidenSpacing.s) {
            Button {
                settleCollapse(collapsed: false, velocity: 0)
            } label: {
                Group {
                    if dynamicTypeSize.isAccessibilitySize {
                        HStack(alignment: .center, spacing: AidenSpacing.s) {
                            VStack(alignment: .leading, spacing: 2) {
                                Text(activeHeader)
                                    .aidenType(.footnote)
                                    .fontWeight(.semibold)
                                    .foregroundStyle(palette.foreground)
                                    .fixedSize(horizontal: false, vertical: true)
                                Text(summary)
                                    .aidenType(.footnote)
                                    .monospacedDigit()
                                    .foregroundStyle(palette.secondary)
                                    .fixedSize(horizontal: false, vertical: true)
                            }
                            Spacer(minLength: 0)
                            Image(systemName: "chevron.up")
                                .font(.caption.weight(.semibold))
                                .foregroundStyle(palette.secondary)
                                .accessibilityHidden(true)
                        }
                        .padding(.vertical, AidenSpacing.xs)
                    } else {
                        HStack(spacing: AidenSpacing.s) {
                            Text(activeHeader)
                                .aidenType(.footnote)
                                .fontWeight(.semibold)
                                .foregroundStyle(palette.foreground)
                                .lineLimit(1)
                            Spacer(minLength: 0)
                            Text(summary)
                                .aidenType(.footnote)
                                .monospacedDigit()
                                .foregroundStyle(palette.secondary)
                                .lineLimit(1)
                            Image(systemName: "chevron.up")
                                .font(.caption.weight(.semibold))
                                .foregroundStyle(palette.secondary)
                                .accessibilityHidden(true)
                        }
                    }
                }
                .padding(.horizontal, AidenSpacing.m)
                .frame(maxWidth: .infinity, minHeight: AidenQuestionCollapse.collapsedBarHeight, alignment: .leading)
                .contentShape(Rectangle())
            }
            .buttonStyle(.plain)
            .environment(\.isEnabled, true)
            .accessibilityLabel("\(activeHeader), \(summary)")
            .accessibilityHint(String(localized: "Shows the question"))
            .accessibilityIdentifier("aiden.question-card.expand")

            if stopButton != nil || stop != nil {
                trailingStopControl
                    .padding(.trailing, AidenSpacing.xs)
            }
        }
        .frame(minHeight: AidenQuestionCollapse.collapsedBarHeight)
    }

    @ViewBuilder
    private var questionTabs: some View {
        if dynamicTypeSize.isAccessibilitySize {
            VStack(alignment: .leading, spacing: AidenSpacing.xs) {
                ForEach(Array(prompt.questions.enumerated()), id: \.offset) { index, question in
                    Button { move(to: index) } label: {
                        Text("\(index + 1). \(question.header)")
                            .aidenType(.footnote)
                            .fontWeight(.semibold)
                            .foregroundStyle(index == draft.activeIndex ? palette.foreground : palette.secondary)
                            .fixedSize(horizontal: false, vertical: true)
                            .frame(maxWidth: .infinity, minHeight: AidenSettingsTokens.minimumHitSize, alignment: .leading)
                            .padding(.horizontal, AidenSpacing.m)
                            .padding(.vertical, AidenSpacing.xs)
                            .background(
                                index == draft.activeIndex ? palette.softFill : .clear,
                                in: RoundedRectangle(cornerRadius: AidenRadius.code, style: .continuous)
                            )
                    }
                    .buttonStyle(.plain)
                    .accessibilityAddTraits(index == draft.activeIndex ? .isSelected : [])
                    .accessibilityLabel("Question \(index + 1) of \(prompt.questions.count), \(question.header)")
                }
            }
        } else {
            ScrollView(.horizontal, showsIndicators: false) {
                HStack(spacing: AidenSpacing.xs) {
                    ForEach(Array(prompt.questions.enumerated()), id: \.offset) { index, question in
                        Button { move(to: index) } label: {
                            Text("\(index + 1). \(question.header)")
                                .aidenType(.footnote)
                                .fontWeight(.semibold)
                                .foregroundStyle(index == draft.activeIndex ? palette.foreground : palette.secondary)
                                .padding(.horizontal, AidenSpacing.m)
                                .frame(minHeight: AidenSettingsTokens.minimumHitSize)
                                .background(
                                    index == draft.activeIndex ? palette.softFill : .clear,
                                    in: RoundedRectangle(cornerRadius: AidenRadius.code, style: .continuous)
                                )
                        }
                        .buttonStyle(.plain)
                        .accessibilityAddTraits(index == draft.activeIndex ? .isSelected : [])
                        .accessibilityLabel("Question \(index + 1) of \(prompt.questions.count), \(question.header)")
                    }
                }
            }
        }
    }

    private func questionBody(index: Int, question: AidenRemoteQuestion) -> some View {
        VStack(alignment: .leading, spacing: AidenSpacing.s) {
            HStack(alignment: .top, spacing: AidenSpacing.s) {
                VStack(alignment: .leading, spacing: AidenSpacing.xs) {
                    Text(question.question)
                        .aidenType(.rowTitle)
                        .fontWeight(.semibold)
                        .foregroundStyle(palette.foreground)
                        .fixedSize(horizontal: false, vertical: true)
                        .accessibilityAddTraits(.isHeader)
                        .accessibilityAction(named: String(localized: "Collapse")) {
                            settleCollapse(collapsed: true, velocity: 0)
                        }

                    HStack(spacing: AidenSpacing.xs) {
                        Text(question.header)
                        if question.multiSelect {
                            Text("· Select all that apply")
                        }
                    }
                    .aidenType(.footnote)
                    .foregroundStyle(palette.secondary)
                    .accessibilityHidden(!question.multiSelect)

                    Text(hint)
                        .aidenType(.footnote)
                        .foregroundStyle(palette.secondary)
                        .fixedSize(horizontal: false, vertical: true)
                }
                Spacer(minLength: 0)
                trailingStopControl
            }

            ForEach(question.options, id: \.label) { option in
                let selected = draft.selections[index]?.contains(option.label) == true
                let label = AidenQuestionAnswerDraft.recommendedLabel(option.label)
                let detailText: String = {
                    if label.recommended {
                        return option.description.isEmpty
                            ? String(localized: "Recommended")
                            : String(localized: "Recommended · \(option.description)")
                    }
                    return option.description
                }()
                Button {
                    pickOption(option.label, at: index, question: question)
                } label: {
                    HStack(alignment: .center, spacing: AidenSpacing.m) {
                        if question.multiSelect {
                            Image(systemName: selected ? "checkmark.square.fill" : "square")
                                .aidenType(.rowTitle)
                                .foregroundStyle(selected ? palette.foreground : palette.secondary)
                                .accessibilityHidden(true)
                        }
                        VStack(alignment: .leading, spacing: 2) {
                            Text(label.text)
                                .aidenType(.rowTitle)
                                .fontWeight(selected ? .semibold : .regular)
                                .foregroundStyle(palette.foreground)
                            if !detailText.isEmpty {
                                Text(detailText)
                                    .aidenType(.footnote)
                                    .foregroundStyle(palette.secondary)
                                    .fixedSize(horizontal: false, vertical: true)
                            }
                        }
                        Spacer(minLength: 0)
                        if !question.multiSelect {
                            Image(systemName: "checkmark")
                                .aidenType(.control)
                                .fontWeight(.semibold)
                                .foregroundStyle(palette.foreground)
                                .opacity(selected ? 1 : 0)
                                .accessibilityHidden(true)
                        }
                    }
                    .padding(.horizontal, AidenSpacing.m)
                    .padding(.vertical, AidenSpacing.s)
                    .frame(maxWidth: .infinity, minHeight: 56, alignment: .leading)
                    .background(
                        selected ? palette.softFill : .clear,
                        in: RoundedRectangle(cornerRadius: AidenRadius.control, style: .continuous)
                    )
                    .contentShape(RoundedRectangle(cornerRadius: AidenRadius.control, style: .continuous))
                }
                .buttonStyle(.plain)
                .accessibilityLabel(label.recommended
                    ? String(localized: "\(label.text), recommended")
                    : label.text)
                .accessibilityValue(selected
                    ? String(localized: "Selected")
                    : String(localized: "Not selected"))
                .accessibilityHint(option.description)
                .accessibilityAddTraits(selected ? .isSelected : [])
            }

            if draft.customOpen.contains(index) {
                TextField(
                    String(localized: "Type your own answer"),
                    text: binding(for: index),
                    axis: .vertical
                )
                    .focused($customFieldFocused)
                    .aidenType(.control)
                    .lineLimit(1...4)
                    .padding(.horizontal, AidenSpacing.m)
                    .padding(.vertical, AidenSpacing.s)
                    .frame(minHeight: AidenSettingsTokens.minimumHitSize)
                    .background(palette.canvas, in: RoundedRectangle(cornerRadius: AidenRadius.control, style: .continuous))
                    .accessibilityLabel(String(localized: "Custom answer"))
                    .accessibilityHint(String(localized: "Overrides the selected options for this question"))
            } else {
                Button {
                    cancelAutoAdvance()
                    markInspected()
                    draft.customOpen.insert(index)
                } label: {
                    Text("Type your own answer")
                        .aidenType(.control)
                        .foregroundStyle(palette.secondary)
                        .frame(maxWidth: .infinity, minHeight: AidenSettingsTokens.minimumHitSize, alignment: .leading)
                        .padding(.horizontal, AidenSpacing.m)
                        .contentShape(Rectangle())
                }
                .buttonStyle(.plain)
                .accessibilityHint(String(localized: "Shows a field for a custom answer"))
            }
        }
        .id(index)
        .transition(questionTransition)
        .accessibilityElement(children: .contain)
    }

    @ViewBuilder
    private var actions: some View {
        if !prompt.canRespond {
            Label("This paired device cannot respond to prompts.", systemImage: "lock.fill")
                .aidenType(.footnote)
                .foregroundStyle(palette.secondary)
        } else {
            let isLast = draft.activeIndex >= prompt.questions.count - 1
            let primaryTitle = isLast ? String(localized: "Send answer") : String(localized: "Next")
            let layout = dynamicTypeSize.isAccessibilitySize
                ? AnyLayout(VStackLayout(spacing: AidenSpacing.s))
                : AnyLayout(HStackLayout(spacing: AidenSpacing.s))
            layout {
                Button {
                    submit(AidenQuestionRespondRequest(cancelled: true, answers: []))
                } label: {
                    AidenDecisionButtonLabel(title: String(localized: "Skip"), isPending: pendingDecision == .skip)
                }
                .buttonStyle(AidenCapsuleButtonStyle(kind: .soft, fullWidth: true))
                .accessibilityLabel(String(localized: "Skip"))
                .accessibilityValue(pendingDecision == .skip ? String(localized: "Sending") : "")
                .accessibilityHint(String(localized: "Dismisses the prompt without answers"))

                Button {
                    if !isLast {
                        move(to: draft.activeIndex + 1)
                    } else {
                        submit(AidenQuestionRespondRequest(cancelled: false, answers: answers))
                    }
                } label: {
                    AidenDecisionButtonLabel(
                        title: primaryTitle,
                        isPending: isLast && pendingDecision == .submit
                    )
                }
                .buttonStyle(AidenCapsuleButtonStyle(kind: .primary, fullWidth: true))
                .disabled(isLast && answers.isEmpty)
                .accessibilityLabel(primaryTitle)
                .accessibilityValue(isLast && pendingDecision == .submit ? String(localized: "Sending") : "")
                .accessibilityHint(!isLast
                    ? String(localized: "Moves to the next question and keeps your answers")
                    : answers.isEmpty
                    ? String(localized: "Select an option or type an answer first")
                    : String(localized: "Sends your answers to your computer"))
            }
        }
    }
}

struct AidenNativeAppControlPanel: View {
    @Environment(\.aidenPalette) private var palette
    let panel: AidenAppControlPanel
    let available: Bool
    var cache: AidenAppControlCache? = nil
    let load: ((AidenAppControlPanel) async throws -> AidenAppControlSnapshot)?
    let apply: ((AidenAppControlPanel, AidenAppControlOperation) async throws -> AidenAppControlReceipt)?
    @State private var machine = AidenAppControlPanelMachine()
    private var snapshot: AidenAppControlSnapshot? { if let cache { return cache.snapshots[panel.id] }; return machine.snapshot }
    var body: some View {
        VStack(alignment: .leading, spacing: 12) {
            Text(snapshot?.title ?? "Aiden settings").font(.headline)
            Text("Paired computer · These controls change the serving app, not this phone.").font(.caption).foregroundStyle(palette.secondary)
            if available, let snapshot {
                ForEach(snapshot.rows) { row in
                    VStack(alignment: .leading, spacing: 4) {
                        if let options = row.options {
                            Picker(row.label, selection: Binding(get: { row.value.label }, set: { propose(row, .text($0)) })) {
                                ForEach(options, id: \.value) { Text($0.label).tag($0.value) }
                            }.disabled(!machine.canInteract || row.disabledReason != nil || snapshot.policy == "disabled")
                        } else if case .boolean(let flag) = row.value {
                            Toggle(row.label, isOn: Binding(get: { flag }, set: { propose(row, .boolean($0)) }))
                                .aidenSwitchStyle()
                                .disabled(!machine.canInteract || row.disabledReason != nil || snapshot.policy == "disabled")
                        }
                        Text(row.description).font(.caption).foregroundStyle(palette.secondary)
                        Text(row.scope).font(.caption2).foregroundStyle(palette.secondary)
                        if let reason = row.disabledReason { Text(reason).font(.caption).foregroundStyle(palette.secondary) }
                    }
                }
            } else { Text(panel.fallback).font(.subheadline) }
            if !machine.status.isEmpty { Text(machine.status).font(.caption).accessibilityAddTraits(.updatesFrequently) }
            HStack(spacing: AidenSpacing.s) {
                Button("Refresh") { Task { await dispatch(.refreshRequested) } }
                    .buttonStyle(AidenCapsuleButtonStyle(kind: .soft))
                    .disabled(machine.isPending || !available)
                if machine.retryOperation != nil {
                    Button("Check change") { Task { await dispatch(.checkChangeRequested) } }
                        .buttonStyle(AidenCapsuleButtonStyle(kind: .primary))
                        .disabled(machine.isPending || !available)
                }
            }
        }
        .padding(14).frame(maxWidth: .infinity, alignment: .leading)
        .background(palette.raised, in: RoundedRectangle(cornerRadius: 16, style: .continuous))
        .task(id: available) { await dispatch(.availabilityChanged(available, cachedSnapshot: cache?.snapshots[panel.id])) }
        .onDisappear { _ = machine.handle(.disappeared); cache?.remove(panel) }
        .confirmationDialog(
            "Change this preference on the paired computer?",
            isPresented: Binding(
                get: { machine.confirmation != nil },
                set: { if !$0 { _ = machine.handle(.confirmationDismissed) } }
            ),
            titleVisibility: .visible
        ) {
            Button("Apply change") { Task { await dispatch(.applyConfirmed) } }
            Button("Cancel", role: .cancel) { _ = machine.handle(.confirmationDismissed) }
        } message: { Text(snapshot?.rows.first { $0.id == machine.confirmation?.control }?.scope ?? "Paired computer") }
    }
    private func propose(_ row: AidenAppControlRow, _ value: AidenAppControlValue) {
        guard !machine.isPending, row.disabledReason == nil, value != row.value else { return }
        _ = machine.handle(.proposed(AidenAppControlOperation(
            control: row.id,
            value: value,
            expectedRevision: row.revision,
            operationId: UUID().uuidString
        )))
    }
    @MainActor private func dispatch(_ event: AidenAppControlPanelMachine.Event) async {
        let effects = machine.handle(event)
        for effect in effects {
            switch effect {
            case .clearCache:
                cache?.remove(panel)
            case .load(let token):
                await runLoad(token: token)
            case .apply(let operation, let token):
                await runApply(operation: operation, token: token)
            }
        }
    }
    @MainActor private func runLoad(token: AidenAppControlPanelMachine.Token) async {
        guard available, let load else {
            _ = machine.handle(.loadCancelled(token: token))
            return
        }
        do {
            let value = try await load(panel)
            _ = machine.handle(.loaded(token: token, value))
        } catch is CancellationError {
            _ = machine.handle(.loadCancelled(token: token))
        } catch {
            _ = machine.handle(.loadFailed(
                token: token,
                message: "Current settings are unavailable. Reconnect, or turn on paired chat controls in Aiden Agent on your computer."
            ))
        }
    }
    @MainActor private func runApply(operation: AidenAppControlOperation, token: AidenAppControlPanelMachine.Token) async {
        guard available, let apply else {
            _ = machine.handle(.applyCancelled(token: token))
            return
        }
        do {
            let receipt = try await apply(panel, operation)
            await dispatch(.applied(token: token, receipt))
        } catch is CancellationError {
            _ = machine.handle(.applyCancelled(token: token))
        } catch {
            _ = machine.handle(.applyFailed(
                token: token,
                message: "The change could not be confirmed. Check the change after reconnecting."
            ))
        }
    }
}

struct AidenAppProposalCard: View {
    @Environment(\.aidenPalette) private var palette
    let proposal: AidenAppProposalRef
    let available: Bool
    var canRespond: Bool = true
    var cache: AidenAppProposalCache? = nil
    let load: ((AidenAppProposalRef) async throws -> AidenAppProposalView)?
    let respond: ((AidenAppProposalRef, AidenAppProposalDecision) async throws -> AidenAppProposalView)?

    @State private var machine = AidenAppProposalCardMachine()

    private var view: AidenAppProposalView? {
        if let cache { return cache.views[proposal.id] }
        return machine.view
    }

    private var activeScope: AidenAppProposalScopeOption? {
        guard let view else { return nil }
        return AidenAppProposalCardMachine.activeScope(for: view, selectedScopeId: machine.selectedScopeId)
    }

    private static func defaultOutcomeLabel(for status: String) -> String {
        switch status {
        case "approved": return "Applied."
        case "declined": return "Declined."
        case "cancelled": return "Cancelled."
        case "failed": return "Failed."
        default: return "Updated."
        }
    }

    var body: some View {
        VStack(alignment: .leading, spacing: 10) {
            if let view {
                if view.status != "pending" {
                    HStack(alignment: .firstTextBaseline, spacing: 8) {
                        Text(view.title).font(.subheadline.weight(.semibold))
                        Text(view.outcomeMessage ?? Self.defaultOutcomeLabel(for: view.status))
                            .font(.caption)
                            .foregroundStyle(palette.secondary)
                    }
                } else {
                    VStack(alignment: .leading, spacing: 2) {
                        Text(view.title).font(.headline)
                        Text(view.summary).font(.caption).foregroundStyle(palette.secondary)
                    }

                    if let warnings = view.warnings, !warnings.isEmpty {
                        VStack(alignment: .leading, spacing: 4) {
                            ForEach(warnings.indices, id: \.self) { idx in
                                Text(warnings[idx]).font(.caption).foregroundStyle(palette.secondary)
                            }
                        }
                        .padding(8)
                        .frame(maxWidth: .infinity, alignment: .leading)
                        .background(palette.canvas, in: RoundedRectangle(cornerRadius: 10, style: .continuous))
                    }

                    if !view.details.isEmpty {
                        VStack(alignment: .leading, spacing: 6) {
                            ForEach(view.details.indices, id: \.self) { idx in
                                let row = view.details[idx]
                                if row.multiline == true {
                                    VStack(alignment: .leading, spacing: 2) {
                                        Text(row.label).font(.caption).foregroundStyle(palette.secondary)
                                        ScrollView {
                                            Text(row.value)
                                                .font(row.monospace == true ? .caption.monospaced() : .caption)
                                                .frame(maxWidth: .infinity, alignment: .leading)
                                        }
                                        .frame(maxHeight: 140)
                                        .padding(8)
                                        .background(palette.canvas, in: RoundedRectangle(cornerRadius: 8, style: .continuous))
                                    }
                                } else {
                                    HStack(alignment: .firstTextBaseline, spacing: 8) {
                                        Text(row.label).font(.caption).foregroundStyle(palette.secondary)
                                        Spacer(minLength: 8)
                                        Text(row.value)
                                            .font(row.monospace == true ? .caption.monospaced() : .caption)
                                            .fixedSize(horizontal: false, vertical: true)
                                            .multilineTextAlignment(.trailing)
                                    }
                                }
                            }
                        }
                    }

                    if !canRespond {
                        Text("This device can view proposals only.")
                            .font(.caption)
                            .foregroundStyle(palette.secondary)
                    } else if view.remoteSupported != true {
                        Text("Finish on your computer.")
                            .font(.caption)
                            .foregroundStyle(palette.secondary)
                        HStack(spacing: AidenSpacing.s) {
                            Button("Decline", role: .destructive) {
                                Task { await dispatch(.submitRequested(decision: "decline", canRespond: canRespond)) }
                            }
                            .buttonStyle(AidenCapsuleButtonStyle(kind: .softDanger))
                            .disabled(!machine.canInteract || !available)
                        }
                    } else {
                        if let options = view.scopeOptions, !options.isEmpty {
                            Picker("Scope", selection: Binding(
                                get: { activeScope?.id ?? options[0].id },
                                set: { _ = machine.handle(.scopeSelected($0)) }
                            )) {
                                ForEach(options) { option in
                                    Text(option.label).tag(option.id)
                                }
                            }
                            .disabled(!machine.canInteract)
                            if let desc = activeScope?.description, !desc.isEmpty {
                                Text(desc).font(.caption2).foregroundStyle(palette.secondary)
                            }
                        }

                        if let fields = view.secretFields, !fields.isEmpty {
                            VStack(alignment: .leading, spacing: 8) {
                                ForEach(fields) { field in
                                    VStack(alignment: .leading, spacing: 3) {
                                        Text(field.label).font(.caption.weight(.medium))
                                        SecureField(
                                            field.placeholder ?? field.label,
                                            text: Binding(
                                                get: { machine.secretValues[field.key] ?? "" },
                                                set: { _ = machine.handle(.secretChanged(key: field.key, value: $0)) }
                                            )
                                        )
                                        .textFieldStyle(.roundedBorder)
                                        .textInputAutocapitalization(.never)
                                        .autocorrectionDisabled()
                                        .disabled(!machine.canInteract)
                                        if let desc = field.description, !desc.isEmpty {
                                            Text(desc).font(.caption2).foregroundStyle(palette.secondary)
                                        }
                                    }
                                }
                            }
                        }

                        HStack(spacing: AidenSpacing.s) {
                            Button("Decline", role: .cancel) {
                                Task { await dispatch(.submitRequested(decision: "decline", canRespond: canRespond)) }
                            }
                            .buttonStyle(AidenCapsuleButtonStyle(kind: .soft, fullWidth: true))
                            .disabled(!machine.canInteract || !available)

                            Button(view.approveLabel ?? "Approve") {
                                Task { await dispatch(.submitRequested(decision: "approve", canRespond: canRespond)) }
                            }
                            .buttonStyle(AidenCapsuleButtonStyle(kind: .primary, fullWidth: true))
                            .disabled(!machine.canInteract || !available)
                        }
                    }
                }
            } else {
                Text(proposal.title).font(.subheadline.weight(.semibold))
                Text(available ? proposal.summary : proposal.fallback)
                    .font(.caption)
                    .foregroundStyle(palette.secondary)
            }

            if !machine.errorMessage.isEmpty {
                Text(machine.errorMessage).font(.caption).foregroundStyle(palette.dangerText)
            }
        }
        .padding(14)
        .frame(maxWidth: .infinity, alignment: .leading)
        .background(palette.raised, in: RoundedRectangle(cornerRadius: 16, style: .continuous))
        .task(id: "\(proposal.id):\(available)") {
            await dispatch(.availabilityChanged(available, cachedView: cache?.views[proposal.id]))
        }
        .onChange(of: cache?.views[proposal.id], initial: true) { _, updated in
            if let updated {
                _ = machine.handle(.externalViewChanged(updated))
            }
        }
        .onDisappear {
            _ = machine.handle(.disappeared)
            cache?.remove(proposal)
        }
    }

    @MainActor private func dispatch(_ event: AidenAppProposalCardMachine.Event) async {
        let effects = machine.handle(event)
        for effect in effects {
            switch effect {
            case .clearCache:
                cache?.remove(proposal)
            case .load(let token):
                await runLoad(token: token)
            case .submit(let payload, let token):
                await runSubmit(payload: payload, token: token)
            }
        }
    }

    @MainActor private func runLoad(token: AidenAppProposalCardMachine.Token) async {
        guard available, let load else {
            _ = machine.handle(.loadCancelled(token: token))
            return
        }
        do {
            let loaded = try await load(proposal)
            _ = machine.handle(.loaded(token: token, loaded))
        } catch is CancellationError {
            _ = machine.handle(.loadCancelled(token: token))
        } catch {
            _ = machine.handle(.loadFailed(token: token, message: "Could not load proposal."))
        }
    }

    @MainActor private func runSubmit(payload: AidenAppProposalDecision, token: AidenAppProposalCardMachine.Token) async {
        guard available, canRespond, let respond else {
            _ = machine.handle(.submitCancelled(token: token))
            return
        }
        do {
            let updated = try await respond(proposal, payload)
            _ = machine.handle(.submitted(token: token, updated))
        } catch is CancellationError {
            _ = machine.handle(.submitCancelled(token: token))
        } catch {
            _ = machine.handle(.submitFailed(token: token, message: error.localizedDescription))
        }
    }
}
