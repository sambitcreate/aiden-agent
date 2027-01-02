import SwiftUI
import UIKit

/// Pure presentation for the live transcript's steady bottom working line.
/// When the person taps Stop (`isStopping`), the line immediately switches to
/// `"Stopping…"` with a still mark and paused shimmer.
struct AidenLiveWorkingAnchorPresentation: Equatable, Sendable {
    let label: String
    let mark: AidenActivityMarkKind
    let isMarkActive: Bool
    let pausesShimmer: Bool

    static func resolve(
        isStopping: Bool,
        isWaitingForNetwork: Bool,
        streamState: AidenStreamState?,
        runningToolName: String?,
        hasLiveText: Bool
    ) -> Self {
        if isStopping {
            return Self(
                label: String(localized: "Stopping…"),
                mark: .triStep,
                isMarkActive: false,
                pausesShimmer: true
            )
        }
        if isWaitingForNetwork {
            return Self(
                label: String(localized: "Waiting for network"),
                mark: .glance,
                isMarkActive: false,
                pausesShimmer: true
            )
        }
        let activity = AidenActivityMarkKind.liveResponse(
            streamState: streamState,
            runningToolName: runningToolName,
            hasLiveText: hasLiveText
        )
        return Self(
            label: activity.label,
            mark: activity.mark,
            isMarkActive: true,
            pausesShimmer: false
        )
    }
}

/// Tracks which approval in `AidenLiveResponseView` was already present on open,
/// which approval the person attempted to answer (preserved across the transient
/// `pendingApproval = nil` window while `respondToApproval` is in flight so a
/// restored failed approval still shows its inline error), and which specific
/// button/decision is currently sending.
struct AidenLiveApprovalFeedbackState: Equatable, Sendable {
    private(set) var hasCapturedInitial = false
    private(set) var initialApprovalID: String?
    private(set) var liveArrivedIDs: Set<String> = []
    private(set) var attemptedApprovalID: String?
    var pendingTypedButton: AidenApprovalCardButton?
    var pendingLegacyDecision: AidenApprovalDecision?

    mutating func onAppear(currentApprovalID: String?, isStreaming: Bool) {
        guard !hasCapturedInitial else { return }
        hasCapturedInitial = true
        initialApprovalID = currentApprovalID
        _ = isStreaming
    }

    mutating func approvalIDChanged(to newID: String?, isStreaming: Bool) {
        guard let newID else {
            // Transient `nil` while `respondToApproval` is in flight keeps
            // `attemptedApprovalID` so restoring the same approval on failure
            // still surfaces `inlineError`.
            return
        }
        if !hasCapturedInitial {
            hasCapturedInitial = true
            initialApprovalID = newID
        } else if !isStreaming && initialApprovalID == nil && !liveArrivedIDs.contains(newID) {
            // Snapshot loaded a pre-existing approval before streaming began.
            initialApprovalID = newID
        } else if newID != initialApprovalID {
            liveArrivedIDs.insert(newID)
        }
        if attemptedApprovalID != newID {
            attemptedApprovalID = nil
            pendingTypedButton = nil
            pendingLegacyDecision = nil
        }
    }

    mutating func recordTypedAttempt(approvalID: String, button: AidenApprovalCardButton) {
        attemptedApprovalID = approvalID
        pendingTypedButton = button
        pendingLegacyDecision = nil
    }

    mutating func recordLegacyAttempt(approvalID: String, decision: AidenApprovalDecision) {
        attemptedApprovalID = approvalID
        pendingLegacyDecision = decision
        pendingTypedButton = nil
    }

    mutating func respondingChanged(isResponding: Bool) {
        guard !isResponding else { return }
        pendingTypedButton = nil
        pendingLegacyDecision = nil
    }

    mutating func streamingEnded() {
        attemptedApprovalID = nil
        pendingTypedButton = nil
        pendingLegacyDecision = nil
    }

    func shouldGuardArrival(for approvalID: String) -> Bool {
        liveArrivedIDs.contains(approvalID)
    }

    func inlineError(for approvalID: String, presentedError: String?) -> String? {
        attemptedApprovalID == approvalID ? presentedError : nil
    }
}

/// Calm bottom working anchor matching `AidenMessageFooter.minimumHeight` so
/// settling never jumps. Pairs a baseline-aligned `AidenActivityMark`, the
/// current phase, and a visibility-gated tabular elapsed counter.
struct AidenLiveWorkingAnchor: View {
    @Environment(\.aidenPalette) private var palette
    @Environment(\.aidenTabPresence) private var tabPresence
    @Environment(\.scenePhase) private var scenePhase
    @State private var isMounted = true
    @State private var isScrollVisible = true

    @ScaledMetric(relativeTo: .subheadline) private var markSize: CGFloat = 16
    @ScaledMetric(relativeTo: .subheadline) private var capHeight: CGFloat = 10

    let presentation: AidenLiveWorkingAnchorPresentation
    let start: Date?

    private var shouldTickElapsed: Bool {
        start != nil
            && presentation.isMarkActive
            && tabPresence.isShowing
            && scenePhase == .active
            && isMounted
            && isScrollVisible
    }

    var body: some View {
        HStack(alignment: .firstTextBaseline, spacing: AidenSpacing.s) {
            AidenActivityMark(
                mark: presentation.mark,
                size: markSize,
                active: presentation.isMarkActive,
                color: palette.secondary
            )
            .alignmentGuide(.firstTextBaseline) { $0[VerticalAlignment.center] + capHeight / 2 }

            Text(presentation.label)
                .fontWeight(.medium)
                .foregroundStyle(palette.secondary)
                .contentTransition(.opacity)
                .aidenAnimation(.fade, value: presentation.label)

            if let start, !presentation.pausesShimmer {
                Text("·")
                    .foregroundStyle(palette.secondary)
                    .accessibilityHidden(true)

                elapsedText(start: start)
            }

            Spacer(minLength: 0)
        }
        .aidenType(.footnote)
        .frame(minHeight: AidenMessageFooter.minimumHeight)
        .accessibilityElement(children: .combine)
        .accessibilityIdentifier("aiden.live.workingFor")
        .onScrollVisibilityChange(threshold: 0.01) { visible in
            if isScrollVisible != visible { isScrollVisible = visible }
        }
        .onAppear { isMounted = true }
        .onDisappear { isMounted = false }
    }

    @ViewBuilder
    private func elapsedText(start: Date) -> some View {
        if shouldTickElapsed {
            TimelineView(.periodic(from: start, by: 1)) { context in
                let formatted = AidenTurnElapsed.format(context.date.timeIntervalSince(start))
                Text(verbatim: formatted)
                    .monospacedDigit()
                    .foregroundStyle(palette.secondary)
                    .aidenValueTransition()
                    .aidenAnimation(.fade, value: formatted)
            }
        } else {
            Text(verbatim: AidenTurnElapsed.format(Date().timeIntervalSince(start)))
                .monospacedDigit()
                .foregroundStyle(palette.secondary)
        }
    }
}

struct AidenLiveResponseView: View {
    @Environment(\.aidenPalette) private var palette
    @Environment(\.aidenReduceMotion) private var reduceMotion
    @Bindable var model: AidenChatViewModel
    let presentationStyle: AidenChatPresentationStyle
    /// Explicit override for immediate `"Stopping…"` presentation; defaults to
    /// `false` and ORs with `model.isStopping`.
    var isStopping: Bool = false

    @State private var approvalFeedback = AidenLiveApprovalFeedbackState()

    private var effectiveIsStopping: Bool {
        isStopping || model.isStopping
    }

    /// Plays a browser recording while the Mac serves them (revision 46).
    private var liveRecordingLoader: ((AidenBrowserRecordingRecap) async -> AidenBrowserRecordingLoad)? {
        guard model.supportsBrowserRecordings else { return nil }
        let model = model
        return { recording in await model.browserRecording(recording) }
    }

    private var botReply: AidenBotReplyProjection? {
        guard presentationStyle == .botMessages else { return nil }
        return AidenBotReplyProjection.resolve(
            text: model.liveText,
            timeline: model.activityTimeline,
            isActive: model.isStreaming
        )
    }

    private var reasoningActive: Bool {
        guard model.isStreaming && !effectiveIsStopping else { return false }
        if AidenAgentActivityPresentation.hasActiveThinkingStep(model.activityTimeline) {
            return true
        }
        return model.activityTimeline == nil && model.liveText.isEmpty
    }

    private var visibleActivitySteps: [AidenAgentStep] {
        guard let timeline = model.activityTimeline else { return [] }
        return AidenAgentActivityPresentation.activitySteps(
            timeline,
            reasoningVisible: !model.reasoning.isEmpty
        )
    }

    private var visualizingLabel: String? {
        guard model.isLiveReplyUnsettled && !effectiveIsStopping else { return nil }
        return AidenAgentActivityPresentation.visualizingLabel(model.activityTimeline)
    }

    private var chronologicalRows: [AidenChronologicalRow]? {
        guard presentationStyle != .botMessages else { return nil }
        return AidenChronologicalProjection.rows(
            text: model.liveText,
            reasoning: model.reasoning,
            timeline: model.activityTimeline,
            imageSlots: imageGenerationItems.map(\.id)
        )
    }

    /// The live reply's image placeholders; each sits beneath its step when the
    /// transcript is chronological, like the image it becomes.
    private var imageGenerationItems: [AidenImageGenerationPlaceholderItem] {
        guard model.isLiveReplyUnsettled else { return [] }
        return AidenImageGenerationPlaceholderState.items(model.activityTimeline)
    }

    private var workingAnchorPresentation: AidenLiveWorkingAnchorPresentation {
        AidenLiveWorkingAnchorPresentation.resolve(
            isStopping: effectiveIsStopping,
            isWaitingForNetwork: model.isWaitingForNetwork,
            streamState: model.streamState,
            runningToolName: model.tools.last(where: { $0.status == nil })?.name,
            hasLiveText: !model.liveText.isEmpty
        )
    }

    private func shouldGuardApproval(_ approvalID: String) -> Bool {
        approvalFeedback.shouldGuardArrival(for: approvalID)
    }

    var body: some View {
        // Each projection walks the whole live transcript, so evaluate them
        // once per render rather than once per reference.
        let botReply = botReply
        let chronologicalRows = chronologicalRows
        let visibleText = botReply?.finalText ?? model.liveText
        let visibleActivitySteps = chronologicalRows == nil ? visibleActivitySteps : []
        let workingAnchor = workingAnchorPresentation
        // Laid out like a settled message: content, then, while the run goes
        // on, a calm bottom working anchor at the footer's height. A settled
        // message hides its footer until tapped, so the row folds away when
        // the run ends and the hand-off to the settled reply doesn't move it.
        VStack(alignment: .leading, spacing: 2) {
            content(
                botReply: botReply,
                chronologicalRows: chronologicalRows,
                visibleText: visibleText,
                visibleActivitySteps: visibleActivitySteps,
                workingAnchor: workingAnchor
            )
            if model.isStreaming {
                AidenLiveWorkingAnchor(
                    presentation: workingAnchor,
                    start: AidenTurnElapsed.liveStart(
                        timeline: model.activityTimeline,
                        messages: model.chat.messages
                    )
                )
                .transition(.opacity)
            }
        }
        .frame(maxWidth: .infinity, alignment: .leading)
        // A short fade the bottom scroll anchor follows, so settling never jumps.
        .aidenAnimation(.fade, value: model.isStreaming)
        .onAppear {
            approvalFeedback.onAppear(currentApprovalID: model.pendingApproval?.id, isStreaming: model.isStreaming)
        }
        .onChange(of: model.isRespondingToApproval) { _, responding in
            approvalFeedback.respondingChanged(isResponding: responding)
        }
        .onChange(of: model.pendingApproval?.id) { _, newID in
            approvalFeedback.approvalIDChanged(to: newID, isStreaming: model.isStreaming)
        }
        .onChange(of: model.isStreaming) { _, streaming in
            if !streaming { approvalFeedback.streamingEnded() }
        }
    }

    @ViewBuilder
    private func content(
        botReply: AidenBotReplyProjection?,
        chronologicalRows: [AidenChronologicalRow]?,
        visibleText: String,
        visibleActivitySteps: [AidenAgentStep],
        workingAnchor: AidenLiveWorkingAnchorPresentation
    ) -> some View {
        let liveActive = model.isStreaming && !workingAnchor.pausesShimmer
        let unsettledActive = model.isLiveReplyUnsettled && !workingAnchor.pausesShimmer

        // The settled message's spacing, so rows don't shift when it settles.
        VStack(alignment: .leading, spacing: 10) {
            if model.isStreaming && model.isWaitingForNetwork && !effectiveIsStopping {
                HStack(spacing: AidenSpacing.s) {
                    Image(systemName: "wifi.slash")
                        .accessibilityHidden(true)
                    Text("Waiting for network")
                }
                .aidenType(.control)
                .foregroundStyle(palette.secondary)
                .accessibilityElement(children: .ignore)
                .accessibilityLabel("Aiden is waiting for the network to return")
                .transition(.opacity)
            }

            if chronologicalRows == nil && !model.reasoning.isEmpty {
                AidenReasoningCard(
                    text: model.reasoning,
                    label: AidenAgentActivityPresentation.reasoningLabel(
                        model.activityTimeline,
                        active: reasoningActive
                    ),
                    active: reasoningActive
                )
                    .transition(.opacity)
            }

            if chronologicalRows == nil, let timeline = model.activityTimeline, !visibleActivitySteps.isEmpty {
                AidenActivityFeed(
                    timeline: timeline,
                    active: liveActive,
                    progressText: botReply?.progressText,
                    showsRunningRowsWhenCollapsed: presentationStyle != .botMessages,
                    steps: visibleActivitySteps
                )
                    .transition(.opacity)
            } else if chronologicalRows == nil && AidenAgentActivityPresentation.showsLiveToolRows(
                model.tools,
                timeline: model.activityTimeline,
                reasoningVisible: !model.reasoning.isEmpty
            ) {
                AidenToolActivityCard(tools: model.tools)
            }

            if chronologicalRows == nil {
                ForEach(AidenAgentActivityPresentation.questionnaireSteps(model.activityTimeline)) { step in
                    if let recap = step.questionnaire {
                        AidenQuestionnaireRecapView(recap: recap)
                    }
                }
                ForEach(AidenAgentActivityPresentation.extractionSteps(model.activityTimeline)) { step in
                    if let recap = step.extraction {
                        AidenWebExtractRecapView(recap: recap)
                    }
                }
                ForEach(AidenAgentActivityPresentation.recordingSteps(model.activityTimeline)) { step in
                    if let recording = step.recording {
                        AidenBrowserRecordingCardView(recording: recording, load: liveRecordingLoader)
                    }
                }
            }

            if let chronologicalRows {
                AidenChronologicalTranscript(
                    rows: chronologicalRows,
                    active: unsettledActive,
                    stoppedStepIDs: model.activityTimeline?.userStoppedStepIDs ?? [],
                    loadRecording: liveRecordingLoader,
                    imageSlotContent: { call in
                        AnyView(ForEach(imageGenerationItems.filter { $0.id == call }) { item in
                            AidenImageGenerationPlaceholderView(item: item)
                                .transition(.opacity)
                        })
                    },
                    groupScope: model.activityTimeline?.generationId ?? ""
                )
                    .contextMenu {
                        if !visibleText.isEmpty {
                            Button {
                                UIPasteboard.general.string = visibleText
                            } label: {
                                Label("Copy", systemImage: "doc.on.doc")
                            }
                        }
                    }
                    .accessibilityActions {
                        if !visibleText.isEmpty {
                            Button("Copy response") {
                                UIPasteboard.general.string = visibleText
                            }
                        }
                    }
            }

            let placedSlots = chronologicalRows.map(AidenChronologicalProjection.placedImageSlots) ?? []
            ForEach(imageGenerationItems.filter { !placedSlots.contains($0.id) }) { item in
                AidenImageGenerationPlaceholderView(item: item)
                    .transition(.opacity)
            }

            if let visualizingLabel,
               !(chronologicalRows?.contains(where: { row in
                   row.kind == .tool && row.steps.contains(where: { $0.toolName == "render_artifact" && $0.isActive })
               }) ?? false) {
                AidenActivityPhaseCard(label: visualizingLabel)
                    .transition(.opacity)
            }

            Group {
                if let approval = model.pendingApproval, let card = approval.card {
                    // Revision 61: the Mac's own card, answered with exactly its buttons.
                    AidenTypedApprovalCard(
                        card: card,
                        canRespond: approval.canRespond,
                        sendableScopes: Set(approval.scopes),
                        // Deny still goes from here; only an allow needs schedule write.
                        allowsHere: approval.hasRequiredWriteCapability,
                        limitNote: AidenApprovalPresentation.limit(
                            kind: approval.kind,
                            canRespond: approval.canRespond,
                            hasRequiredWriteCapability: approval.hasRequiredWriteCapability,
                            canAllow: card.canAllow
                        )?.text,
                        answersEnabled: !(!model.isConnected || model.isReadOnlyPresentation || model.isRespondingToApproval || effectiveIsStopping),
                        guardArrival: shouldGuardApproval(approval.id),
                        guardRequestID: approval.id,
                        inlineError: approvalFeedback.inlineError(for: approval.id, presentedError: model.presentedError),
                        pendingDecision: model.isRespondingToApproval ? approvalFeedback.pendingTypedButton : nil,
                        onAnswer: { button in
                            approvalFeedback.recordTypedAttempt(approvalID: approval.id, button: button)
                            Task { await model.respondToApproval(button: button, approvalID: approval.id) }
                        }
                    )
                    .id(approval.id)
                    .transition(model.hasApprovalArrived(approval.id) ? .identity : .aidenArrive(reduceMotion: reduceMotion))
                    .onAppear { model.markApprovalArrived(approval.id) }
                } else if model.pendingApproval == nil, let answered = model.approvalAnsweredButton {
                    AidenApprovalAnsweredLine(button: answered)
                        .transition(.opacity)
                } else if let approval = model.pendingApproval {
                    AidenApprovalCard(
                        summary: approval.summary,
                        toolName: approval.toolName,
                        kind: approval.kind,
                        canRespond: approval.canRespond,
                        hasRequiredWriteCapability: approval.hasRequiredWriteCapability,
                        canAllow: approval.canAllow,
                        scopes: approval.scopes,
                        schedule: approval.schedule,
                        answersEnabled: !(!model.isConnected || model.isReadOnlyPresentation || model.isRespondingToApproval || effectiveIsStopping),
                        guardArrival: shouldGuardApproval(approval.id),
                        guardRequestID: approval.id,
                        inlineError: approvalFeedback.inlineError(for: approval.id, presentedError: model.presentedError),
                        pendingDecision: model.isRespondingToApproval ? approvalFeedback.pendingLegacyDecision : nil,
                        onDeny: {
                            approvalFeedback.recordLegacyAttempt(approvalID: approval.id, decision: .deny)
                            Task { await model.respondToApproval(.deny, approvalID: approval.id) }
                        },
                        onAllow: { scope in
                            approvalFeedback.recordLegacyAttempt(approvalID: approval.id, decision: .allow)
                            Task { await model.respondToApproval(.allow, approvalID: approval.id, scope: scope) }
                        }
                    )
                    .id(approval.id)
                    .transition(model.hasApprovalArrived(approval.id) ? .identity : .aidenArrive(reduceMotion: reduceMotion))
                    .onAppear { model.markApprovalArrived(approval.id) }
                }
            }
            .aidenAnimation(.choose, value: model.pendingApproval?.id ?? model.approvalAnsweredButton?.label)

            if chronologicalRows == nil && !visibleText.isEmpty {
                AidenMarkdownView(content: visibleText, isStreaming: unsettledActive)
                    .padding(presentationStyle == .botMessages ? 12 : 0)
                    .background {
                        if presentationStyle == .botMessages {
                            AidenBotMessageBubbleShape()
                            .fill(palette.raised)
                        }
                    }
                    .frame(
                        maxWidth: presentationStyle == .botMessages ? 620 : .infinity,
                        alignment: .leading
                    )
                    .contextMenu {
                        Button {
                            UIPasteboard.general.string = visibleText
                        } label: {
                            Label("Copy", systemImage: "doc.on.doc")
                        }
                    }
                    .accessibilityActions {
                        Button("Copy response") {
                            UIPasteboard.general.string = visibleText
                        }
                    }
            }
        }
    }
}
