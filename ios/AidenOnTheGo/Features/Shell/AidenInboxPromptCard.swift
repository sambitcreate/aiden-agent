import SwiftUI

/// A Needs you row that waits on an approval or a question, drawn straight on
/// the canvas so it answers in place without a raised card. The prompt is read
/// while the row shows; until then placeholder bars hold its shape. A run with
/// nothing this phone can answer falls back to the plain row.
struct AidenInboxPromptRow<Plain: View>: View {
    let row: AidenUnifiedInboxRow
    let summary: AidenChatSummary
    var workspaceName: String? = nil
    /// Named whenever more than one computer is paired, so an approval never
    /// leaves out which computer the command runs on.
    var computerName: String? = nil
    let loader: AidenPendingPromptLoader
    let open: () -> Void
    @ViewBuilder let plain: () -> Plain

    @Environment(\.aidenPalette) private var palette

    private var key: String { AidenPendingPromptLoader.key(for: summary) }

    var body: some View {
        Group {
            if loader.showsCard(for: row.id) {
                AidenInboxPromptCard(
                    title: summary.title,
                    workspaceName: workspaceName,
                    computerName: computerName,
                    asksApproval: summary.displayRowState == .needsApproval,
                    since: AidenInboxPromptCard.waitingSince(summary),
                    entry: loader.entry(for: row.id) ?? .loading,
                    failure: loader.failures[row.id],
                    open: open,
                    choose: { loader.answer(row.id, choice: $0) },
                    reply: { loader.reply(row.id, with: $0) }
                )
                .accessibilityIdentifier("aiden.inbox-prompt.\(row.id.objectId)")
                .aidenListScrollRow(row.id)
                .listRowInsets(EdgeInsets(
                    top: AidenSpacing.m,
                    leading: AidenSpacing.xl,
                    bottom: AidenSpacing.m,
                    trailing: AidenSpacing.xl
                ))
                .listRowSeparator(.hidden)
                .listRowBackground(palette.canvas)
            } else {
                plain()
            }
        }
        .onAppear { loader.appear(row.id, key: key) }
        .onDisappear { loader.disappear(row.id) }
        .onChange(of: key) { _, next in loader.appear(row.id, key: next) }
        // A machine that was out of reach came back: read the card now.
        .onChange(of: loader.canRead(row.id)) { _, canRead in
            if canRead { loader.appear(row.id, key: key) }
        }
    }
}

struct AidenInboxPromptCard: View {
    let title: String
    var workspaceName: String? = nil
    var computerName: String? = nil
    /// The row's own state, which names the row before its prompt is read.
    let asksApproval: Bool
    let since: Date
    let entry: AidenPendingPromptLoader.Entry
    let failure: String?
    let open: () -> Void
    let choose: (AidenPendingPromptChoice) -> Void
    let reply: (AidenPendingQuestionReply) -> Void

    @Environment(\.aidenPalette) private var palette
    @Environment(\.dynamicTypeSize) private var dynamicTypeSize
    @State private var commandIsTruncated = false

    private var isApproval: Bool {
        switch entry.prompt {
        case .approval: true
        case .question: false
        case nil: asksApproval
        }
    }

    private var headerDetail: String? {
        let parts = [workspaceName, computerName].compactMap { $0 }.filter { !$0.isEmpty }
        return parts.isEmpty ? nil : parts.joined(separator: " · ")
    }

    var body: some View {
        VStack(alignment: .leading, spacing: AidenSpacing.m) {
            Button(action: open) {
                VStack(alignment: .leading, spacing: AidenSpacing.s) {
                    header
                    headline
                }
                .frame(maxWidth: .infinity, alignment: .leading)
                .contentShape(Rectangle())
            }
            .buttonStyle(AidenPressStyle(scale: 1))
            .accessibilityElement(children: .combine)
            .accessibilityHint("Opens the chat")
            answers(for: entry)
            if let failure {
                Text(verbatim: failure)
                    .aidenType(.footnote)
                    .foregroundStyle(palette.dangerText)
                    .fixedSize(horizontal: false, vertical: true)
                    .accessibilityIdentifier("aiden.inbox-prompt.failure")
            }
        }
        .frame(maxWidth: .infinity, alignment: .leading)
        .accessibilityElement(children: .contain)
        .aidenAnimation(.change, value: entry)
        .aidenAnimation(.change, value: failure)
        // The answer and a refusal change the row in place, where VoiceOver
        // isn't looking, so it hears them.
        .onChange(of: entry) { old, new in
            if let line = Self.announcement(from: old, to: new) {
                AccessibilityNotification.Announcement(line).post()
            }
        }
        .onChange(of: failure) { _, new in
            if let new { AccessibilityNotification.Announcement(new).post() }
        }
    }

    @ViewBuilder
    private var header: some View {
        let stacked = dynamicTypeSize.isAccessibilitySize
        let layout = stacked
            ? AnyLayout(VStackLayout(alignment: .leading, spacing: AidenSpacing.xs))
            : AnyLayout(HStackLayout(alignment: .firstTextBaseline, spacing: AidenSpacing.m))
        layout {
            VStack(alignment: .leading, spacing: stacked ? AidenSpacing.xs : 0) {
                Text(verbatim: title)
                    .aidenType(.rowTitle)
                    .foregroundStyle(palette.foreground)
                    .lineLimit(stacked ? 3 : 1)
                AidenStatusText(
                    isApproval ? "Needs approval" : "Has a question",
                    tone: .warning,
                    detail: headerDetail
                )
            }
            .frame(maxWidth: .infinity, alignment: .leading)
            ageText
        }
    }

    private var ageText: some View {
        TimelineView(.periodic(from: .now, by: 30)) { context in
            Text(AidenInboxDuration.text(since: since, now: context.date))
                .aidenType(.footnote)
                .foregroundStyle(palette.secondary)
                .monospacedDigit()
                .fixedSize()
                .accessibilityLabel(since.formatted(.relative(presentation: .named)))
        }
    }

    @ViewBuilder
    private var headline: some View {
        switch entry {
        case .loaded(let prompt), .answering(let prompt, _):
            Text(prompt.headline)
                .aidenType(.control)
                .foregroundStyle(palette.foreground)
                .fixedSize(horizontal: false, vertical: true)
        case .loading:
            VStack(alignment: .leading, spacing: AidenSpacing.s) {
                AidenInboxPromptSkeletonBar(width: 240, height: 12)
                AidenInboxPromptSkeletonBar(width: 168, height: 12)
            }
            .accessibilityElement(children: .ignore)
            .accessibilityLabel(isApproval ? "Loading the approval" : "Loading the question")
        case .answered, .unavailable:
            EmptyView()
        }
    }

    @ViewBuilder
    private func answers(for entry: AidenPendingPromptLoader.Entry) -> some View {
        switch entry {
        case .loading:
            HStack(spacing: AidenSpacing.s) {
                ForEach(0..<3, id: \.self) { _ in
                    AidenInboxPromptSkeletonBar(width: nil, height: 36)
                }
            }
            .accessibilityHidden(true)
        case .loaded(.approval(let prompt)):
            approval(prompt)
        case .loaded(.question(let prompt)):
            question(prompt)
        case .answering(_, let line), .answered(let line):
            Label {
                Text(line).foregroundStyle(Color(aidenHex: palette.successTextHex))
            } icon: {
                Image(systemName: "checkmark").foregroundStyle(Color(aidenHex: palette.successTextHex))
            }
            .aidenType(.control)
            .fontWeight(.medium)
            .accessibilityIdentifier("aiden.inbox-prompt.answered")
            .transition(.opacity)
        case .unavailable:
            EmptyView()
        }
    }

    @ViewBuilder
    private func approval(_ prompt: AidenPendingApprovalPrompt) -> some View {
        if let command = prompt.command {
            commandView(command)
        }
        if let note = prompt.note {
            Text(note)
                .aidenType(.footnote)
                .foregroundStyle(palette.secondary)
                .fixedSize(horizontal: false, vertical: true)
        }
        if !prompt.choices.isEmpty {
            if dynamicTypeSize.isAccessibilitySize {
                stackedChoices(prompt)
            } else {
                ViewThatFits(in: .horizontal) {
                    HStack(spacing: AidenSpacing.s) {
                        choiceButtons(prompt, fullWidth: false)
                    }
                    stackedChoices(prompt)
                }
            }
        }
    }

    private func commandView(_ command: String) -> some View {
        VStack(alignment: .leading, spacing: AidenSpacing.xs) {
            Text(command)
                .font(.system(.footnote, design: .monospaced))
                .foregroundStyle(palette.foreground)
                .lineLimit(4)
                .textSelection(.enabled)
                .frame(maxWidth: .infinity, alignment: .leading)
                .background {
                    // Measure whether the full command is taller than its 4-line clamp.
                    GeometryReader { clamped in
                        Text(command)
                            .font(.system(.footnote, design: .monospaced))
                            .fixedSize(horizontal: false, vertical: true)
                            .frame(width: clamped.size.width, alignment: .leading)
                            .hidden()
                            .onGeometryChange(for: Bool.self) { full in
                                full.size.height > clamped.size.height + 1
                            } action: { truncated in
                                if commandIsTruncated != truncated { commandIsTruncated = truncated }
                            }
                    }
                }
                .accessibilityLabel("Command: \(command)")
                .accessibilityIdentifier("aiden.inbox-prompt.command")
            if commandIsTruncated || Self.commandExceedsPreviewLines(command) {
                Button(action: open) {
                    Text("Show all")
                        .aidenType(.footnote)
                        .fontWeight(.semibold)
                        .foregroundStyle(palette.secondary)
                        .frame(minHeight: AidenSettingsTokens.minimumHitSize, alignment: .leading)
                        .contentShape(Rectangle())
                }
                .buttonStyle(AidenPressStyle(scale: 1))
            }
        }
    }

    private func stackedChoices(_ prompt: AidenPendingApprovalPrompt) -> some View {
        VStack(alignment: .leading, spacing: AidenSpacing.s) {
            choiceButtons(prompt, fullWidth: true)
        }
        .frame(maxWidth: .infinity, alignment: .leading)
    }

    @ViewBuilder
    private func choiceButtons(_ prompt: AidenPendingApprovalPrompt, fullWidth: Bool) -> some View {
        ForEach(prompt.choices) { choice in
            Button(choice.label) { choose(choice) }
                .buttonStyle(AidenCapsuleButtonStyle(
                    kind: choice.id == prompt.primaryChoiceID ? .primary : .soft,
                    fullWidth: fullWidth
                ))
                .fixedSize(horizontal: !fullWidth, vertical: true)
                .accessibilityLabel(choice.fullLabel ?? choice.label)
                .accessibilityHint(choice.detail.map { Text($0) } ?? Text(""))
                .accessibilityIdentifier("aiden.inbox-prompt.choice.\(choice.id)")
        }
        if !prompt.moreChoices.isEmpty {
            Menu {
                ForEach(prompt.moreChoices) { choice in
                    Button { choose(choice) } label: {
                        if let detail = choice.detail {
                            Text(choice.fullLabel ?? choice.label)
                            Text(detail)
                        } else {
                            Text(choice.fullLabel ?? choice.label)
                        }
                    }
                }
            } label: {
                Image(systemName: "ellipsis")
                    .accessibilityLabel("More answers")
            }
            .menuStyle(.button)
            .buttonStyle(AidenCapsuleButtonStyle(kind: .soft, fullWidth: fullWidth))
            .fixedSize(horizontal: !fullWidth, vertical: true)
        }
    }

    @ViewBuilder
    private func question(_ prompt: AidenPendingQuestionPrompt) -> some View {
        if !prompt.replies.isEmpty {
            if dynamicTypeSize.isAccessibilitySize {
                stackedReplies(prompt)
            } else {
                ViewThatFits(in: .horizontal) {
                    HStack(spacing: AidenSpacing.s) { replyButtons(prompt, wraps: false) }
                    stackedReplies(prompt)
                }
            }
        } else if prompt.canRespond {
            Button("Reply in chat", action: open)
                .buttonStyle(AidenCapsuleButtonStyle(kind: .soft))
        } else {
            Text("Answer this on your computer.")
                .aidenType(.footnote)
                .foregroundStyle(palette.secondary)
        }
    }

    /// One reply to a line, each as wide as the row, so a long reply wraps
    /// instead of running past the edge.
    private func stackedReplies(_ prompt: AidenPendingQuestionPrompt) -> some View {
        VStack(alignment: .leading, spacing: AidenSpacing.s) { replyButtons(prompt, wraps: true) }
            .frame(maxWidth: .infinity, alignment: .leading)
    }

    private func replyButtons(_ prompt: AidenPendingQuestionPrompt, wraps: Bool) -> some View {
        ForEach(prompt.replies) { option in
            Button { reply(option) } label: {
                if option.isRecommended {
                    Text("\(Text(verbatim: option.text))\(Text(verbatim: " · Recommended").foregroundStyle(palette.secondary))")
                        .lineLimit(wraps ? nil : 1)
                } else {
                    Text(verbatim: option.text)
                        .lineLimit(wraps ? nil : 1)
                }
            }
            .buttonStyle(AidenCapsuleButtonStyle(kind: .soft, fullWidth: wraps))
            .fixedSize(horizontal: !wraps, vertical: true)
            .accessibilityLabel(option.text)
            .accessibilityValue(option.isRecommended ? Text("Recommended") : Text(""))
            .accessibilityIdentifier("aiden.inbox-prompt.reply.\(option.id)")
        }
    }

    /// True when the command explicitly contains more than 4 lines.
    static func commandExceedsPreviewLines(_ command: String) -> Bool {
        command.split(omittingEmptySubsequences: false, whereSeparator: \.isNewline).count > 4
    }

    /// How long the row has waited on the person: the same start the plain
    /// row counts from, so a prompt row and its plain row never disagree.
    static func waitingSince(_ summary: AidenChatSummary) -> Date {
        summary.inbox.attentionSince ?? summary.inbox.lastAssistantAt ?? summary.updatedAt
    }

    /// What VoiceOver hears when the prompt changes under it: the answer as it
    /// goes out, or whoever else answered first. Nil for any other change.
    static func announcement(
        from old: AidenPendingPromptLoader.Entry,
        to new: AidenPendingPromptLoader.Entry
    ) -> String? {
        switch (old, new) {
        case (.answering(_, let sent), .answered(let line)):
            // The words were heard when it went out; only someone else's are news.
            return sent == line ? nil : line
        case (.answering, _), (.answered, _):
            return nil
        case (_, .answering(_, let line)), (_, .answered(let line)):
            return line
        default:
            return nil
        }
    }
}

/// A placeholder bar for a prompt row that is reading its prompt. Uses the
/// shared skeleton pulse and pauses whenever its tab is hidden, under Reduce
/// Motion, or in Low Power Mode.
private struct AidenInboxPromptSkeletonBar: View {
    let width: CGFloat?
    let height: CGFloat

    @Environment(\.aidenPalette) private var palette
    @Environment(\.aidenTabPresence) private var tabPresence

    var body: some View {
        Capsule(style: .continuous)
            .fill(AidenSkeletonRow.fill(palette))
            .frame(maxWidth: width ?? .infinity)
            .frame(width: width, height: height)
            .aidenSkeletonPulse(isActive: tabPresence.isShowing)
            .accessibilityHidden(true)
    }
}
