import SwiftUI

/// The fork actions a settled transcript message offers (contract revision 21).
enum AidenChatForkMenuAction: String, CaseIterable, Equatable, Hashable, Sendable {
    /// Plain fork that keeps this assistant reply.
    case forkHere
    /// Fork that keeps this reply and summarizes what followed it.
    case forkWithSummary
    /// Fork that cuts just before this prompt so it can be edited and resent.
    case editInFork

    var position: AidenChatForkPosition {
        self == .editInFork ? .before : .after
    }

    var menuTitle: LocalizedStringKey {
        switch self {
        case .forkHere: "Fork from Here"
        case .forkWithSummary: "Fork with Summary…"
        case .editInFork: "Edit in Fork"
        }
    }

    var accessibilityTitle: LocalizedStringKey {
        switch self {
        case .forkHere: "Fork from here"
        case .forkWithSummary: "Fork with summary"
        case .editInFork: "Edit in fork"
        }
    }

    var systemImage: String {
        switch self {
        case .forkHere: "arrow.triangle.branch"
        case .forkWithSummary: "text.append"
        case .editInFork: "square.and.pencil"
        }
    }
}

/// The message a Fork with Summary sheet forks at.
struct AidenForkSummaryRequest: Identifiable, Equatable {
    let id: String
}

/// Fork support negotiated with the paired Mac for a writable Workspace chat.
struct AidenChatForkAvailability: Equatable, Sendable {
    /// `chat-fork-summary-v1`: offer Fork with Summary.
    let supportsSummary: Bool
}

/// The "Forked from" row's source, resolved after the fork opens.
enum AidenChatForkSource: Equatable, Sendable {
    /// Not looked up yet, or the lookup failed: the row stays hidden.
    case unresolved
    case titled(String)
    /// The Mac reports the source chat no longer exists.
    case deleted

    var label: String? {
        switch self {
        case .unresolved: nil
        case .titled(let title): AidenChatForkEligibility.forkedFromLabel(title)
        case .deleted: AidenChatForkEligibility.forkedFromLabel(nil)
        }
    }
}

/// Which settled messages can be forked, mirroring the desktop rules in
/// `forkTurnEligibility` and `forkSummaryRows`.
enum AidenChatForkEligibility {
    /// Fork actions keyed by message id. A reply forks only once a prompt
    /// precedes it. Fork with summary needs a later message to summarize.
    /// Edit in fork needs an earlier prompt, otherwise the fork would be empty.
    static func actions(
        for messages: [AidenChatMessage],
        supportsSummary: Bool
    ) -> [String: [AidenChatForkMenuAction]] {
        var result: [String: [AidenChatForkMenuAction]] = [:]
        var hasEarlierPrompt = false
        for (index, message) in messages.enumerated() {
            switch message.role {
            case .assistant:
                guard hasEarlierPrompt else { continue }
                var actions: [AidenChatForkMenuAction] = [.forkHere]
                if supportsSummary, index < messages.count - 1 {
                    actions.append(.forkWithSummary)
                }
                result[message.id] = actions
            case .user:
                if hasEarlierPrompt { result[message.id] = [.editInFork] }
                hasEarlierPrompt = true
            }
        }
        return result
    }

    /// Plain-language provenance. A missing title means the source is gone.
    static func forkedFromLabel(_ sourceTitle: String?) -> String {
        let title = sourceTitle?.trimmingCharacters(in: .whitespacesAndNewlines) ?? ""
        return title.isEmpty
            ? String(localized: "Forked from a deleted chat")
            : String(localized: "Forked from “\(title)”")
    }
}

/// One fork request and the `Idempotency-Key` it travels with. Forking leaves
/// the source revision unchanged, so `If-Match` cannot stop a repeated tap
/// from creating a second fork; only a reused key can. The attempt is kept
/// while the outcome is unknown and replayed verbatim, and it never crosses
/// into another pairing or activation.
struct AidenChatForkAttempt: Equatable {
    /// The normalized request body and preconditions.
    struct Request: Equatable {
        let chatId: String
        let revision: String
        let messageId: String
        let position: AidenChatForkPosition
        /// Nil for a plain fork; the trimmed focus (possibly empty) for Fork
        /// with Summary, matching what the client sends.
        let summaryFocus: String?

        init(
            chatId: String,
            revision: String,
            messageId: String,
            position: AidenChatForkPosition,
            summaryFocus: String?
        ) {
            self.chatId = chatId
            self.revision = revision
            self.messageId = messageId
            self.position = position
            self.summaryFocus = summaryFocus?.trimmingCharacters(in: .whitespacesAndNewlines)
        }
    }

    let context: AidenRemoteRequestContext
    let request: Request
    let idempotencyKey: UUID

    /// Reuses `existing` when it is the same request on the same activation;
    /// anything else mints a fresh key.
    static func retaining(
        _ existing: AidenChatForkAttempt?,
        context: AidenRemoteRequestContext,
        request: Request,
        makeKey: () -> UUID = UUID.init
    ) -> AidenChatForkAttempt {
        if let existing, existing.context == context, existing.request == request {
            return existing
        }
        return AidenChatForkAttempt(context: context, request: request, idempotencyKey: makeKey())
    }

    /// Whether the Mac may have created the fork although the request failed,
    /// so the key must be kept for the next try. That is the case when no
    /// structured Aiden error response arrived (transport failure, timeout,
    /// lost connection, a cancelled request that may already have been sent,
    /// an unparsed status, or an invalid response), when the Mac reports the
    /// same key still in flight (`409 idempotency_in_flight`), or when a
    /// structured error carries a transient status (`408`, `429` or `5xx`).
    /// Every other structured server error is a definitive rejection cached by
    /// the ledger for 24 hours.
    static func outcomeIsUnknown(after error: Error) -> Bool {
        AidenRemoteFailureClassification.isAmbiguous(error, policy: .cachedRejectionLedger)
    }
}

/// Carries restaged attachments from an Edit in fork to the composer of the
/// fork it opens. The prefill text travels through the per-chat draft store;
/// attachments cannot, because the store deliberately holds text only.
@MainActor
enum AidenChatForkPrefillHandoff {
    struct Entry {
        let attachments: [AidenAttachmentReference]
        let context: AidenRemoteRequestContext
        let client: AidenRemoteClient
    }

    private static var entries: [String: Entry] = [:]

    static func stage(_ entry: Entry, chatId: String) {
        entries[key(instanceId: entry.context.instanceId, chatId: chatId)] = entry
    }

    /// Removes and returns the entry so attachments seed exactly one composer.
    static func take(instanceId: String, chatId: String) -> Entry? {
        entries.removeValue(forKey: key(instanceId: instanceId, chatId: chatId))
    }

    /// Unpairing invalidates every staged attachment for that installation.
    static func purge(instanceId: String) {
        entries = entries.filter { $0.value.context.instanceId != instanceId }
    }

    private static func key(instanceId: String, chatId: String) -> String {
        "\(instanceId)\u{1f}\(chatId)"
    }
}

/// Quiet provenance row at the top of a forked transcript.
struct AidenChatForkLineageRow: View {
    @Environment(\.aidenPalette) private var palette
    let label: String

    var body: some View {
        HStack(spacing: 6) {
            Image(systemName: "arrow.triangle.branch")
                .accessibilityHidden(true)
            Text(label)
                .lineLimit(2)
                .multilineTextAlignment(.center)
        }
        .font(.caption)
        .foregroundStyle(palette.secondary)
        .frame(maxWidth: .infinity)
        .padding(.vertical, 6)
        .accessibilityElement(children: .combine)
        .accessibilityIdentifier("aiden.chat.forkedFrom")
    }
}

/// A chat-list title that carries the fork glyph when the chat was forked.
struct AidenForkableChatTitle: View {
    let title: String
    let isFork: Bool

    var body: some View {
        HStack(spacing: 5) {
            if isFork {
                Image(systemName: "arrow.triangle.branch")
                    .font(.caption)
                    .foregroundStyle(.secondary)
                    .accessibilityLabel("Fork")
            }
            Text(title)
        }
        .lineLimit(1)
        .accessibilityElement(children: .combine)
    }
}

/// "What happened after this point": the fork summary the model sees, shown
/// right after the last copied message.
struct AidenForkSummaryCard: View {
    @Environment(\.aidenPalette) private var palette
    @Environment(\.aidenReduceMotion) private var reduceMotion
    @Environment(\.dynamicTypeSize) private var dynamicTypeSize
    let summary: AidenChatForkSummary
    let isBusy: Bool
    let onCancel: (() -> Void)?
    let onRetry: (() -> Void)?
    let onSkip: (() -> Void)?
    @State private var isExpanded = false

    var body: some View {
        let shape = RoundedRectangle(cornerRadius: AidenRadius.card, style: .continuous)
        VStack(alignment: .leading, spacing: AidenSpacing.s) {
            header
            switch summary.state {
            case .pending:
                if let onCancel {
                    HStack {
                        actionButton("Cancel", prominent: false, action: onCancel)
                        Spacer(minLength: 0)
                    }
                }
            case .failed:
                Text(failureText)
                    .aidenType(.control)
                    .foregroundStyle(palette.secondary)
                    .fixedSize(horizontal: false, vertical: true)
                if onRetry != nil || onSkip != nil {
                    if dynamicTypeSize.isAccessibilitySize {
                        VStack(alignment: .leading, spacing: AidenSpacing.s) {
                            if let onRetry { actionButton("Retry", prominent: true, action: onRetry) }
                            if let onSkip { actionButton("Continue without summary", prominent: false, action: onSkip) }
                        }
                    } else {
                        HStack(spacing: AidenSpacing.s) {
                            if let onRetry { actionButton("Retry", prominent: true, action: onRetry) }
                            if let onSkip { actionButton("Continue without summary", prominent: false, action: onSkip) }
                            Spacer(minLength: 0)
                        }
                    }
                }
            case .ready:
                if isExpanded { readyDetails }
            }
        }
        .padding(AidenSpacing.l)
        .frame(maxWidth: .infinity, alignment: .leading)
        .background(palette.raised, in: shape)
        .aidenAnimation(.choose, value: summary.state)
        .accessibilityElement(children: .contain)
        .accessibilityIdentifier("aiden.chat.forkSummary")
    }

    @ViewBuilder
    private var header: some View {
        switch summary.state {
        case .pending:
            HStack(spacing: AidenSpacing.s) {
                ProgressView()
                    .controlSize(.small)
                Text("Summarizing the original chat…")
                    .aidenType(.control)
                    .fontWeight(.semibold)
                    .foregroundStyle(palette.foreground)
            }
            .accessibilityElement(children: .combine)
        case .failed:
            Text("What happened after this point")
                .aidenType(.control)
                .fontWeight(.semibold)
                .foregroundStyle(palette.warningText)
        case .ready:
            Button {
                withAidenMotion(.choose, reduceMotion: reduceMotion) {
                    isExpanded.toggle()
                }
            } label: {
                HStack(spacing: AidenSpacing.s) {
                    Text("What happened after this point")
                        .aidenType(.control)
                        .fontWeight(.semibold)
                        .foregroundStyle(palette.foreground)
                    AidenDisclosureMark(isExpanded: isExpanded)
                    Spacer(minLength: 0)
                }
                .frame(minHeight: AidenSettingsTokens.minimumHitSize)
                .contentShape(Rectangle())
            }
            .buttonStyle(.plain)
            .accessibilityValue(isExpanded ? Text("Expanded") : Text("Collapsed"))
            .accessibilityHint("Shows the summary the model sees.")
        }
    }

    private var failureText: String {
        let reason = summary.error ?? String(localized: "The summary could not be generated.")
        return "\(reason) " + String(localized: "Messages you send wait until you retry or continue without it.")
    }

    @ViewBuilder
    private var readyDetails: some View {
        VStack(alignment: .leading, spacing: AidenSpacing.s) {
            Text("The model sees this summary. None of it happened in this chat.")
                .aidenType(.footnote)
                .foregroundStyle(palette.secondary)
            if let focus = summary.focus {
                Text("Focus: \(focus)")
                    .aidenType(.footnote)
                    .foregroundStyle(palette.secondary)
            }
            if let text = summary.text {
                Text(text)
                    .aidenType(.control)
                    .foregroundStyle(palette.foreground)
                    .textSelection(.enabled)
                    .fixedSize(horizontal: false, vertical: true)
            }
        }
    }

    private func actionButton(_ title: LocalizedStringKey, prominent: Bool, action: @escaping () -> Void) -> some View {
        Button(title, action: action)
            .buttonStyle(AidenCapsuleButtonStyle(kind: prominent ? .primary : .soft))
            .disabled(isBusy)
    }
}

/// Unified Fork sheet: offers "Fork from here" (always) and optional focus +
/// "Fork with summary" only when the paired Mac supports summaries.
struct AidenForkSummarySheet: View {
    @Environment(\.dismiss) private var dismiss
    @Environment(\.aidenPalette) private var palette
    var supportsSummary: Bool = true
    var onForkHere: (() -> Void)? = nil
    let onFork: (String) -> Void
    @State private var focus = ""

    var body: some View {
        NavigationStack {
            ScrollView {
                VStack(alignment: .leading, spacing: AidenSpacing.l) {
                    Text("A new chat starts from here. This one stays as it is.")
                        .aidenType(.control)
                        .foregroundStyle(palette.secondary)
                        .fixedSize(horizontal: false, vertical: true)

                    if supportsSummary {
                        VStack(alignment: .leading, spacing: AidenSpacing.s) {
                            Text("Focus the summary on (optional)")
                                .aidenType(.footnote)
                                .fontWeight(.medium)
                                .foregroundStyle(palette.secondary)

                            TextField(
                                "For example: the decisions about the parser",
                                text: Binding(
                                    get: { focus },
                                    set: { focus = Self.bounded($0) }
                                ),
                                axis: .vertical
                            )
                            .aidenType(.control)
                            .lineLimit(2...5)
                            .padding(AidenSpacing.m)
                            .background(palette.raised, in: RoundedRectangle(cornerRadius: AidenRadius.control, style: .continuous))
                            .accessibilityLabel("Focus the summary on (optional)")
                            .accessibilityIdentifier("aiden.chat.forkSummary.focus")
                        }
                    }

                    VStack(spacing: AidenSpacing.s) {
                        if let onForkHere {
                            Button("Fork from here") {
                                onForkHere()
                                dismiss()
                            }
                            .buttonStyle(AidenCapsuleButtonStyle(kind: .primary, fullWidth: true))
                        }

                        if supportsSummary {
                            Button("Fork with summary") {
                                onFork(focus)
                                dismiss()
                            }
                            .buttonStyle(AidenCapsuleButtonStyle(kind: onForkHere == nil ? .primary : .soft, fullWidth: true))
                            .accessibilityIdentifier("aiden.chat.forkSummary.confirm")
                        }
                    }
                }
                .padding(.horizontal, AidenSpacing.xl)
                .padding(.vertical, AidenSpacing.l)
            }
            .scrollBounceBehavior(.basedOnSize)
            .background(palette.canvas.ignoresSafeArea())
            .navigationTitle("Fork chat")
            .navigationBarTitleDisplayMode(.inline)
            .toolbar {
                ToolbarItem(placement: .cancellationAction) {
                    Button("Cancel") { dismiss() }
                }
            }
        }
        .presentationDetents([.medium, .large])
    }

    /// The Mac accepts at most 1,000 UTF-16 code units of focus text.
    static func bounded(_ value: String) -> String {
        guard value.utf16.count > AidenChatForkSummary.maximumFocusLength else { return value }
        var result = ""
        var used = 0
        for character in value {
            let width = character.utf16.count
            guard used + width <= AidenChatForkSummary.maximumFocusLength else { break }
            result.append(character)
            used += width
        }
        return result
    }
}
