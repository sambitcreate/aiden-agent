import SwiftUI

/// A Needs you row that waits on an approval or a question, as a card that
/// answers it in place (Figma 07). The prompt is read while the row shows;
/// until then the card holds its shape with skeleton bars. A run with nothing
/// this phone can answer falls back to the plain row.
struct AidenInboxPromptRow<Plain: View>: View {
    let row: AidenUnifiedInboxRow
    let summary: AidenChatSummary
    let loader: AidenPendingPromptLoader
    let open: () -> Void
    @ViewBuilder let plain: () -> Plain

    private var key: String { AidenPendingPromptLoader.key(for: summary) }

    var body: some View {
        Group {
            if loader.showsCard(for: row.id) {
                AidenInboxPromptCard(
                    title: summary.title,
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
                .listRowInsets(
                    EdgeInsets(
                        top: AidenSpacing.xs,
                        leading: AidenListRowBackground.cardInset,
                        bottom: AidenSpacing.xs,
                        trailing: AidenListRowBackground.cardInset
                    )
                )
                .listRowSeparator(.hidden)
                .listRowBackground(Color.clear)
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
    /// The row's own state, which names the card before its prompt is read.
    let asksApproval: Bool
    let since: Date
    let entry: AidenPendingPromptLoader.Entry
    let failure: String?
    let open: () -> Void
    let choose: (AidenPendingPromptChoice) -> Void
    let reply: (AidenPendingQuestionReply) -> Void

    @Environment(\.aidenPalette) private var palette
    @Environment(\.aidenReduceMotion) private var reduceMotion
    @Environment(\.dynamicTypeSize) private var dynamicTypeSize
    @ScaledMetric(relativeTo: .body) private var scaledMarkSize: CGFloat = 28

    /// The mark grows with the text, up to a size that leaves the title room.
    private var markSize: CGFloat { min(scaledMarkSize, 40) }

    private var isApproval: Bool {
        switch entry.prompt {
        case .approval: true
        case .question: false
        case nil: asksApproval
        }
    }

    var body: some View {
        VStack(alignment: .leading, spacing: AidenSpacing.m) {
            Button(action: open) {
                VStack(alignment: .leading, spacing: AidenSpacing.m) {
                    header
                    headline
                }
                .frame(maxWidth: .infinity, alignment: .leading)
                .contentShape(Rectangle())
            }
            .buttonStyle(.plain)
            .accessibilityElement(children: .combine)
            .accessibilityHint("Opens the chat")
            answers(for: entry)
            if let failure {
                Label(failure, systemImage: "exclamationmark.circle")
                    .font(.footnote)
                    .foregroundStyle(palette.dangerText)
                    .accessibilityIdentifier("aiden.inbox-prompt.failure")
            }
        }
        .padding(AidenSpacing.l)
        .frame(maxWidth: .infinity, alignment: .leading)
        .background(palette.raised, in: RoundedRectangle(cornerRadius: AidenRadius.card, style: .continuous))
        .accessibilityElement(children: .contain)
        .animation(reduceMotion ? nil : .snappy(duration: 0.22, extraBounce: 0), value: entry)
        .animation(reduceMotion ? nil : .snappy(duration: 0.22, extraBounce: 0), value: failure)
        // The answer and a refusal change the card in place, where VoiceOver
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
        if dynamicTypeSize.isAccessibilitySize {
            // Large text: the title takes the line, the chip and age go under it.
            VStack(alignment: .leading, spacing: AidenSpacing.xs) {
                HStack(alignment: .center, spacing: AidenSpacing.s) {
                    mark
                    titleText
                }
                HStack(spacing: AidenSpacing.s) {
                    chip
                    ageText
                }
            }
        } else {
            HStack(alignment: .center, spacing: AidenSpacing.s) {
                mark
                titleText
                Spacer(minLength: AidenSpacing.s)
                chip
                ageText
            }
        }
    }

    private var mark: some View {
        Image(systemName: isApproval ? "hand.raised.fill" : "questionmark.bubble.fill")
            .font(.system(size: markSize * 0.5, weight: .semibold))
            .foregroundStyle(palette.warningText)
            .frame(width: markSize, height: markSize)
            .background(palette.warning.opacity(0.14), in: Circle())
            .accessibilityHidden(true)
    }

    private var titleText: some View {
        Text(title)
            .font(.subheadline.weight(.semibold))
            .foregroundStyle(palette.foreground)
            .lineLimit(dynamicTypeSize.isAccessibilitySize ? 3 : 1)
            .frame(maxWidth: dynamicTypeSize.isAccessibilitySize ? .infinity : nil, alignment: .leading)
    }

    /// Both kinds wait on the person, as the plain row's chip says.
    private var chip: some View {
        AidenStatusChip(isApproval ? "Approval" : "Question", tone: .warning)
            .fixedSize()
    }

    private var ageText: some View {
        Text(AidenInboxDuration.text(since: since, now: Date()))
            .font(.footnote)
            .foregroundStyle(palette.secondary)
            .monospacedDigit()
            .fixedSize()
            .accessibilityLabel(since.formatted(.relative(presentation: .named)))
    }

    @ViewBuilder
    private var headline: some View {
        switch entry {
        case .loaded(let prompt), .answering(let prompt, _):
            Text(prompt.headline)
                .font(.body)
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
            // The fill colour marks the glyph; the words take the text-safe tone.
            Label {
                Text(line).foregroundStyle(Color(aidenHex: palette.successTextHex))
            } icon: {
                Image(systemName: "checkmark.circle.fill").foregroundStyle(palette.success)
            }
            .font(.subheadline.weight(.semibold))
            .accessibilityIdentifier("aiden.inbox-prompt.answered")
            .transition(reduceMotion ? .opacity : .scale(scale: 0.96).combined(with: .opacity))
        case .unavailable:
            EmptyView()
        }
    }

    @ViewBuilder
    private func approval(_ prompt: AidenPendingApprovalPrompt) -> some View {
        if let command = prompt.command {
            HStack(alignment: .firstTextBaseline, spacing: AidenSpacing.s) {
                Image(systemName: "apple.terminal")
                    .font(.footnote)
                    .foregroundStyle(palette.secondary)
                    .accessibilityHidden(true)
                Text(command)
                    .font(.system(.footnote, design: .monospaced))
                    .foregroundStyle(palette.foreground)
                    .lineLimit(4)
                    .textSelection(.enabled)
                    .frame(maxWidth: .infinity, alignment: .leading)
            }
            .padding(.horizontal, AidenSpacing.m)
            .padding(.vertical, AidenSpacing.s + 2)
            .background(palette.canvas, in: RoundedRectangle(cornerRadius: AidenRadius.code, style: .continuous))
            .accessibilityElement(children: .combine)
            .accessibilityLabel("Command: \(command)")
            .accessibilityIdentifier("aiden.inbox-prompt.command")
        }
        if let note = prompt.note {
            Text(note)
                .font(.footnote)
                .foregroundStyle(palette.secondary)
                .fixedSize(horizontal: false, vertical: true)
        }
        if !prompt.choices.isEmpty {
            let layout =
                dynamicTypeSize.isAccessibilitySize
                ? AnyLayout(VStackLayout(spacing: AidenSpacing.s))
                : AnyLayout(HStackLayout(spacing: AidenSpacing.s))
            layout {
                ForEach(prompt.choices) { choice in
                    Button(choice.label) { choose(choice) }
                        .buttonStyle(
                            AidenCapsuleButtonStyle(
                                kind: choice.id == prompt.primaryChoiceID ? .primary : .soft,
                                fullWidth: true
                            )
                        )
                        .accessibilityLabel(choice.fullLabel ?? choice.label)
                        .accessibilityHint(choice.detail.map { Text($0) } ?? Text(""))
                        .accessibilityIdentifier("aiden.inbox-prompt.choice.\(choice.id)")
                }
                if !prompt.moreChoices.isEmpty {
                    Menu {
                        ForEach(prompt.moreChoices) { choice in
                            Button {
                                choose(choice)
                            } label: {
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
                    .buttonStyle(AidenCapsuleButtonStyle(kind: .soft))
                    .fixedSize()
                }
            }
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
                .font(.footnote)
                .foregroundStyle(palette.secondary)
        }
    }

    /// One reply to a line, each as wide as the card, so a long reply wraps
    /// instead of running past the edge.
    private func stackedReplies(_ prompt: AidenPendingQuestionPrompt) -> some View {
        VStack(alignment: .leading, spacing: AidenSpacing.s) { replyButtons(prompt, wraps: true) }
            .frame(maxWidth: .infinity, alignment: .leading)
    }

    private func replyButtons(_ prompt: AidenPendingQuestionPrompt, wraps: Bool) -> some View {
        ForEach(prompt.replies) { option in
            Button {
                reply(option)
            } label: {
                HStack(spacing: AidenSpacing.xs) {
                    Text(option.text)
                        .lineLimit(wraps ? nil : 1)
                    if option.isRecommended {
                        Image(systemName: "star.fill")
                            .font(.caption2)
                            .accessibilityHidden(true)
                    }
                }
            }
            .buttonStyle(AidenCapsuleButtonStyle(kind: .soft, fullWidth: wraps))
            .fixedSize(horizontal: !wraps, vertical: true)
            .accessibilityLabel(option.text)
            .accessibilityValue(option.isRecommended ? Text("Recommended") : Text(""))
            .accessibilityIdentifier("aiden.inbox-prompt.reply.\(option.id)")
        }
    }

    /// How long the row has waited on the person: the same start the plain
    /// row counts from, so a card and its row never disagree.
    static func waitingSince(_ summary: AidenChatSummary) -> Date {
        summary.inbox.attentionSince ?? summary.inbox.lastAssistantAt ?? summary.updatedAt
    }

    /// What VoiceOver hears when the card changes under it: the answer as it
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

/// A placeholder bar for a card that is reading its prompt, in the shared
/// skeleton's fill and pulse. Under Reduce Motion or Low Power it holds still.
private struct AidenInboxPromptSkeletonBar: View {
    let width: CGFloat?
    let height: CGFloat

    @Environment(\.aidenPalette) private var palette
    @Environment(\.aidenReduceMotion) private var reduceMotion
    @Environment(\.aidenLowPowerMode) private var lowPowerMode
    @State private var dimmed = false

    var body: some View {
        let still = reduceMotion || lowPowerMode
        Capsule(style: .continuous)
            .fill(palette.foreground.opacity(0.08))
            .frame(maxWidth: width ?? .infinity)
            .frame(width: width, height: height)
            .opacity(still ? 1 : (dimmed ? 0.55 : 1))
            .task(id: still) {
                guard !still else {
                    dimmed = false
                    return
                }
                withAnimation(.easeInOut(duration: 0.9).repeatForever(autoreverses: true)) { dimmed = true }
            }
            .accessibilityHidden(true)
    }
}
