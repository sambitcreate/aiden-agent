import SwiftUI

/// Contract revision 37 (`bot:handoffs`): a step the Bot hands back to the
/// person, "Your turn: …", shown beside the question and approval cards.
///
/// Done and Skip answer it once, by its wait id; Open opens the page it names
/// in the phone's browser. A sign-in is finished in the Bot's own browser on
/// the Mac, so it offers Finish on your Mac and Skip instead (desktop and
/// Android parity). A step on the Bot's own browser or computer (`onMac`,
/// revision 43) offers Finish on your Mac, Skip and Done.
struct AidenBotHandoffCard: View {
    let handoff: AidenRemoteBotHandoff
    /// This phone may answer: it is connected and may change Bots.
    let canAnswer: Bool
    /// Finish on your Mac is on its way.
    let isFinishing: Bool
    /// What the Mac said after Finish on your Mac, for this card.
    let macPrompt: String?
    let onDone: () -> Void
    let onSkip: () -> Void
    let onFinishOnMac: () -> Void
    /// Revision 61 Macs: Take control first, then I'm done and Skip (the
    /// answers are the same `done` and `skipped`).
    var twoStep: Bool = false

    @Environment(\.aidenPalette) private var palette
    @Environment(\.aidenReduceMotion) private var reduceMotion
    @Environment(\.openURL) private var openURL
    @Environment(AidenHapticCenter.self) private var haptics: AidenHapticCenter?
    @State private var tookControl = false
    @FocusState private var answerFocused: Bool

    private var showsTakeControl: Bool {
        twoStep && !tookControl && !AidenBotHandoffTaken.contains(handoff.waitId)
    }

    var body: some View {
        VStack(alignment: .leading, spacing: AidenSpacing.m) {
            Label {
                Text(AidenBotSessionCopy.handoffTitle(handoff.action))
                    .aidenType(.rowTitle)
                    .fontWeight(.semibold)
                    .foregroundStyle(palette.foreground)
                    .fixedSize(horizontal: false, vertical: true)
            } icon: {
                Image(systemName: handoff.kind == .signIn ? "person.badge.key" : "hand.raised")
                    .foregroundStyle(palette.accent)
                    .accessibilityHidden(true)
            }
            if let why = handoff.why {
                Text(why)
                    .aidenType(.control)
                    .foregroundStyle(palette.secondary)
                    .fixedSize(horizontal: false, vertical: true)
            }
            if handoff.onMac, macPrompt == nil {
                Text(AidenBotSessionCopy.handoffOnMacDetail)
                    .aidenType(.footnote)
                    .foregroundStyle(palette.secondary)
                    .fixedSize(horizontal: false, vertical: true)
            }
            if let macPrompt {
                Text(macPrompt)
                    .aidenType(.footnote)
                    .foregroundStyle(palette.secondary)
                    .fixedSize(horizontal: false, vertical: true)
            }
            if showsTakeControl {
                Button(AidenBotSessionCopy.takeControl) {
                    takeControl()
                }
                .buttonStyle(AidenCapsuleButtonStyle(kind: .primary))
                .disabled(!canAnswer || isFinishing)
            } else if twoStep {
                ViewThatFits(in: .horizontal) {
                    HStack(spacing: AidenSpacing.s) { secondStep }
                    VStack(alignment: .leading, spacing: AidenSpacing.s) { secondStep }
                }
            } else {
                ViewThatFits(in: .horizontal) {
                    HStack(spacing: AidenSpacing.s) { actions }
                    VStack(alignment: .leading, spacing: AidenSpacing.s) { actions }
                }
            }
        }
        .padding(AidenSpacing.l)
        .frame(maxWidth: .infinity, alignment: .leading)
        .background(palette.raised, in: RoundedRectangle(cornerRadius: AidenRadius.card, style: .continuous))
        .aidenAnimation(.change, value: showsTakeControl)
        .accessibilityElement(children: .contain)
    }

    @ViewBuilder
    private var actions: some View {
        switch handoff.kind {
        case .signIn:
            Button(AidenBotSessionCopy.finishOnMac) {
                haptics?.play(.selection)
                onFinishOnMac()
            }
            .buttonStyle(AidenCapsuleButtonStyle(kind: .primary))
            .disabled(!canAnswer || isFinishing)
            Button(AidenBotSessionCopy.handoffSkip) {
                haptics?.play(.soft)
                onSkip()
            }
            .buttonStyle(AidenCapsuleButtonStyle(kind: .soft))
            .disabled(!canAnswer)
        case .action:
            if handoff.onMac {
                Button(AidenBotSessionCopy.finishOnMac) {
                    haptics?.play(.selection)
                    onFinishOnMac()
                }
                .buttonStyle(AidenCapsuleButtonStyle(kind: .soft))
                .disabled(!canAnswer || isFinishing)
            } else if let url = openURLValue {
                Button(openLabel(url)) {
                    haptics?.play(.selection)
                    openURL(url)
                }
                .buttonStyle(AidenCapsuleButtonStyle(kind: .soft))
            }
            Button(AidenBotSessionCopy.handoffSkip) {
                haptics?.play(.soft)
                onSkip()
            }
            .buttonStyle(AidenCapsuleButtonStyle(kind: .soft))
            .disabled(!canAnswer)
            Button(AidenBotSessionCopy.handoffDone) {
                haptics?.play(.success)
                onDone()
            }
            .buttonStyle(AidenCapsuleButtonStyle(kind: .primary))
            .disabled(!canAnswer)
        }
    }

    /// Opens what the step needs: the Bot's browser or computer on the Mac, or
    /// the page it names. Then the answers show, with focus on the first.
    private func takeControl() {
        haptics?.play(.selection)
        AidenBotHandoffTaken.insert(handoff.waitId)
        withAidenMotion(.change, reduceMotion: reduceMotion) {
            tookControl = true
        }
        open()
        answerFocused = true
    }

    private func open() {
        if handoff.kind == .signIn || handoff.onMac {
            onFinishOnMac()
        } else if let url = openURLValue {
            openURL(url)
        }
    }

    private var canOpenAgain: Bool {
        handoff.kind == .signIn || handoff.onMac || openURLValue != nil
    }

    @ViewBuilder
    private var secondStep: some View {
        if handoff.kind == .signIn {
            // A sign-in finishes on the Mac; Skip is its only answer here.
            Button(AidenBotSessionCopy.handoffSkip) {
                haptics?.play(.soft)
                onSkip()
            }
            .buttonStyle(AidenCapsuleButtonStyle(kind: .primary))
            .disabled(!canAnswer)
            .focused($answerFocused)
        } else {
            Button(AidenBotSessionCopy.handoffImDone) {
                haptics?.play(.success)
                onDone()
            }
            .buttonStyle(AidenCapsuleButtonStyle(kind: .primary))
            .disabled(!canAnswer)
            .focused($answerFocused)
            Button(AidenBotSessionCopy.handoffSkip) {
                haptics?.play(.soft)
                onSkip()
            }
            .buttonStyle(AidenCapsuleButtonStyle(kind: .soft))
            .disabled(!canAnswer)
        }
        if canOpenAgain {
            Button(AidenBotSessionCopy.openAgain) {
                haptics?.play(.selection)
                open()
            }
            .buttonStyle(AidenCapsuleButtonStyle(kind: .soft))
            .disabled(!canAnswer || isFinishing)
        }
    }

    /// The page the hand-off names. The Mac only sends an https page, and the
    /// decoder refuses anything else, so this is checked once more for safety.
    private var openURLValue: URL? {
        guard let value = handoff.open?.url, AidenBotHandoffWire.isOpenURL(value) else { return nil }
        return URL(string: value, encodingInvalidCharacters: true)
    }

    /// "Open bank.example.com", or "Open" when the host can't be shown.
    private func openLabel(_ url: URL) -> String {
        guard let host = url.host(), !host.isEmpty else { return AidenBotSessionCopy.handoffOpen }
        return "\(AidenBotSessionCopy.handoffOpen) \(host)"
    }
}

/// Revision 37: a Bot the person paused. It is a calm state, not a warning:
/// Resume lifts the pause, and a reply the pause cut short then shows the
/// interrupted card with its own Resume and Dismiss.
struct AidenBotPausedCard: View {
    let botName: String
    let isBusy: Bool
    let canAct: Bool
    let onResume: () -> Void

    @Environment(\.aidenPalette) private var palette
    @Environment(AidenHapticCenter.self) private var haptics: AidenHapticCenter?

    var body: some View {
        VStack(alignment: .leading, spacing: AidenSpacing.m) {
            Label(AidenBotSessionCopy.pausedTitle(botName), systemImage: "pause.circle")
                .aidenType(.rowTitle)
                .fontWeight(.semibold)
                .foregroundStyle(palette.foreground)
            Text(AidenBotSessionCopy.pausedDetail(botName))
                .aidenType(.footnote)
                .foregroundStyle(palette.secondary)
                .fixedSize(horizontal: false, vertical: true)
            Button(AidenBotSessionCopy.resume) {
                haptics?.play(.selection)
                onResume()
            }
            .buttonStyle(AidenCapsuleButtonStyle(kind: .primary))
            .disabled(isBusy || !canAct)
        }
        .padding(AidenSpacing.l)
        .frame(maxWidth: .infinity, alignment: .leading)
        .background(palette.raised, in: RoundedRectangle(cornerRadius: AidenRadius.card, style: .continuous))
        .accessibilityElement(children: .contain)
    }
}

/// Revision 55. Only the host's offered choices can grant access.
struct AidenBotAccessRequestCard: View {
    let request: AidenRemoteBotAccessRequest
    let botName: String
    var showsApprovalCount = false
    let canAnswer: Bool
    let onAnswer: (AidenBotAccessChoice) -> Void

    @Environment(\.aidenPalette) private var palette
    @Environment(AidenHapticCenter.self) private var haptics: AidenHapticCenter?

    var body: some View {
        VStack(alignment: .leading, spacing: AidenSpacing.m) {
            Label("\(botName) wants to use \(request.label)", systemImage: request.target == .wholeMac ? "laptopcomputer" : "folder")
                .aidenType(.rowTitle)
                .fontWeight(.semibold)
                .foregroundStyle(palette.foreground)
                .fixedSize(horizontal: false, vertical: true)
            if let place = request.place {
                Text(verbatim: place)
                    .aidenType(.footnote)
                    .foregroundStyle(palette.secondary)
                    .fixedSize(horizontal: false, vertical: true)
            }
            if showsApprovalCount, let count = request.approvalCount {
                Text("You’ve allowed this \(count) times in the last 2 weeks.")
                    .aidenType(.footnote)
                    .foregroundStyle(palette.secondary)
            }
            Text(verbatim: request.why)
                .aidenType(.control)
                .foregroundStyle(palette.secondary)
                .fixedSize(horizontal: false, vertical: true)
            ViewThatFits(in: .horizontal) {
                HStack(spacing: AidenSpacing.s) { actions }
                VStack(alignment: .leading, spacing: AidenSpacing.s) { actions }
            }
        }
        .padding(AidenSpacing.l)
        .frame(maxWidth: .infinity, alignment: .leading)
        .background(palette.raised, in: RoundedRectangle(cornerRadius: AidenRadius.card, style: .continuous))
        .accessibilityElement(children: .contain)
        .accessibilityIdentifier("bot_session_access_request_card")
    }

    @ViewBuilder private var actions: some View {
        ForEach(request.choices, id: \.rawValue) { choice in
            Button(choice.title) {
                haptics?.play(choice == .once ? .success : .soft)
                onAnswer(choice)
            }
            .buttonStyle(AidenCapsuleButtonStyle(kind: choice == .once ? .primary : .soft))
            .disabled(!canAnswer)
        }
    }
}

/// Revision 56. The review scrolls independently so its decisions stay reachable.
struct AidenBotPlanCard: View {
    let plan: AidenRemoteBotPlan
    let botName: String
    let canAnswer: Bool
    let error: String?
    let onRespond: (AidenBotPlanDecision) -> Void

    @Environment(\.aidenPalette) private var palette
    @Environment(\.aidenReduceMotion) private var reduceMotion
    @Environment(\.aidenTabPresence) private var tabPresence
    @Environment(\.scenePhase) private var scenePhase
    @Environment(\.dynamicTypeSize) private var dynamicTypeSize
    @Environment(AidenHapticCenter.self) private var haptics: AidenHapticCenter?
    @State private var detailsShown = false
    @State private var frozenNow = Date()

    private var ticksExpiry: Bool {
        AidenTurnElapsed.shouldTickLiveTimer(isTabShowing: tabPresence.isShowing, scenePhase: scenePhase)
    }

    var body: some View {
        if plan.status != .pending && plan.status != .active {
            AidenInlineActionRow(
                symbol: "list.bullet.clipboard",
                text: "Plan ended · \(plan.completedSteps) of \(plan.steps.count) steps"
            )
            .accessibilityIdentifier("bot_plan_ended")
        } else {
            VStack(alignment: .leading, spacing: AidenSpacing.m) {
                ScrollView {
                    VStack(alignment: .leading, spacing: AidenSpacing.s) {
                        Text(plan.from.map { "\($0) asked \(botName) to do this" } ?? "\(botName) has a plan")
                            .aidenType(.footnote)
                            .foregroundStyle(palette.secondary)
                        Text(verbatim: plan.title)
                            .aidenType(.rowTitle)
                            .fontWeight(.semibold)
                            .foregroundStyle(palette.foreground)
                        Text(verbatim: plan.why)
                            .aidenType(.control)
                            .foregroundStyle(palette.secondary)
                        if plan.status == .active {
                            if ticksExpiry {
                                TimelineView(.periodic(from: .now, by: 60)) { context in
                                    approvedExpiryText(at: context.date)
                                }
                            } else {
                                approvedExpiryText(at: frozenNow)
                            }
                        }
                        ForEach(Array(plan.steps.enumerated()), id: \.offset) { index, step in
                            HStack(alignment: .top, spacing: AidenSpacing.s) {
                                if plan.status == .pending {
                                    Text("\(index + 1).").accessibilityHidden(true)
                                } else {
                                    Image(systemName: step.status == .done ? "checkmark.circle" : step.status == .skipped ? "minus.circle" : "circle")
                                        .accessibilityLabel(step.status == .done ? "Done" : step.status == .skipped ? "Skipped" : "Pending")
                                }
                                Text(verbatim: step.text).fixedSize(horizontal: false, vertical: true)
                            }
                            .aidenType(.control)
                            .foregroundStyle(palette.foreground)
                            .accessibilityElement(children: .combine)
                        }
                        ForEach(Array(plan.items.enumerated()), id: \.offset) { _, item in
                            VStack(alignment: .leading, spacing: AidenSpacing.xs) {
                                Text(verbatim: item.line)
                                    .aidenType(.control)
                                    .foregroundStyle(palette.foreground)
                                if plan.status == .active, let used = item.used, let max = item.max {
                                    Text("\(used) of \(max) used")
                                        .aidenType(.footnote)
                                        .foregroundStyle(palette.secondary)
                                }
                                if detailsShown {
                                    ForEach(Array(item.details.enumerated()), id: \.offset) { _, detail in
                                        Text(verbatim: detail)
                                            .aidenType(.footnote)
                                            .foregroundStyle(palette.secondary)
                                    }
                                }
                            }
                        }
                    }
                    .frame(maxWidth: .infinity, alignment: .leading)
                }
                .frame(maxHeight: dynamicTypeSize.isAccessibilitySize ? 180 : 240)
                .accessibilityLabel("Plan review")
                if let error {
                    Text(error)
                        .aidenType(.footnote)
                        .foregroundStyle(palette.dangerText)
                        .accessibilityIdentifier("bot_plan_error")
                }
                ViewThatFits(in: .horizontal) {
                    HStack(spacing: AidenSpacing.s) { actions }
                    VStack(alignment: .leading, spacing: AidenSpacing.s) { actions }
                }
            }
            .padding(AidenSpacing.l)
            .frame(maxWidth: .infinity, alignment: .leading)
            .background(palette.raised, in: RoundedRectangle(cornerRadius: AidenRadius.card, style: .continuous))
            .accessibilityElement(children: .contain)
            .accessibilityIdentifier("bot_session_plan_card")
            .onChange(of: ticksExpiry) { _, active in
                if !active { frozenNow = Date() }
            }
        }
    }

    private func approvedExpiryText(at date: Date) -> some View {
        Text(plan.expiry.map { "Approved · ends in \(max(0, Int(ceil($0.timeIntervalSince(date) / 60)))) min" } ?? "Approved")
            .aidenType(.footnote)
            .foregroundStyle(palette.secondary)
            .monospacedDigit()
    }

    @ViewBuilder private var actions: some View {
        if plan.status == .pending {
            Button("Approve plan") {
                haptics?.play(.success)
                onRespond(.approve)
            }
            .buttonStyle(AidenCapsuleButtonStyle(kind: .primary))
            .disabled(!canAnswer)
            Button("Not now") {
                haptics?.play(.soft)
                onRespond(.notNow)
            }
            .buttonStyle(AidenCapsuleButtonStyle(kind: .soft))
            .disabled(!canAnswer)
        } else {
            Button("Stop plan") {
                haptics?.play(.soft)
                onRespond(.stop)
            }
            .buttonStyle(AidenCapsuleButtonStyle(kind: .softDanger))
            .disabled(!canAnswer)
        }
        Button(detailsShown ? "Hide details" : "Show details") {
            haptics?.play(.selection)
            withAidenMotion(.change, reduceMotion: reduceMotion) {
                detailsShown.toggle()
            }
        }
        .buttonStyle(AidenCapsuleButtonStyle(kind: .soft))
        .accessibilityValue(detailsShown ? "Expanded" : "Collapsed")
    }
}

/// Revision 61: which hand-offs this phone took control of, kept for the
/// app's life so the card stays on its second step when it is drawn again.
@MainActor
enum AidenBotHandoffTaken {
    private static var taken: Set<String> = []

    static func contains(_ waitId: String) -> Bool { taken.contains(waitId) }

    static func insert(_ waitId: String) {
        if taken.count > 200 { taken.removeAll() }
        taken.insert(waitId)
    }
}
