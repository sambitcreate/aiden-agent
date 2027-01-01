import SwiftUI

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
    let onDeny: () -> Void
    let onAllow: (AidenApprovalScope) -> Void

    private var broaderScopes: [AidenApprovalScope] { scopes.filter { $0 != .once } }

    private let shape = RoundedRectangle(cornerRadius: AidenRadius.card, style: .continuous)
    private let wellShape = RoundedRectangle(cornerRadius: 14, style: .continuous)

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
                AidenScheduleApprovalDetails(card: card)
                    .padding(.top, 12)
            } else {
                AidenApprovalFoldingText(
                    text: request,
                    font: .subheadline.monospaced(),
                    accessibilityLabel: kind == .scheduledTask ? "Scheduled task proposal" : "Requested action"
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

            if canRespond {
                VStack(spacing: AidenSpacing.xs) {
                    if dynamicTypeSize.isAccessibilitySize {
                        VStack(spacing: AidenSpacing.s) {
                            if canAllow {
                                Button(AidenApprovalPresentation.allowTitle(for: kind)) {
                                    onAllow(.once)
                                }
                                .buttonStyle(AidenCapsuleButtonStyle(kind: .primary, fullWidth: true))
                            }
                            Button(AidenApprovalPresentation.denyTitle(for: kind), action: onDeny)
                                .buttonStyle(AidenCapsuleButtonStyle(kind: .soft, fullWidth: true))
                        }
                    } else {
                        HStack(spacing: AidenSpacing.s) {
                            Button(AidenApprovalPresentation.denyTitle(for: kind), action: onDeny)
                                .buttonStyle(AidenCapsuleButtonStyle(kind: .soft, fullWidth: true))

                            if canAllow {
                                Button(AidenApprovalPresentation.allowTitle(for: kind)) {
                                    onAllow(.once)
                                }
                                .buttonStyle(AidenCapsuleButtonStyle(kind: .primary, fullWidth: true))
                            }
                        }
                    }

                    if canAllow, !broaderScopes.isEmpty {
                        Menu {
                            ForEach(broaderScopes, id: \.self) { scope in
                                Button { onAllow(scope) } label: {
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
            }
        }
        .padding(AidenSpacing.l)
        .background(palette.raised, in: shape)
        .accessibilityElement(children: .contain)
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
                        accessibilityLabel: card.contentTitle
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

/// Interactive `ask_user_question` card. Each question offers its option list
/// plus a custom-answer field; a non-empty custom draft wins over selections.
/// Submit requires at least one addressed question; skipping the card resolves
/// the whole prompt as cancelled.
/// Shared with the Bot session chat (`AidenBotSessionChatView`).
struct AidenQuestionCard: View {
    @Environment(\.aidenPalette) private var palette
    @Environment(\.aidenReduceMotion) private var reduceMotion
    @Environment(\.dynamicTypeSize) private var dynamicTypeSize
    @Environment(AidenHapticCenter.self) private var haptics: AidenHapticCenter?

    /// The workspace chat whose run the card can stop.
    var model: AidenChatViewModel? = nil
    let prompt: AidenPendingQuestion
    /// Stop for a conversation with no chat model behind the card, while it has
    /// a run to stop.
    var stop: AidenDockStop? = nil
    let onSubmit: (AidenQuestionRespondRequest) -> Void

    @State private var draft: AidenQuestionComposerDraft
    @State private var slideForward = true

    init(
        model: AidenChatViewModel? = nil,
        prompt: AidenPendingQuestion,
        stop: AidenDockStop? = nil,
        onSubmit: @escaping (AidenQuestionRespondRequest) -> Void
    ) {
        self.model = model
        self.prompt = prompt
        self.stop = stop
        self.onSubmit = onSubmit
        // Callers key the card by prompt id, so a new prompt starts fresh.
        _draft = State(initialValue: AidenQuestionComposerDraft(questions: prompt.questions))
    }

    var stopButton: AidenChatStopButton? { model.map { AidenChatStopButton(model: $0) } }

    private var answers: [AidenQuestionAnswer] { draft.answers(for: prompt.questions) }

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
            set: { draft.customAnswers[index] = $0.isEmpty ? nil : $0 }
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

    private func move(to index: Int) {
        guard index != draft.activeIndex else { return }
        slideForward = index > draft.activeIndex
        withAidenMotion(.change, reduceMotion: reduceMotion) {
            draft.move(to: index, questions: prompt.questions)
        }
    }

    var body: some View {
        VStack(alignment: .leading, spacing: 0) {
            ScrollView {
                VStack(alignment: .leading, spacing: AidenSpacing.m) {
                    if prompt.questions.count > 1 {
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

                    ForEach(Array(prompt.questions.enumerated()).filter { $0.offset == draft.activeIndex }, id: \.offset) { index, question in
                        VStack(alignment: .leading, spacing: AidenSpacing.s) {
                            HStack(alignment: .top, spacing: AidenSpacing.s) {
                                VStack(alignment: .leading, spacing: AidenSpacing.xs) {
                                    Text(question.question)
                                        .aidenType(.rowTitle)
                                        .fontWeight(.semibold)
                                        .foregroundStyle(palette.foreground)
                                        .fixedSize(horizontal: false, vertical: true)
                                        .accessibilityAddTraits(.isHeader)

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
                                if let stopButton {
                                    stopButton
                                } else if let stop {
                                    // The card greys out while an answer is on its way. The run
                                    // can still be stopped, so Stop answers only to itself.
                                    AidenComposerStopButton(label: stop.label, isEnabled: stop.isEnabled, action: stop.action)
                                        .environment(\.isEnabled, true)
                                }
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
                                    let before = draft.selections
                                    withAidenMotion(.fade, reduceMotion: reduceMotion) {
                                        draft.toggle(option.label, questions: prompt.questions)
                                    }
                                    if draft.selections != before {
                                        haptics?.play(.selection)
                                    }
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
                }
                .padding(AidenSpacing.m)
            }
            .scrollBounceBehavior(.basedOnSize)
            Divider()
                .opacity(0.4)
            // Skip and Send answer sit under the scroll area, so a long question
            // never pushes them out of the card.
            actions
                .padding(.horizontal, AidenSpacing.m)
                .padding(.vertical, AidenSpacing.s)
        }
        .frame(maxHeight: dynamicTypeSize.isAccessibilitySize ? 540 : 360)
        .aidenComposerGlass()
        .accessibilityElement(children: .contain)
        .accessibilityLabel(String(localized: "Aiden needs your input"))
        .accessibilityIdentifier("aiden.question-card")
    }

    @ViewBuilder
    private var actions: some View {
        if !prompt.canRespond {
            Label("This paired device cannot respond to prompts.", systemImage: "lock.fill")
                .aidenType(.footnote)
                .foregroundStyle(palette.secondary)
        } else {
            let isLast = draft.activeIndex >= prompt.questions.count - 1
            HStack(spacing: AidenSpacing.s) {
                Button("Skip") {
                    onSubmit(AidenQuestionRespondRequest(cancelled: true, answers: []))
                }
                .buttonStyle(AidenCapsuleButtonStyle(kind: .soft, fullWidth: true))
                .accessibilityHint(String(localized: "Dismisses the prompt without answers"))

                Button(isLast ? "Send answer" : "Next") {
                    if !isLast {
                        move(to: draft.activeIndex + 1)
                    } else {
                        onSubmit(AidenQuestionRespondRequest(cancelled: false, answers: answers))
                    }
                }
                .buttonStyle(AidenCapsuleButtonStyle(kind: .primary, fullWidth: true))
                .disabled(isLast && answers.isEmpty)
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
